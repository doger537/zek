mod node;

use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tauri::State;
use tokio::sync::watch;
use uuid::Uuid;

use super::{
    docker::{Container, Docker, Result},
    host,
    plans::{Plan, PlanRef, Record, Step},
    snapshot, Execution,
};
use crate::rooms::LocalStore;

const POLICY: &str = "node-offline-docker-v1";
const MAX_RUNS: usize = 16;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    plan: PlanRef,
    sha: String,
    digest: String,
    confirmed: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    id: Uuid,
    plan: PlanRef,
    sha: String,
    tree: String,
    image: String,
    manifest: String,
    plan_digest: String,
    policy: String,
    started: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    run: Identity,
    finished: u64,
    outcome: Outcome,
    error: Option<String>,
    cleanup_succeeded: bool,
    docker_client: Option<String>,
    docker_engine: Option<String>,
    checks: Vec<node::StepReport>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Passed,
    Failed,
    Cancelled,
    Interrupted,
}

pub(super) struct ActiveRun {
    run: Identity,
    stop: watch::Sender<bool>,
}

#[derive(Serialize)]
pub struct RunStatus {
    active: Option<Uuid>,
    busy: bool,
    recoverable: bool,
    recent: Vec<Report>,
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn state_path(store: &LocalStore) -> Result<PathBuf> {
    Ok(store
        .path
        .parent()
        .ok_or("EXECUTION_STATE")?
        .join("execution-runner"))
}

fn lock(path: &Path) -> Result<File> {
    fs::create_dir_all(path).map_err(|_| "EXECUTION_STATE")?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.join(".lock"))
        .map_err(|_| "EXECUTION_STATE")?;
    lock.try_lock().map_err(|_| "EXECUTION_BUSY")?;
    Ok(lock)
}

pub(super) fn write_new(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().ok_or("EXECUTION_STATE")?;
    let filename = path.file_name().ok_or("EXECUTION_STATE")?;
    // tempfile persists via Win32 directly, so both paths need the extended
    // path prefix when the room/plan/attempt directories exceed MAX_PATH.
    let root = fs::canonicalize(parent).map_err(|_| "EXECUTION_STATE")?;
    let mut pending = tempfile::NamedTempFile::new_in(&root).map_err(|_| "EXECUTION_STATE")?;
    serde_json::to_writer(&mut pending, value).map_err(|_| "EXECUTION_STATE")?;
    pending.flush().map_err(|_| "EXECUTION_STATE")?;
    pending
        .as_file()
        .sync_all()
        .map_err(|_| "EXECUTION_STATE")?;
    pending
        .persist_noclobber(root.join(filename))
        .map_err(|_| "EXECUTION_STATE")?;
    Ok(())
}

pub(super) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("EXECUTION_STATE"),
    };
    const LIMIT: u64 = 512 * 1024;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "EXECUTION_STATE")?;
    if bytes.len() as u64 > LIMIT {
        return Err("EXECUTION_STATE");
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "EXECUTION_STATE")
}

fn reports_path(store: &LocalStore, plan: &PlanRef) -> Result<PathBuf> {
    Ok(plan.path(store)?.join("runs"))
}

fn report_path(root: &Path, id: Uuid) -> PathBuf {
    root.join(format!("{id}.json"))
}

fn report_files(path: &Path) -> Result<Vec<(Uuid, PathBuf)>> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("EXECUTION_STATE"),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|_| "EXECUTION_STATE")?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            if let Some(id) = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| Uuid::parse_str(name).ok())
            {
                files.push((id, path));
            }
        }
    }
    Ok(files)
}

// Keep the same runtime lock through preview verification, or through the complete
// submission and revalidation, so another Studio process cannot supersede a run.
pub(super) fn review_guard(store: &LocalStore) -> Result<File> {
    let state = state_path(store)?;
    let guard = lock(&state)?;
    if read::<Identity>(&state.join("pending.json"))?.is_some() {
        return Err("EXECUTION_RECOVERY_REQUIRED");
    }
    Ok(guard)
}

