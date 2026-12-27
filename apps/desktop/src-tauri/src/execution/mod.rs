mod docker;
pub mod plans;
pub mod publish;
pub mod review;
pub mod runner;
mod snapshot;

use crate::rooms::LocalStore;
use docker::{Docker, Environment, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, time::Instant};
use tauri::State;
use tokio::sync::{watch, Mutex};
use uuid::Uuid;

#[derive(Default)]
pub struct Execution {
    inner: Mutex<Inner>,
    plans: Mutex<()>,
    runner: Mutex<Option<runner::ActiveRun>>,
}
#[derive(Default)]
struct Inner {
    active: Option<Active>,
    latest: Option<ProbeReport>,
    cleaning: bool,
}
struct Active {
    id: Uuid,
    image: String,
    stop: watch::Sender<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    name: String,
    passed: bool,
}

const CHECKS: [&str; 13] = [
    "unprivileged_user",
    "no_capabilities",
    "no_new_privileges",
    "seccomp",
    "readonly_root",
    "scratch_writable",
    "no_host_paths",
    "no_inherited_secrets",
    "network_interfaces",
    "memory_limit",
    "pid_limit",
    "cpu_limit",
    "network_egress",
];

fn decode_checks(output: &str) -> Result<Vec<Check>> {
    let checks: Vec<Check> = serde_json::from_str(output).map_err(|_| "EXECUTION_PROBE_FAILED")?;
    let names: BTreeSet<_> = checks.iter().map(|check| check.name.as_str()).collect();
    if checks.len() != CHECKS.len() || names != CHECKS.into_iter().collect() {
        return Err("EXECUTION_PROBE_FAILED");
    }
    Ok(checks)
}

