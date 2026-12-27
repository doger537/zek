use std::{collections::HashMap, sync::Arc};

use las_client::{bridge::Bridge, RoomClient};
use las_domain::Counter;
use las_protocol::lasp::{ChangeSet, Operation, PatchUpload, TaskReport};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::State;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    development::{self, git, Development},
    network::NetworkService,
    rooms::LocalStore,
};

#[derive(Clone, Default)]
pub struct Bridges(Arc<Mutex<HashMap<Uuid, Arc<Mutex<Bridge>>>>>);

#[derive(Clone)]
pub(crate) struct Link {
    client: RoomClient,
    bridge: Arc<Mutex<Bridge>>,
}

impl Bridges {
    pub(crate) async fn link(
        &self,
        network: &NetworkService,
        connection: Uuid,
    ) -> Result<Link, &'static str> {
        let client = network.client(connection).await?;
        let mut bridges = self.0.lock().await;
        if bridges.len() >= 32 {
            bridges.retain(|_, bridge| Arc::strong_count(bridge) > 1);
        }
        let bridge = bridges.entry(connection).or_default().clone();
        Ok(Link { client, bridge })
    }
}

impl Link {
    async fn request(
        &self,
        operation: Operation,
        id: Uuid,
        payload: Value,
    ) -> Result<Value, &'static str> {
        let mut bridge = self.bridge.lock().await;
        let attempt = payload
            .get("attempt_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let result = bridge.call(&self.client, operation, id, payload).await;
        let cancelled = bridge.drain_events().iter().any(|event| {
            event.operation == Operation::TaskCancelled
                && attempt
                    .as_deref()
                    .is_some_and(|id| event.payload["attempt_id"].as_str() == Some(id))
        });
        if cancelled {
            return Err("STALE_ATTEMPT");
        }
        result
    }

    async fn call(&self, operation: Operation, payload: Value) -> Result<Value, &'static str> {
        self.request(operation, Uuid::new_v4(), payload).await
    }

    pub(crate) async fn context(&self, task: Uuid, attempt: Uuid) -> Result<String, &'static str> {
        let result = self
            .call(
                Operation::GetContext,
                json!({"task_id":task,"attempt_id":attempt,"scope":["task","contracts"]}),
            )
            .await?;
        result["instructions"]
            .as_str()
            .map(str::to_owned)
            .ok_or("INVALID_RESPONSE")
    }

    pub(crate) async fn heartbeat(&self) -> Result<(), &'static str> {
        self.call(
            Operation::Heartbeat,
            json!({"last_received_sequence":"0","active_attempt_ids":[]}),
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn renew(
        &self,
        task: Uuid,
        attempt: Uuid,
        message: &str,
    ) -> Result<String, &'static str> {
        let response = self
            .call(
                Operation::ProgressUpdate,
                json!({"task_id":task,"attempt_id":attempt,"progress":null,"message":message}),
            )
            .await?;
        response["lease_expires_at"]
            .as_str()
            .map(str::to_owned)
            .ok_or("INVALID_RESPONSE")
    }
}

#[derive(Serialize, Deserialize)]
pub struct Lease {
    attempt_id: Uuid,
    lease_expires_at: String,
}

#[derive(Serialize)]
pub struct Assignment {
    lease: Lease,
    instructions: String,
    checkout_head: Option<String>,
}

#[derive(Serialize)]
pub struct McpLaunch {
    command: String,
    args: Vec<String>,
}

#[tauri::command]
pub async fn bridge_mcp_config(
    connection: Uuid,
    task: Uuid,
    attempt: Uuid,
    bridges: State<'_, Bridges>,
    network: State<'_, NetworkService>,
) -> Result<McpLaunch, &'static str> {
    let link = bridges.link(&network, connection).await?;
    link.context(task, attempt).await?;
    let command = std::env::current_exe()
        .map_err(|_| "MCP_UNAVAILABLE")?
        .into_os_string()
        .into_string()
        .map_err(|_| "MCP_UNAVAILABLE")?;
    let directory = network.directory().to_str().ok_or("MCP_UNAVAILABLE")?;
    Ok(McpLaunch {
        command,
        args: vec![
            "--lasp-mcp".into(),
            directory.into(),
            connection.to_string(),
            task.to_string(),
            attempt.to_string(),
        ],
    })
}