#[derive(Debug)]
pub(super) struct RequiredChecks {
    pub digest: String,
    pub expires: u64,
    pub metadata: serde_json::Value,
}

fn mandatory(report: &Report, plan: &Plan, clock: u64) -> Result<u64> {
    if !matches!(report.outcome, Outcome::Passed)
        || report.error.is_some()
        || !report.cleanup_succeeded
        || plan.steps != [Step::Test, Step::Build]
        || !matches!(&report.checks[..], [test, build] if test.passed(Step::Test) && build.passed(Step::Build))
        || report
            .docker_client
            .as_deref()
            .is_none_or(|value| !node::version(value))
        || report
            .docker_engine
            .as_deref()
            .is_none_or(|value| !node::version(value))
    {
        return Err("REVIEW_CHECKS_REQUIRED");
    }
    let expires = report.finished.saturating_add(24 * 60 * 60);
    if report.finished < report.run.started || report.finished > clock || clock >= expires {
        return Err("REVIEW_CHECKS_EXPIRED");
    }
    Ok(expires)
}

pub(super) fn require_checks(
    store: &LocalStore,
    reference: &PlanRef,
    plan: &Plan,
    id: Uuid,
) -> Result<RequiredChecks> {
    let report: Report = read(&report_path(&reports_path(store, reference)?, id))?
        .ok_or("REVIEW_CHECKS_REQUIRED")?;
    let run = &report.run;
    if run.id != id
        || &run.plan != reference
        || run.policy != POLICY
        || run.sha != plan.sha
        || run.tree != plan.manifest.tree
        || run.image != plan.image
        || run.manifest != plan.manifest.digest
        || run.plan_digest != plan.digest
    {
        return Err("REVIEW_CHECKS_MISMATCH");
    }
    let expires = mandatory(&report, plan, now())?;
    let candidates =
        fs::read_dir(reference.candidate_path(store)?).map_err(|_| "EXECUTION_STATE")?;
    for entry in candidates {
        let path = entry.map_err(|_| "EXECUTION_STATE")?.path();
        let Some(plan_id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| Uuid::parse_str(name).ok())
        else {
            continue;
        };
        #[derive(Deserialize)]
        struct Stamp {
            run: Identity,
            finished: u64,
        }
        for (attempt, path) in report_files(&path.join("runs"))? {
            let stamp: Stamp = read(&path)?.ok_or("EXECUTION_STATE")?;
            if stamp.run.id != attempt
                || stamp.run.plan.plan != plan_id
                || stamp.run.plan.room != reference.room
                || stamp.run.plan.candidate != reference.candidate
            {
                return Err("REVIEW_CHECKS_MISMATCH");
            }
            // If two attempts cannot be ordered at the persisted precision, require a fresh run.
            if attempt != id && stamp.finished >= report.finished {
                return Err("REVIEW_CHECKS_SUPERSEDED");
            }
        }
    }
    let digest = snapshot::digest(&serde_json::to_vec(&report).map_err(|_| "EXECUTION_STATE")?);
    let metadata = serde_json::json!({
        "image": run.image, "policy": run.policy, "finished": report.finished,
        "docker_client": report.docker_client, "docker_engine": report.docker_engine,
        "checks": report.checks.iter().map(node::StepReport::metadata).collect::<Vec<_>>(),
    });
    Ok(RequiredChecks {
        digest,
        expires,
        metadata,
    })
}

impl Report {
    fn new(run: Identity) -> Self {
        Self {
            run,
            finished: 0,
            outcome: Outcome::Interrupted,
            error: None,
            cleanup_succeeded: true,
            docker_client: None,
            docker_engine: None,
            checks: vec![],
        }
    }

    fn finish(&mut self, result: Result<()>) {
        self.finished = now();
        self.error = result.err().map(str::to_owned);
        self.outcome = match result {
            Ok(()) => Outcome::Passed,
            Err("EXECUTION_CANCELLED") => Outcome::Cancelled,
            Err(_) => Outcome::Failed,
        };
    }
}

