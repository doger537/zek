use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;
use tokio::{fs, io::AsyncReadExt};
use uuid::Uuid;

use super::{
    docker::{image_id, Result},
    snapshot, Execution,
};
use crate::{
    integration::{self, VerifiedCandidate},
    rooms::LocalStore,
};

const POLICY: &str = "node-offline-preparation-v1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CandidateRef {
    Single { task: Uuid, run: Uuid },
    Batch { run: Uuid },
}

impl CandidateRef {
    fn path(&self, root: &Path) -> PathBuf {
        match self {
            Self::Single { run, .. } => root.join("single").join(run.to_string()),
            Self::Batch { run } => root.join("batch").join(run.to_string()),
        }
    }

    async fn verify(&self, store: &LocalStore, room: Uuid, sha: &str) -> Result<VerifiedCandidate> {
        match self {
            Self::Single { task, run } => {
                integration::execution_candidate(store, room, *task, *run, sha).await
            }
            Self::Batch { run } => {
                integration::batch::execution_candidate(store, room, *run, sha).await
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Test,
    Build,
}

impl Step {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Build => "build",
        }
    }
    pub(super) fn argv(self) -> Vec<String> {
        ["npm", "--offline", "run", self.name()]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }
}

fn steps_valid(steps: &[Step]) -> bool {
    matches!(steps, [Step::Test] | [Step::Test, Step::Build])
}

fn validate_package(package: &Value, steps: &[Step]) -> Result<()> {
    if !steps_valid(steps) {
        return Err("EXECUTION_PLAN_STEPS");
    }
    for step in steps {
        let script = package["scripts"][step.name()]
            .as_str()
            .ok_or("EXECUTION_NODE_SCRIPT")?;
        if script.trim().is_empty() || script.len() > 4096 || script.chars().any(char::is_control) {
            return Err("EXECUTION_NODE_SCRIPT");
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepare {
    room: Uuid,
    candidate: CandidateRef,
    sha: String,
    image: String,
    steps: Vec<Step>,
    confirmed: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    id: Uuid,
    created: u64,
    room: Uuid,
    candidate: CandidateRef,
    pub(super) sha: String,
    pub(super) image: String,
    policy: String,
    pub(super) steps: Vec<Step>,
    commands: Vec<Vec<String>>,
    pub(super) manifest: snapshot::Manifest,
    pub(super) digest: String,
    current: bool,
    project_execution_enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlanRef {
    pub(super) room: Uuid,
    pub(super) candidate: CandidateRef,
    pub(super) plan: Uuid,
}

impl PlanRef {
    pub(super) fn path(&self, store: &LocalStore) -> Result<PathBuf> {
        Ok(self.candidate_path(store)?.join(self.plan.to_string()))
    }

    pub(super) fn candidate_path(&self, store: &LocalStore) -> Result<PathBuf> {
        base_path(store, self.room, &self.candidate)
    }

    pub(super) async fn load(&self, store: &LocalStore) -> Result<Record> {
        read(&self.path(store)?, self.room, &self.candidate).await
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub plan: Plan,
    binding: Value,
}

impl Record {
    pub(super) async fn require_current(&self, store: &LocalStore) -> Result<()> {
        self.current_candidate(store).await.map(|_| ())
    }

    pub(super) async fn current_candidate(&self, store: &LocalStore) -> Result<VerifiedCandidate> {
        let source = self
            .plan
            .candidate
            .verify(store, self.plan.room, &self.plan.sha)
            .await?;
        if source.binding != self.binding {
            return Err("INTEGRATION_STALE");
        }
        Ok(source)
    }
}

fn fingerprint(record: &Record) -> Result<String> {
    let plan = &record.plan;
    let bytes = serde_json::to_vec(&json!([
        plan.room,
        plan.candidate,
        plan.sha,
        plan.image,
        plan.policy,
        plan.steps,
        plan.commands,
        plan.manifest.digest,
        record.binding
    ]))
    .map_err(|_| "EXECUTION_STATE")?;
    Ok(snapshot::digest(&bytes))
}

fn base_path(store: &LocalStore, room: Uuid, candidate: &CandidateRef) -> Result<PathBuf> {
    let path = store
        .path
        .parent()
        .ok_or("EXECUTION_STATE")?
        .join("execution-plans")
        .join(room.to_string());
    Ok(candidate.path(&path))
}

async fn directories(path: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = match fs::read_dir(path).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("EXECUTION_STATE"),
    };
    let mut result = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(|_| "EXECUTION_STATE")? {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| Uuid::parse_str(name).is_ok())
        {
            result.push(entry.path());
        }
    }
    Ok(result)
}

async fn prepare(input: Prepare, store: &LocalStore) -> Result<Plan> {
    if !input.confirmed {
        return Err("EXECUTION_CONFIRM");
    }
    if !image_id(&input.image) {
        return Err("EXECUTION_IMAGE_ID");
    }
    if !las_protocol::lasp::object_id(&input.sha) {
        return Err("EXECUTION_CANDIDATE");
    }
    if !steps_valid(&input.steps) {
        return Err("EXECUTION_PLAN_STEPS");
    }
    let source = input
        .candidate
        .verify(store, input.room, &input.sha)
        .await?;
    let path = base_path(store, input.room, &input.candidate)?;
    fs::create_dir_all(&path)
        .await
        .map_err(|_| "EXECUTION_STATE")?;
    // Keep the per-candidate quota consistent across Studio processes of this OS user.
    let quota_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join(".preparation.lock"))
        .map_err(|_| "EXECUTION_STATE")?;
    quota_lock.try_lock().map_err(|_| "EXECUTION_BUSY")?;
    if directories(&path).await?.len() >= 16 {
        return Err("EXECUTION_PLAN_LIMIT");
    }
    let pending = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(&path)
        .map_err(|_| "EXECUTION_STATE")?;
    let snapshot =
        snapshot::prepare(&source.repo, &input.sha, &pending.path().join("blobs")).await?;
    validate_package(&snapshot.package, &input.steps)?;
    if input
        .candidate
        .verify(store, input.room, &input.sha)
        .await?
        .binding
        != source.binding
    {
        return Err("INTEGRATION_STALE");
    }
    let mut record = Record {
        binding: source.binding,
        plan: Plan {
            id: Uuid::new_v4(),
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            room: input.room,
            candidate: input.candidate,
            sha: input.sha,
            image: input.image,
            policy: POLICY.into(),
            commands: input.steps.iter().map(|step| step.argv()).collect(),
            steps: input.steps,
            manifest: snapshot.manifest,
            digest: String::new(),
            current: true,
            project_execution_enabled: false,
        },
    };
    record.plan.digest = fingerprint(&record)?;
    fs::write(
        pending.path().join("record.json"),
        serde_json::to_vec(&record).map_err(|_| "EXECUTION_STATE")?,
    )
    .await
    .map_err(|_| "EXECUTION_STATE")?;
    fs::rename(pending.path(), path.join(record.plan.id.to_string()))
        .await
        .map_err(|_| "EXECUTION_STATE")?;
    Ok(record.plan)
}

async fn read(path: &Path, room: Uuid, candidate: &CandidateRef) -> Result<Record> {
    let mut bytes = Vec::new();
    fs::File::open(path.join("record.json"))
        .await
        .map_err(|_| "EXECUTION_PLAN_CORRUPT")?
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "EXECUTION_PLAN_CORRUPT")?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("EXECUTION_PLAN_CORRUPT");
    }
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| "EXECUTION_PLAN_CORRUPT")?;
    let plan = &record.plan;
    if plan.room != room
        || plan.candidate != *candidate
        || path.file_name().and_then(|name| name.to_str()) != Some(plan.id.to_string().as_str())
        || plan.policy != POLICY
        || !steps_valid(&plan.steps)
        || !image_id(&plan.image)
        || plan.sha != plan.manifest.commit
        || plan.project_execution_enabled
        || plan.commands
            != plan
                .steps
                .iter()
                .map(|step| step.argv())
                .collect::<Vec<_>>()
        || plan.digest != fingerprint(&record)?
    {
        return Err("EXECUTION_PLAN_CORRUPT");
    }
    snapshot::verify(&path.join("blobs"), &plan.manifest)
        .await
        .map_err(|_| "EXECUTION_PLAN_CORRUPT")?;
    Ok(record)
}