#[tauri::command]
pub async fn bridge_task(
    connection: Uuid,
    task: Uuid,
    claim_version: Option<Counter>,
    bridges: State<'_, Bridges>,
    network: State<'_, NetworkService>,
    development: State<'_, Development>,
) -> Result<Option<Assignment>, &'static str> {
    let link = bridges.link(&network, connection).await?;
    let mut cursor: Option<String> = None;
    let (lease, created): (Lease, bool) = loop {
        let mut request = json!({"limit":100});
        if let Some(cursor) = &cursor {
            request["cursor"] = json!(cursor);
        }
        let page = link.call(Operation::GetTasks, request).await?;
        let tasks = page["tasks"].as_array().ok_or("INVALID_RESPONSE")?;
        if let Some(entry) = tasks.iter().find(|entry| {
            entry["task_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                == Some(task)
        }) {
            if let Some(lease) = entry.get("active_attempt") {
                break (
                    serde_json::from_value(lease.clone()).map_err(|_| "INVALID_RESPONSE")?,
                    false,
                );
            }
            let Some(version) = claim_version else {
                return Ok(None);
            };
            let result = link
                .call(
                    Operation::TaskStarted,
                    json!({"task_id":task,"expected_task_version":version}),
                )
                .await?;
            break (
                serde_json::from_value(result).map_err(|_| "INVALID_RESPONSE")?,
                true,
            );
        }
        let next = page["next_cursor"].as_str().map(str::to_owned);
        if next.is_none() {
            return if claim_version.is_some() {
                Err("FORBIDDEN")
            } else {
                Ok(None)
            };
        }
        if next == cursor || cursor.is_some() {
            return Err("INVALID_RESPONSE");
        } // Room has at most 120 tasks.
        cursor = next;
    };
    let instructions = link.context(task, lease.attempt_id).await?;
    let checkout_head = if created {
        match development::directory(&development, task).await {
            Ok(path) => match git::inspect(path).await {
                Ok(checkout) => git::bridge_head(&checkout).await.ok(),
                Err(_) => None,
            },
            Err(_) => None,
        }
    } else {
        None
    };
    Ok(Some(Assignment {
        lease,
        instructions,
        checkout_head,
    }))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Heartbeat,
    Renew { task: Uuid, attempt: Uuid },
    Cancel { task: Uuid, attempt: Uuid },
}

#[tauri::command]
pub async fn bridge_control(
    connection: Uuid,
    command: Control,
    bridges: State<'_, Bridges>,
    network: State<'_, NetworkService>,
) -> Result<Option<String>, &'static str> {
    let link = bridges.link(&network, connection).await?;
    match command {
        Control::Heartbeat => link.heartbeat().await?,
        Control::Renew { task, attempt } => {
            return link
                .renew(task, attempt, "Участник продлил аренду")
                .await
                .map(Some)
        }
        Control::Cancel { task, attempt } => {
            link.call(
                Operation::CancelTask,
                json!({"task_id":task,"attempt_id":attempt,"reason":"Участник отменил попытку"}),
            )
            .await?;
        }
    }
    Ok(None)
}

#[derive(Serialize)]
pub struct GitPreview {
    change_set: ChangeSet,
    patch: String,
    fingerprint: String,
}