#[tauri::command]
pub async fn execution_run_start(
    input: RunRequest,
    store: State<'_, LocalStore>,
    execution: State<'_, Arc<Execution>>,
) -> Result<Uuid> {
    host(&store, input.plan.room).await?;
    if !input.confirmed {
        return Err("EXECUTION_CONFIRM");
    }
    let state = state_path(&store)?;
    let guard = lock(&state)?;
    let pending = state.join("pending.json");
    if read::<Identity>(&pending)?.is_some() {
        return Err("EXECUTION_RECOVERY_REQUIRED");
    }
    let record = input.plan.load(&store).await?;
    record.require_current(&store).await?;
    let plan = &record.plan;
    if input.sha != plan.sha || input.digest != plan.digest {
        return Err("EXECUTION_PLAN_CORRUPT");
    }
    let reports = reports_path(&store, &input.plan)?;
    if report_files(&reports)?.len() >= MAX_RUNS {
        return Err("EXECUTION_RUN_LIMIT");
    }
    let payload =
        snapshot::payload(&input.plan.path(&store)?.join("blobs"), &plan.manifest).await?;
    let run = Identity {
        id: Uuid::new_v4(),
        plan: input.plan,
        sha: plan.sha.clone(),
        tree: plan.manifest.tree.clone(),
        image: plan.image.clone(),
        manifest: plan.manifest.digest.clone(),
        plan_digest: plan.digest.clone(),
        policy: POLICY.into(),
        started: now(),
    };
    let id = run.id;
    fs::create_dir_all(&reports).map_err(|_| "EXECUTION_STATE")?;
    let mut active = execution.runner.lock().await;
    write_new(&pending, &run)?;
    let (stop, mut stopped) = watch::channel(false);
    *active = Some(ActiveRun {
        run: run.clone(),
        stop,
    });
    let shared = execution.inner().clone();
    let store = LocalStore::new(store.path.clone());
    tauri::async_runtime::spawn(async move {
        let mut report = Report::new(run);
        let result = execute(&store, record, payload, &mut stopped, &mut report).await;
        let mut active = shared.runner.lock().await;
        let result = if result.is_ok() && *stopped.borrow() {
            Err("EXECUTION_CANCELLED")
        } else {
            result
        };
        report.finish(result);
        if write_new(&report_path(&reports, id), &report).is_ok() && report.cleanup_succeeded {
            // If removing the checkpoint fails, recovery will see the already committed report.
            let _ = fs::remove_file(&pending);
        }
        drop(guard);
        *active = None;
    });
    Ok(id)
}

async fn execute(
    store: &LocalStore,
    record: Record,
    payload: Vec<u8>,
    stop: &mut watch::Receiver<bool>,
    report: &mut Report,
) -> Result<()> {
    record.require_current(store).await?;
    let docker = Docker::new()?;
    let environment = docker.environment(stop).await?;
    if environment.state != "ready_for_probe" {
        return Err("EXECUTION_ENGINE_POLICY");
    }
    report.docker_engine = environment.engine_version;
    let versions = docker
        .json(&["version", "--format", "{{json .}}"], stop)
        .await?;
    report.docker_client = versions["Client"]["Version"]
        .as_str()
        .filter(|value| node::version(value))
        .map(str::to_owned);
    if report.docker_client.is_none() {
        return Err("EXECUTION_OUTPUT");
    }
    docker.verify_image(&report.run.image, stop).await?;
    for &step in &record.plan.steps {
        record.require_current(store).await?;
        let (check, result, cleaned) = node::run(
            &docker,
            report.run.id,
            step,
            &report.run.image,
            &payload,
            stop,
        )
        .await;
        report.cleanup_succeeded &= cleaned;
        report.checks.push(check);
        result?;
    }
    record.require_current(store).await
}