#[tauri::command]
pub async fn execution_plan_prepare(
    input: Prepare,
    store: State<'_, LocalStore>,
    execution: State<'_, std::sync::Arc<Execution>>,
) -> Result<Plan> {
    let _guard = execution.plans.try_lock().map_err(|_| "EXECUTION_BUSY")?;
    prepare(input, &store).await
}

#[tauri::command]
pub async fn execution_plans(
    room: Uuid,
    candidate: CandidateRef,
    store: State<'_, LocalStore>,
) -> Result<Vec<Plan>> {
    list(&store, room, &candidate).await
}

async fn list(store: &LocalStore, room: Uuid, candidate: &CandidateRef) -> Result<Vec<Plan>> {
    integration::host_workspace(store, room).await?;
    let mut records = Vec::new();
    for path in directories(&base_path(store, room, candidate)?).await? {
        records.push(read(&path, room, candidate).await?);
    }
    records.sort_by(|a, b| {
        b.plan
            .created
            .cmp(&a.plan.created)
            .then_with(|| b.plan.id.cmp(&a.plan.id))
    });
    let mut plans = Vec::new();
    for mut record in records.into_iter().take(8) {
        record.plan.current = candidate
            .verify(store, room, &record.plan.sha)
            .await
            .is_ok_and(|source| source.binding == record.binding);
        plans.push(record.plan);
    }
    Ok(plans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::development::git;
    use las_application::rooms::RoomRepository;
    use las_domain::{workspace::WorkspaceCommand, CreateRoom, RoomCommand};

    async fn ok(root: &Path, args: &[&str]) -> String {
        let (text, code) = git::run(root, args).await.unwrap();
        assert_eq!(code, 0, "{args:?}");
        text.trim().into()
    }

    async fn fixture() -> (
        tempfile::TempDir,
        LocalStore,
        Uuid,
        CandidateRef,
        String,
        PathBuf,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::new(dir.path().join("workspace.sqlite"));
        let repo = store.get().await.map_err(|_| "storage").unwrap();
        let room = repo
            .create_local_room(
                Uuid::new_v4(),
                CreateRoom {
                    name: "Plan".into(),
                    owner_name: "Host".into(),
                },
            )
            .await
            .unwrap();
        let actor = repo.local_principal(room.id).await.unwrap();
        let details = serde_json::from_value(json!({"title":"Prepare checks","description":"test","criteria":"verified","priority":"normal","tags":[],"dependencies":[]})).unwrap();
        let task = repo
            .execute(
                actor,
                Uuid::new_v4(),
                RoomCommand::Workspace {
                    change: WorkspaceCommand::CreateTask { details },
                },
            )
            .await
            .unwrap();
        let source = dir.path().join("source");
        fs::create_dir(&source).await.unwrap();
        ok(&source, &["init", "-q", "--template=", "-b", "main"]).await;
        ok(&source, &["config", "core.autocrlf", "false"]).await;
        fs::write(
            source.join("package.json"),
            br#"{"scripts":{"test":"node test.js","build":"node build.js"}}"#,
        )
        .await
        .unwrap();
        fs::write(source.join("package-lock.json"), b"{}")
            .await
            .unwrap();
        commit(&source, "initial").await;
        let base = ok(&source, &["rev-parse", "HEAD"]).await;
        ok(&source, &["checkout", "-q", "-b", "task/check"]).await;
        fs::write(source.join("test.js"), b"test fixture\n")
            .await
            .unwrap();
        commit(&source, "test source").await;
        let sha = ok(&source, &["rev-parse", "HEAD"]).await;
        let run = Uuid::new_v4();
        let path = dir
            .path()
            .join("integration")
            .join(room.id.to_string())
            .join(task.resource_id.to_string())
            .join(run.to_string());
        let git_path = path.join("repo.git");
        fs::create_dir_all(&git_path).await.unwrap();
        ok(&git_path, &["init", "--bare", "--template=", "."]).await;
        let url = url::Url::from_directory_path(&source).unwrap();
        ok(
            &git_path,
            &[
                "fetch",
                "--no-tags",
                "--",
                url.as_str(),
                "refs/heads/task/check:refs/heads/studio/integration",
                "refs/heads/main:refs/studio/target",
            ],
        )
        .await;
        let record = json!({"scope":{"task_version":task.version,"contract":null},"attempt":{"id":run,"submission":Uuid::new_v4(),"created":0,"directory":source,
            "source_branch":"task/check","target_branch":"main","base_sha":base,"source_sha":sha,"target_sha":base,"files":["test.js"],
            "outcome":{"state":"ready","sha":sha,"diff":"test diff"},"current":true,"reviewed_sha":null,"reviewed_by":null}});
        fs::write(
            path.join("record.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .await
        .unwrap();
        (
            dir,
            store,
            room.id,
            CandidateRef::Single {
                task: task.resource_id,
                run,
            },
            sha,
            source,
        )
    }

    async fn commit(path: &Path, message: &str) {
        ok(path, &["add", "--all"]).await;
        ok(
            path,
            &[
                "-c",
                "user.name=Studio Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                message,
            ],
        )
        .await;
    }

    fn input(room: Uuid, candidate: CandidateRef, sha: String) -> Prepare {
        Prepare {
            room,
            candidate,
            sha,
            image: format!("sha256:{}", "a".repeat(64)),
            steps: vec![Step::Test, Step::Build],
            confirmed: true,
        }
    }

    #[tokio::test]
    async fn plan_survives_restart_has_exact_bytes_and_becomes_historical_after_target_change() {
        let (dir, store, room, candidate, sha, source) = fixture().await;
        fs::write(source.join("test.js"), b"uncommitted outside snapshot\n")
            .await
            .unwrap();
        let plan = prepare(input(room, candidate.clone(), sha.clone()), &store)
            .await
            .unwrap();
        assert_eq!(plan.manifest.commit, sha);
        assert!(!plan.project_execution_enabled);
        assert_eq!(plan.commands, [Step::Test.argv(), Step::Build.argv()]);
        let before = list(&store, room, &candidate).await.unwrap();
        assert!(before[0].current);
        let base = base_path(&store, room, &candidate)
            .unwrap()
            .join(plan.id.to_string());
        let file = plan
            .manifest
            .files
            .iter()
            .position(|file| file.path == "test.js")
            .unwrap();
        assert_eq!(
            fs::read(base.join("blobs").join(format!("{file:04}.blob")))
                .await
                .unwrap(),
            b"test fixture\n"
        );
        store
            .get()
            .await
            .map_err(|_| "store")
            .unwrap()
            .close()
            .await;
        let reopened = LocalStore::new(dir.path().join("workspace.sqlite"));
        assert_eq!(
            list(&reopened, room, &candidate).await.unwrap()[0].digest,
            plan.digest
        );
        // Move only this fixture's target ref; no working file is reset or stashed.
        ok(&source, &["update-ref", "refs/heads/main", &sha]).await;
        assert!(!list(&reopened, room, &candidate).await.unwrap()[0].current);
        assert!(matches!(
            prepare(input(room, candidate, sha), &reopened).await,
            Err("INTEGRATION_STALE")
        ));
        assert_eq!(
            fs::read(source.join("test.js")).await.unwrap(),
            b"uncommitted outside snapshot\n"
        );
    }

    #[tokio::test]
    async fn bad_confirmation_steps_sha_or_manifest_cannot_prepare_or_validate_a_plan() {
        let (_dir, store, room, candidate, sha, _source) = fixture().await;
        let mut missing = input(room, candidate.clone(), sha.clone());
        missing.confirmed = false;
        assert!(matches!(
            prepare(missing, &store).await,
            Err("EXECUTION_CONFIRM")
        ));
        let mut wrong = input(room, candidate.clone(), sha.clone());
        wrong.steps = vec![Step::Build];
        assert!(matches!(
            prepare(wrong, &store).await,
            Err("EXECUTION_PLAN_STEPS")
        ));
        let mut wrong = input(room, candidate.clone(), sha.clone());
        wrong.image = "node:latest".into();
        assert!(matches!(
            prepare(wrong, &store).await,
            Err("EXECUTION_IMAGE_ID")
        ));
        assert!(matches!(
            prepare(input(room, candidate.clone(), "f".repeat(40)), &store).await,
            Err("INTEGRATION_STALE")
        ));
        let plan = prepare(input(room, candidate.clone(), sha), &store)
            .await
            .unwrap();
        let path = base_path(&store, room, &candidate)
            .unwrap()
            .join(plan.id.to_string());
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.parent().unwrap().join(".preparation.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert!(matches!(
            prepare(input(room, candidate.clone(), plan.sha.clone()), &store).await,
            Err("EXECUTION_BUSY")
        ));
        drop(lock);
        let mut record = read(&path, room, &candidate).await.unwrap();
        record.plan.commands = vec![vec!["shell".into(), "do something".into()]];
        record.plan.digest = fingerprint(&record).unwrap();
        fs::write(
            path.join("record.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .await
        .unwrap();
        assert!(matches!(
            read(&path, room, &candidate).await,
            Err("EXECUTION_PLAN_CORRUPT")
        ));
    }

    #[test]
    fn script_selection_never_accepts_user_commands_or_build_only() {
        let package = json!({"scripts":{"test":"node test.js","build":"node build.js"}});
        validate_package(&package, &[Step::Test, Step::Build]).unwrap();
        for steps in [
            vec![],
            vec![Step::Build],
            vec![Step::Test, Step::Test],
            vec![Step::Build, Step::Test],
        ] {
            assert_eq!(
                validate_package(&package, &steps).unwrap_err(),
                "EXECUTION_PLAN_STEPS"
            );
        }
        assert!(validate_package(&json!({"scripts":{"test":false}}), &[Step::Test]).is_err());
        assert!(validate_package(&json!({"scripts":{"test":""}}), &[Step::Test]).is_err());
    }
}
