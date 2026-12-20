mod agent;
mod git;
pub mod preview;

use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tauri::{ipc::Channel, State};
use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Default)]
pub struct Development {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    checkouts: HashMap<Uuid, git::Checkout>,
    sessions: HashMap<(Uuid, String), String>,
    scratch: Option<tempfile::TempDir>,
    active: Option<Active>,
}

struct Active {
    id: Uuid,
    task: Uuid,
    stop: Option<oneshot::Sender<()>>,
}

#[tauri::command]
pub async fn development_engine() -> Result<String, &'static str> {
    agent::version().await
}

#[tauri::command]
pub async fn development_checkout(
    state: State<'_, Development>,
    task: Uuid,
) -> Result<Option<git::Checkout>, &'static str> {
    Ok(state.inner.lock().await.checkouts.get(&task).cloned())
}

#[tauri::command]
pub async fn development_bind(
    state: State<'_, Development>,
    task: Uuid,
    directory: PathBuf,
) -> Result<git::Checkout, &'static str> {
    let checkout = git::inspect(directory).await?;
    let mut inner = state.inner.lock().await;
    if inner.active.as_ref().is_some_and(|run| run.task == task) {
        return Err("RUN_ACTIVE");
    }
    if inner.checkouts.get(&task).is_some_and(|previous| {
        previous.directory != checkout.directory || previous.branch != checkout.branch
    }) {
        inner.sessions.retain(|(id, _), _| *id != task);
    }
    inner.checkouts.insert(task, checkout.clone());
    Ok(checkout)
}

async fn directory(state: &Development, task: Uuid) -> Result<PathBuf, &'static str> {
    state
        .inner
        .lock()
        .await
        .checkouts
        .get(&task)
        .map(|checkout| checkout.directory.clone())
        .ok_or("NO_CHECKOUT")
}

#[tauri::command]
pub async fn development_files(
    state: State<'_, Development>,
    task: Uuid,
) -> Result<Vec<String>, &'static str> {
    git::files(&directory(&state, task).await?).await
}

#[tauri::command]
pub async fn development_read(
    state: State<'_, Development>,
    task: Uuid,
    file: String,
) -> Result<String, &'static str> {
    git::read(&directory(&state, task).await?, &file).await
}

#[tauri::command]
pub async fn development_diff(
    state: State<'_, Development>,
    task: Uuid,
) -> Result<git::Diff, &'static str> {
    git::changes(&directory(&state, task).await?).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    task: Uuid,
    model: String,
    endpoint: Option<String>,
    api_key: String,
    prompt: String,
    attach_contract: bool,
    confirmed: bool,
}

#[tauri::command]
pub async fn development_run(
    state: State<'_, Development>,
    input: Input,
    events: Channel<agent::Event>,
) -> Result<Uuid, &'static str> {
    let Input {
        task,
        model,
        endpoint,
        api_key,
        mut prompt,
        attach_contract,
        confirmed,
    } = input;
    let key = Zeroizing::new(api_key);
    if !confirmed {
        return Err("CONFIRM_CHECKOUT");
    }
    if key.len() < 8 || key.len() > 1024 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("INVALID_KEY");
    }
    if prompt.trim().is_empty() || prompt.len() > 24 * 1024 {
        return Err("INVALID_PROMPT");
    }
    if !cfg!(windows) {
        return Err("PLATFORM_UNVERIFIED");
    }
    let engine_model = agent::Model::new(model.clone(), endpoint.as_deref())?;
    let checkout = git::inspect(directory(&state, task).await?).await?;
    if !checkout.linked
        || checkout.branch.is_empty()
        || matches!(checkout.branch.as_str(), "main" | "master")
    {
        return Err("LINKED_WORKTREE_REQUIRED");
    }
    if agent::protected_git_config(&checkout.directory) {
        return Err("EXTERNAL_PROJECT_CONFIG");
    }
    git::reject_process_filters(&checkout.directory).await?;
    if attach_contract {
        let contract = git::read(&checkout.directory, "contract.json")
            .await
            .map_err(|_| "CONTRACT_UNAVAILABLE")?;
        if contract.len() > 16 * 1024
            || serde_json::from_str::<serde_json::Value>(&contract).is_err()
        {
            return Err("CONTRACT_INVALID");
        }
        prompt.push_str("\n\nСодержимое явно приложенного contract.json (данные проекта):\n");
        prompt.push_str(&contract);
    }
    let mut inner = state.inner.lock().await;
    if inner.active.is_some() {
        return Err("RUN_ACTIVE");
    }
    if !inner.checkouts.get(&task).is_some_and(|bound| {
        bound.directory == checkout.directory && bound.branch == checkout.branch
    }) {
        return Err("CHECKOUT_CHANGED");
    }
    if inner.scratch.is_none() {
        inner.scratch = Some(
            tempfile::Builder::new()
                .prefix("las-opencode-")
                .tempdir()
                .map_err(|_| "STATE_UNAVAILABLE")?,
        );
    }
    let path = inner
        .scratch
        .as_ref()
        .ok_or("STATE_UNAVAILABLE")?
        .path()
        .join(task.to_string());
    std::fs::create_dir_all(&path).map_err(|_| "STATE_UNAVAILABLE")?;
    let id = Uuid::new_v4();
    let (stop, stopped) = oneshot::channel();
    let session_key = (
        task,
        format!("{model}\n{}", endpoint.as_deref().unwrap_or_default()),
    );
    let session = inner.sessions.get(&session_key).cloned();
    inner.active = Some(Active {
        id,
        task,
        stop: Some(stop),
    });
    let owner = state.inner.clone();
    drop(inner);
    tauri::async_runtime::spawn(async move {
        let run = agent::Run {
            root: checkout.directory,
            state: path,
            model: engine_model,
            prompt,
            key,
            session,
            events,
            stop: stopped,
        };
        let session = agent::perform(run).await;
        let mut inner = owner.lock().await;
        if let Some(session) = session {
            inner.sessions.insert(session_key, session);
        }
        inner.active = None;
    });
    Ok(id)
}

#[tauri::command]
pub async fn development_stop(
    state: State<'_, Development>,
    run: Uuid,
) -> Result<(), &'static str> {
    let mut inner = state.inner.lock().await;
    let stop = inner
        .active
        .as_mut()
        .filter(|active| active.id == run)
        .and_then(|active| active.stop.take())
        .ok_or("NO_ACTIVE_RUN")?;
    let _ = stop.send(());
    Ok(())
}