#[tauri::command]
pub async fn execution_run_status(
    plan: PlanRef,
    store: State<'_, LocalStore>,
    execution: State<'_, Arc<Execution>>,
) -> Result<RunStatus> {
    host(&store, plan.room).await?;
    let active = execution.runner.lock().await;
    let active_id = active
        .as_ref()
        .filter(|active| active.run.plan == plan)
        .map(|active| active.run.id);
    let state = state_path(&store)?;
    // Take the same lock as start/recovery (without waiting) to recognize another Studio instance.
    let idle = active.is_none() && state_lock_available(&state)?;
    let pending = read::<Identity>(&state.join("pending.json"))?;
    let recoverable = idle
        && pending
            .as_ref()
            .is_some_and(|run| run.plan.room == plan.room);
    let root = reports_path(&store, &plan)?;
    let mut recent = Vec::new();
    for (id, path) in report_files(&root)? {
        let mut report: Report = read(&path)?.ok_or("EXECUTION_STATE")?;
        if report.run.id != id || report.run.plan != plan {
            return Err("EXECUTION_STATE");
        }
        report.cleanup_succeeded |= root.join(format!("{id}.cleaned")).is_file();
        recent.push(report);
    }
    recent.sort_by(|a, b| {
        b.run
            .started
            .cmp(&a.run.started)
            .then_with(|| b.run.id.cmp(&a.run.id))
    });
    Ok(RunStatus {
        active: active_id,
        busy: !idle || pending.is_some() && !recoverable,
        recoverable,
        recent,
    })
}

fn state_lock_available(state: &Path) -> Result<bool> {
    match lock(state) {
        Ok(_) => Ok(true),
        Err("EXECUTION_BUSY") => Ok(false),
        Err(code) => Err(code),
    }
}

#[tauri::command]
pub async fn execution_run_cancel(
    room: Uuid,
    run: Uuid,
    store: State<'_, LocalStore>,
    execution: State<'_, Arc<Execution>>,
) -> Result<()> {
    host(&store, room).await?;
    let active = execution.runner.lock().await;
    let active = active
        .as_ref()
        .filter(|active| active.run.plan.room == room && active.run.id == run)
        .ok_or("EXECUTION_NO_RUN")?;
    active.stop.send(true).map_err(|_| "EXECUTION_NO_RUN")
}

#[tauri::command]
pub async fn execution_run_recover(
    room: Uuid,
    confirmed: bool,
    store: State<'_, LocalStore>,
) -> Result<()> {
    host(&store, room).await?;
    if !confirmed {
        return Err("EXECUTION_CONFIRM");
    }
    recover(&store, room).await
}