#[derive(Clone, Serialize)]
pub struct ProbeReport {
    id: Uuid,
    image: String,
    outcome: &'static str,
    checks: Vec<Check>,
    error: Option<&'static str>,
    cleanup_succeeded: bool,
    elapsed_ms: u64,
}
#[derive(Serialize)]
pub struct ActiveView {
    id: Uuid,
    image: String,
}
#[derive(Serialize)]
pub struct View {
    active: Option<ActiveView>,
    latest: Option<ProbeReport>,
    cleaning: bool,
    project_execution_enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeInput {
    room: Uuid,
    image: String,
    confirmed: bool,
}

async fn host(store: &LocalStore, room: Uuid) -> Result<()> {
    super::integration::host_workspace(store, room)
        .await
        .map(|_| ())
}

#[tauri::command]
pub async fn execution_environment(
    room: Uuid,
    store: State<'_, LocalStore>,
) -> Result<Environment> {
    host(&store, room).await?;
    let result = async {
        let docker = Docker::new()?;
        let (_sender, mut stop) = watch::channel(false);
        docker.environment(&mut stop).await
    }
    .await;
    match result {
        Ok(value) => Ok(value),
        Err(code) => Ok(Environment {
            state: code,
            engine_version: None,
            project_execution_enabled: false,
        }),
    }
}

#[tauri::command]
pub async fn execution_status(
    room: Uuid,
    store: State<'_, LocalStore>,
    execution: State<'_, std::sync::Arc<Execution>>,
) -> Result<View> {
    host(&store, room).await?;
    let inner = execution.inner.lock().await;
    Ok(View {
        active: inner.active.as_ref().map(|active| ActiveView {
            id: active.id,
            image: active.image.clone(),
        }),
        latest: inner.latest.clone(),
        cleaning: inner.cleaning,
        project_execution_enabled: false,
    })
}

#[tauri::command]
pub async fn execution_probe(
    input: ProbeInput,
    store: State<'_, LocalStore>,
    execution: State<'_, std::sync::Arc<Execution>>,
) -> Result<Uuid> {
    host(&store, input.room).await?;
    if !input.confirmed {
        return Err("EXECUTION_CONFIRM");
    }
    if !docker::image_id(&input.image) {
        return Err("EXECUTION_IMAGE_ID");
    }
    let mut inner = execution.inner.lock().await;
    if inner.active.is_some() || inner.cleaning {
        return Err("EXECUTION_BUSY");
    }
    if inner
        .latest
        .as_ref()
        .is_some_and(|report| !report.cleanup_succeeded)
    {
        return Err("EXECUTION_CLEANUP");
    }
    let id = Uuid::new_v4();
    let (stop, mut stopped) = watch::channel(false);
    inner.active = Some(Active {
        id,
        image: input.image.clone(),
        stop,
    });
    let state = execution.inner().clone();
    drop(inner);
    tauri::async_runtime::spawn(async move {
        let timer = Instant::now();
        let mut attempted = false;
        let mut create_reply_received = false;
        let docker = Docker::new();
        let result = match &docker {
            Ok(docker) => {
                docker
                    .run_probe(
                        id,
                        &input.image,
                        &mut stopped,
                        &mut attempted,
                        &mut create_reply_received,
                    )
                    .await
            }
            Err(code) => Err(*code),
        };
        let cleaned = if attempted {
            match &docker {
                Ok(docker) => docker.cleanup(id).await,
                Err(_) => false,
            }
        } else {
            true
        };
        // If create timed out, a late daemon reply can race a negative inspect.
        // Require a later explicit cleanup instead of reporting a proven removal.
        let cleanup_succeeded = confirmed_cleanup(cleaned, attempted, create_reply_received);
        let (outcome, checks, error) = match result {
            Ok(checks) if checks.iter().all(|check| check.passed) && cleanup_succeeded => {
                ("passed_probe_only", checks, None)
            }
            Ok(checks) => (
                "failed",
                checks,
                Some(if cleanup_succeeded {
                    "EXECUTION_PROBE_FAILED"
                } else {
                    "EXECUTION_CLEANUP"
                }),
            ),
            Err("EXECUTION_CANCELLED") => ("cancelled", vec![], Some("EXECUTION_CANCELLED")),
            Err(code) => ("failed", vec![], Some(code)),
        };
        let report = ProbeReport {
            id,
            image: input.image,
            outcome,
            checks,
            error,
            cleanup_succeeded,
            elapsed_ms: timer.elapsed().as_millis().min(u64::MAX as u128) as u64,
        };
        let mut inner = state.inner.lock().await;
        if inner.active.as_ref().is_some_and(|active| active.id == id) {
            inner.active = None;
            inner.latest = Some(report);
        }
    });
    Ok(id)
}

fn confirmed_cleanup(removed: bool, attempted_create: bool, create_replied: bool) -> bool {
    removed && (!attempted_create || create_replied)
}

#[tauri::command]
pub async fn execution_cancel(
    room: Uuid,
    probe: Uuid,
    store: State<'_, LocalStore>,
    execution: State<'_, std::sync::Arc<Execution>>,
) -> Result<()> {
    host(&store, room).await?;
    let inner = execution.inner.lock().await;
    let active = inner
        .active
        .as_ref()
        .filter(|active| active.id == probe)
        .ok_or("EXECUTION_NO_PROBE")?;
    active.stop.send(true).map_err(|_| "EXECUTION_NO_PROBE")
}

#[tauri::command]
pub async fn execution_cleanup(
    room: Uuid,
    probe: Uuid,
    confirmed: bool,
    store: State<'_, LocalStore>,
    execution: State<'_, std::sync::Arc<Execution>>,
) -> Result<()> {
    host(&store, room).await?;
    if !confirmed {
        return Err("EXECUTION_CONFIRM");
    }
    let mut inner = execution.inner.lock().await;
    if inner.active.is_some() || inner.cleaning {
        return Err("EXECUTION_BUSY");
    }
    inner.cleaning = true;
    drop(inner);
    let result = match Docker::new() {
        Ok(docker) => docker.cleanup(probe).await,
        Err(_) => false,
    };
    let mut inner = execution.inner.lock().await;
    inner.cleaning = false;
    if result {
        if let Some(latest) = inner.latest.as_mut().filter(|report| report.id == probe) {
            latest.cleanup_succeeded = true;
        }
        Ok(())
    } else {
        Err("EXECUTION_CLEANUP")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_every_known_check_once() {
        let checks: Vec<_> = CHECKS
            .iter()
            .map(|name| serde_json::json!({"name":name,"passed":true}))
            .collect();
        decode_checks(&serde_json::to_string(&checks).unwrap()).unwrap();
        let mut duplicate = checks.clone();
        duplicate[0] = checks[1].clone();
        assert!(decode_checks(&serde_json::to_string(&duplicate).unwrap()).is_err());
        assert!(decode_checks("[]").is_err());
        assert!(decode_checks("raw docker output").is_err());
        let mut unexpected = checks;
        unexpected[0] = serde_json::json!({"name":"unknown","passed":true});
        assert!(decode_checks(&serde_json::to_string(&unexpected).unwrap()).is_err());
    }

    #[test]
    fn report_does_not_enable_project_execution() {
        let state = View {
            active: None,
            latest: None,
            cleaning: false,
            project_execution_enabled: false,
        };
        assert_eq!(
            serde_json::to_value(state).unwrap()["project_execution_enabled"],
            false
        );
    }

    #[test]
    fn a_create_timeout_keeps_cleanup_uncertain_even_after_negative_inspect() {
        assert!(confirmed_cleanup(true, false, false));
        assert!(confirmed_cleanup(true, true, true));
        assert!(!confirmed_cleanup(true, true, false));
        assert!(!confirmed_cleanup(false, true, true));
        assert!(!confirmed_cleanup(false, false, false));
    }
}