async fn preview(
    development: &Development,
    task: Uuid,
    base: &str,
    room: Uuid,
    attempt: Uuid,
) -> Result<GitPreview, &'static str> {
    let checkout = git::inspect(development::directory(development, task).await?).await?;
    let (head, changed_files, patch) = git::bridge_diff(&checkout, base).await?;
    let change_set = ChangeSet {
        repository_id: Uuid::new_v5(&room, b"local-ai-studio-room-repository"),
        base_commit: base.to_ascii_lowercase(),
        head_commit: head,
        branch: checkout.branch,
        changed_files,
        artifact_ids: vec![attempt],
    };
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(json!([change_set, patch]).to_string())
    );
    Ok(GitPreview {
        change_set,
        patch,
        fingerprint,
    })
}

#[tauri::command]
pub async fn bridge_preview(
    connection: Uuid,
    task: Uuid,
    attempt: Uuid,
    base: String,
    development: State<'_, Development>,
    network: State<'_, NetworkService>,
) -> Result<GitPreview, &'static str> {
    let client = network.client(connection).await?;
    preview(&development, task, &base, client.record.room_id, attempt).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    connection: Uuid,
    task: Uuid,
    attempt: Uuid,
    summary: String,
    git: Option<ApprovedGit>,
    confirmed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovedGit {
    base: String,
    fingerprint: String,
}

#[tauri::command]
pub async fn bridge_publish(
    input: Publish,
    bridges: State<'_, Bridges>,
    network: State<'_, NetworkService>,
    development: State<'_, Development>,
) -> Result<Uuid, &'static str> {
    if !input.confirmed {
        return Err("CONFIRM_PATCH");
    }
    if input.summary.trim().is_empty()
        || input.summary.len() > 16_000
        || input
            .summary
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
    {
        return Err("INVALID_MESSAGE");
    }
    let link = bridges.link(&network, input.connection).await?;
    let attempt = input.attempt;
    let task = input.task;
    if let Some(approved) = input.git {
        let preview = preview(
            &development,
            task,
            &approved.base,
            link.client.record.room_id,
            attempt,
        )
        .await?;
        if preview.fingerprint != approved.fingerprint {
            return Err("PATCH_CHANGED");
        }
        link.client
            .lasp_patch(&PatchUpload {
                task_id: task,
                attempt_id: attempt,
                artifact_id: attempt,
                patch: preview.patch,
            })
            .await?;
        let changes = link
            .request(
                Operation::SubmitChanges,
                Uuid::new_v5(&attempt, b"changes"),
                json!({"task_id":task,"attempt_id":attempt,"change_set":preview.change_set}),
            )
            .await?;
        link.request(
            Operation::RequestReview,
            Uuid::new_v5(&attempt, b"review"),
            json!({"task_id":task,"attempt_id":attempt,"change_set_id":changes["resource_id"]}),
        )
        .await?;
    }
    let reply = link.request(Operation::SubmitResult, Uuid::new_v5(&attempt, b"result"), json!({"task_id":task,"attempt_id":attempt,"summary":input.summary,"artifact_ids":[],"test_report_ids":[]})).await?;
    let id: Uuid =
        serde_json::from_value(reply["resource_id"].clone()).map_err(|_| "INVALID_RESPONSE")?;
    link.request(
        Operation::TaskCompleted,
        Uuid::new_v5(&attempt, b"complete"),
        json!({"task_id":task,"attempt_id":attempt,"submission_id":id}),
    )
    .await?;
    Ok(id)
}

#[tauri::command]
pub async fn bridge_submissions(
    room: Uuid,
    remote: bool,
    task: Uuid,
    store: State<'_, LocalStore>,
    network: State<'_, NetworkService>,
) -> Result<TaskReport, &'static str> {
    if remote {
        network.client(room).await?.lasp_submissions(task).await
    } else {
        store
            .get()
            .await
            .map_err(|_| "STORAGE")?
            .lasp_local_submissions(room, task)
            .await
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunContext {
    pub connection: Uuid,
    pub attempt: Uuid,
    pub approved_context: String,
}