async fn recover(store: &LocalStore, room: Uuid) -> Result<()> {
    let state = state_path(store)?;
    let _guard = lock(&state)?;
    let pending = state.join("pending.json");
    let run: Identity = read(&pending)?.ok_or("EXECUTION_NO_RUN")?;
    if run.plan.room != room || run.policy != POLICY {
        return Err("EXECUTION_NO_RUN");
    }
    let root = reports_path(store, &run.plan)?;
    let path = report_path(&root, run.id);
    let existing: Option<Report> = read(&path)?;
    if existing
        .as_ref()
        .is_some_and(|report| report.run.id != run.id || report.run.plan != run.plan)
    {
        return Err("EXECUTION_STATE");
    }
    let marker = root.join(format!("{}.cleaned", run.id));
    let already_clean = marker.is_file()
        || existing
            .as_ref()
            .is_some_and(|report| report.cleanup_succeeded);
    if !already_clean {
        let docker = Docker::new()?;
        for step in [Step::Test, Step::Build] {
            if !docker
                .remove(Container {
                    id: run.id,
                    step: Some(step),
                })
                .await
            {
                return Err("EXECUTION_CLEANUP");
            }
        }
    }
    if existing.is_none() {
        let mut report = Report::new(run);
        report.finished = now();
        report.error = Some("EXECUTION_INTERRUPTED".into());
        write_new(&path, &report)?;
    } else if !already_clean {
        write_new(&marker, &true)?;
    }
    fs::remove_file(&pending).map_err(|_| "EXECUTION_STATE")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::plans::CandidateRef;

    fn identity(image: String) -> Identity {
        Identity {
            id: Uuid::new_v4(),
            plan: PlanRef {
                room: Uuid::new_v4(),
                candidate: CandidateRef::Batch {
                    run: Uuid::new_v4(),
                },
                plan: Uuid::new_v4(),
            },
            sha: "a".repeat(40),
            tree: "b".repeat(40),
            image,
            manifest: "c".repeat(64),
            plan_digest: "d".repeat(64),
            policy: POLICY.into(),
            started: now(),
        }
    }

    fn passing_check(step: Step) -> node::StepReport {
        serde_json::from_value(serde_json::json!({
            "step": step, "command": step.argv(), "versions": {"node":"22.1.0","npm":"11.1.0"},
            "install": {"code":0,"signal":null}, "script":{"code":0,"signal":null},
            "container_exit_code":0,"oom_killed":false,"elapsed_ms":123,"log":"PRIVATE_LOG_FIXTURE",
            "log_truncated":false,"error":null,
        }))
        .unwrap()
    }

    #[test]
    fn review_gate_checks_exact_fresh_evidence_and_rejects_a_newer_failed_run() {
        let root = tempfile::tempdir().unwrap();
        let store = LocalStore::new(root.path().join("workspace.sqlite"));
        let mut run = identity(format!("sha256:{}", "e".repeat(64)));
        run.started -= 10;
        let plan: Plan = serde_json::from_value(serde_json::json!({
            "id":run.plan.plan,"created":run.started,"room":run.plan.room,"candidate":run.plan.candidate,
            "sha":run.sha,"image":run.image,"policy":"node-offline-preparation-v1","steps":["test","build"],
            "commands":[Step::Test.argv(),Step::Build.argv()],
            "manifest":{"commit":run.sha,"tree":run.tree,"files":[],"bytes":0,"digest":run.manifest},
            "digest":run.plan_digest,"current":true,"project_execution_enabled":false,
        })).unwrap();
        let mut report = Report::new(run.clone());
        report.finish(Ok(()));
        report.finished = run.started + 1;
        report.docker_client = Some("29.10.2".into());
        report.docker_engine = report.docker_client.clone();
        report.checks = vec![passing_check(Step::Test)];
        assert_eq!(
            mandatory(&report, &plan, now()),
            Err("REVIEW_CHECKS_REQUIRED")
        );
        report.checks.push(passing_check(Step::Build));
        assert_eq!(
            mandatory(&report, &plan, report.finished + 86400),
            Err("REVIEW_CHECKS_EXPIRED")
        );
        report.cleanup_succeeded = false;
        assert_eq!(
            mandatory(&report, &plan, now()),
            Err("REVIEW_CHECKS_REQUIRED")
        );
        report.cleanup_succeeded = true;
        let reports = reports_path(&store, &run.plan).unwrap();
        fs::create_dir_all(&reports).unwrap();
        write_new(&report_path(&reports, run.id), &report).unwrap();
        let checks = require_checks(&store, &run.plan, &plan, run.id).unwrap();
        assert!(!checks.metadata.to_string().contains("PRIVATE_LOG_FIXTURE"));
        let mut different_plan = plan.clone();
        different_plan.digest = "z".repeat(64);
        assert_eq!(
            require_checks(&store, &run.plan, &different_plan, run.id).unwrap_err(),
            "REVIEW_CHECKS_MISMATCH"
        );
        let mut next = run.clone();
        next.id = Uuid::new_v4();
        next.plan.plan = Uuid::new_v4();
        let reports = reports_path(&store, &next.plan).unwrap();
        fs::create_dir_all(&reports).unwrap();
        let mut failed = Report::new(next.clone());
        failed.finish(Err("EXECUTION_SCRIPT_FAILED"));
        write_new(&report_path(&reports, next.id), &failed).unwrap();
        assert_eq!(
            require_checks(&store, &run.plan, &plan, run.id).unwrap_err(),
            "REVIEW_CHECKS_SUPERSEDED"
        );
    }

    #[test]
    fn checkpoint_and_report_are_immutable_and_cross_process_lock_is_exclusive() {
        let root = tempfile::tempdir().unwrap();
        let lockfile = lock(root.path()).unwrap();
        assert_eq!(lock(root.path()).unwrap_err(), "EXECUTION_BUSY");
        let pending = root.path().join("pending.json");
        let run = identity(format!("sha256:{}", "e".repeat(64)));
        write_new(&pending, &run).unwrap();
        assert!(write_new(&pending, &identity(run.image.clone())).is_err());
        drop(lockfile);
        let _reopened = lock(root.path()).unwrap();
        let loaded: Identity = read(&pending).unwrap().unwrap();
        assert_eq!(loaded.id, run.id);
        assert_eq!(loaded.plan, run.plan);
        let report = Report::new(loaded);
        let path = report_path(root.path(), run.id);
        write_new(&path, &report).unwrap();
        assert!(write_new(&path, &report).is_err());
        let stored: Report = read(&path).unwrap().unwrap();
        assert!(matches!(stored.outcome, Outcome::Interrupted));
    }

    #[test]
    fn evidence_can_be_persisted_under_long_plan_paths() {
        let root = tempfile::tempdir().unwrap();
        let mut nested = root.path().to_path_buf();
        for _ in 0..7 {
            nested.push(Uuid::new_v4().to_string());
        }
        fs::create_dir_all(&nested).unwrap();
        let path = report_path(&nested, Uuid::new_v4());
        assert!(path.as_os_str().len() > 260);
        write_new(&path, &true).unwrap();
        assert_eq!(read::<bool>(&path).unwrap(), Some(true));
        assert!(write_new(&path, &false).is_err());
    }

    #[tokio::test]
    #[ignore = "requires Docker Desktop and LAS_EXECUTION_TEST_IMAGE set to a trusted local immutable image"]
    async fn real_docker_recovers_interrupted_checkpoint_without_passing_it() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("workspace.sqlite");
        let store = LocalStore::new(db.clone());
        let run = identity(std::env::var("LAS_EXECUTION_TEST_IMAGE").unwrap());
        let state = state_path(&store).unwrap();
        let reports = reports_path(&store, &run.plan).unwrap();
        fs::create_dir_all(&reports).unwrap();
        let pending = state.join("pending.json");
        let guard = lock(&state).unwrap();
        write_new(&pending, &run).unwrap();
        let docker = Docker::new().unwrap();
        let (_sender, mut stop) = watch::channel(false);
        docker.verify_image(&run.image, &mut stop).await.unwrap();
        let test = Container {
            id: run.id,
            step: Some(Step::Test),
        };
        let mut replied = false;
        let container = docker
            .create(test, &run.image, &mut stop, &mut replied)
            .await
            .unwrap();
        assert!(replied);
        // Simulate process exit before it could write evidence or remove the container.
        drop(guard);
        let reopened = LocalStore::new(db);
        assert_eq!(
            recover(&reopened, Uuid::new_v4()).await,
            Err("EXECUTION_NO_RUN")
        );
        recover(&reopened, run.plan.room).await.unwrap();
        assert!(!pending.exists());
        assert!(docker
            .inspect(test, &run.image, &container, &mut stop)
            .await
            .is_err());
        let report: Report = read(&report_path(&reports, run.id)).unwrap().unwrap();
        assert_eq!(report.run.id, run.id);
        assert!(matches!(report.outcome, Outcome::Interrupted));
        assert!(report.cleanup_succeeded);
        assert!(report.checks.is_empty());
    }
}
