use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use las_application::rooms::RoomRepository;
use las_domain::{planning::Contract, workspace::Item, Counter, Role};
use las_protocol::lasp::{object_id, safe_path, ChangeSet};
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::{fs, sync::Mutex};
use uuid::Uuid;

use crate::{development::git, rooms::LocalStore};

pub mod batch;
pub mod conflicts;

type Result<T> = std::result::Result<T, &'static str>;

pub(crate) const CANDIDATE: &str = "refs/heads/studio/integration";

pub(crate) struct VerifiedCandidate {
    pub repo: PathBuf,
    pub binding: serde_json::Value,
    pub target_sha: String,
    pub target_branch: String,
    pub approved_by: Option<Uuid>,
    pub contract: Option<Contract>,
}

pub(crate) async fn execution_candidate(
    store: &LocalStore,
    room: Uuid,
    task: Uuid,
    run: Uuid,
    sha: &str,
) -> Result<VerifiedCandidate> {
    let (_, scope) = room_scope(store, room, task).await?;
    let path = runs_path(store, room, task)?.join(run.to_string());
    let record = read_record(&path).await?;
    let entry = &record.attempt;
    let Outcome::Ready { sha: actual, .. } = &entry.outcome else {
        return Err("EXECUTION_CANDIDATE");
    };
    let repo = path.join("repo.git");
    if entry.id != run
        || actual != sha
        || !is_current(&record, &scope).await
        || git::value(&repo, &["rev-parse", "--verify", CANDIDATE]).await? != sha
    {
        return Err("INTEGRATION_STALE");
    }
    Ok(VerifiedCandidate {
        repo,
        binding: serde_json::json!({"scope":scope,"sha":sha,"task":task,"run":run,"submission":entry.submission,
        "directory":entry.directory,"source":entry.source_sha,"target":entry.target_sha,"source_branch":entry.source_branch,"target_branch":entry.target_branch}),
        target_sha: entry.target_sha.clone(),
        target_branch: entry.target_branch.clone(),
        approved_by: entry
            .reviewed_by
            .filter(|_| entry.reviewed_sha.as_deref() == Some(sha)),
        contract: scope.contract.map(|(_, _, contract)| contract),
    })
}

#[derive(Default)]
pub struct Integration(Mutex<()>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepare {
    room: Uuid,
    task: Uuid,
    submission: Uuid,
    directory: PathBuf,
    target: String,
    confirmed: bool,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Scope {
    task_version: Counter,
    contract: Option<(Uuid, Counter, Contract)>,
}

#[derive(Serialize, Deserialize)]
pub struct Attempt {
    id: Uuid,
    submission: Uuid,
    created: u64,
    directory: PathBuf,
    source_branch: String,
    target_branch: String,
    base_sha: String,
    source_sha: String,
    target_sha: String,
    files: Vec<String>,
    outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolution_of: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_by: Option<Uuid>,
    #[serde(default)]
    current: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewed_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewed_by: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Outcome {
    Ready { sha: String, diff: String },
    Conflict { paths: Vec<String> },
}

#[derive(Serialize, Deserialize)]
struct Record {
    attempt: Attempt,
    scope: Scope,
}

pub(crate) fn valid_branch(value: &str) -> bool {
    matches!(value, "main" | "master") || las_protocol::lasp::safe_branch(value)
}

async fn git_ok(root: &Path, args: &[&str], error: &'static str) -> Result<String> {
    let (output, ok) = git::git(root, args).await?;
    if !ok {
        return Err(error);
    }
    Ok(output)
}

async fn branch_sha(root: &Path, branch: &str) -> Result<String> {
    if !valid_branch(branch) {
        return Err("INTEGRATION_BRANCH");
    }
    let reference = format!("refs/heads/{branch}^{{commit}}");
    let sha = git_ok(
        root,
        &["rev-parse", "--verify", "--end-of-options", &reference],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    let sha = sha.trim();
    if !object_id(sha) {
        return Err("INTEGRATION_OBJECTS");
    }
    Ok(sha.to_owned())
}

pub(crate) async fn ancestor(root: &Path, old: &str, new: &str) -> Result<bool> {
    match git::run(root, &["merge-base", "--is-ancestor", old, new])
        .await?
        .1
    {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err("INTEGRATION_OBJECTS"),
    }
}

pub(crate) async fn check_diff(root: &Path, base: &str, head: &str) -> Result<Vec<String>> {
    let raw = git_ok(
        root,
        &[
            "diff-tree",
            "--raw",
            "-r",
            "-z",
            "--no-renames",
            base,
            head,
            "--",
        ],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    let fields: Vec<_> = raw.split_terminator('\0').collect();
    let (pairs, remainder) = fields.as_chunks::<2>();
    if !remainder.is_empty() || pairs.len() > 1000 {
        return Err("GIT_PATH_RESTRICTED");
    }
    let mut paths = BTreeSet::new();
    let mut normalized = BTreeSet::new();
    for pair in pairs {
        let mut metadata = pair[0].trim_start_matches(':').split_ascii_whitespace();
        if !metadata
            .by_ref()
            .take(2)
            .all(|mode| matches!(mode, "000000" | "100644" | "100755"))
        {
            return Err("GIT_PATH_RESTRICTED");
        }
        let path = pair[1];
        if !safe_path(path)
            || !git::viewable(Path::new(path))
            || path.contains('\u{fffd}')
            || !normalized.insert(path.to_lowercase())
        {
            return Err("GIT_PATH_RESTRICTED");
        }
        paths.insert(path.to_owned());
    }
    git_ok(
        root,
        &[
            "diff",
            "--check",
            "--no-ext-diff",
            "--no-textconv",
            base,
            head,
            "--",
        ],
        "INTEGRATION_WHITESPACE",
    )
    .await?;
    Ok(paths.into_iter().collect())
}

async fn check_contract(root: &Path, sha: &str, scope: &Scope) -> Result<()> {
    let Some((_, _, contract)) = &scope.contract else {
        return Ok(());
    };
    let object = format!("{sha}:contract.json");
    let text = git_ok(root, &["cat-file", "blob", &object], "INTEGRATION_CONTRACT").await?;
    if text.len() > 32 * 1024 {
        return Err("INTEGRATION_CONTRACT");
    }
    let data: Contract = serde_json::from_str(&text).map_err(|_| "INTEGRATION_CONTRACT")?;
    data.validate().map_err(|_| "INTEGRATION_CONTRACT")?;
    if &data != contract {
        return Err("INTEGRATION_CONTRACT");
    }
    Ok(())
}

async fn prepare_git(
    root: &Path,
    source_directory: &Path,
    metadata: &ChangeSet,
    target: &str,
    scope: &Scope,
) -> Result<(String, Vec<String>, Outcome)> {
    if !valid_branch(target)
        || !las_protocol::lasp::safe_branch(&metadata.branch)
        || target.eq_ignore_ascii_case(&metadata.branch)
        || !object_id(&metadata.base_commit)
        || !object_id(&metadata.head_commit)
        || metadata.base_commit.len() != metadata.head_commit.len()
    {
        return Err("INTEGRATION_BRANCH");
    }
    let object_format = if metadata.head_commit.len() == 64 {
        "--object-format=sha256"
    } else {
        "--object-format=sha1"
    };
    git_ok(
        root,
        &["init", "--bare", "--template=", object_format, "."],
        "INTEGRATION_STORAGE",
    )
    .await?;
    let source_ref = format!("refs/heads/{}:refs/studio/input", metadata.branch);
    let target_ref = format!("refs/heads/{target}:refs/studio/target");
    // Canonical Windows paths use a verbatim prefix (\\?\C:\...), which Git fetch
    // can misinterpret as a remote. A file URL preserves spaces and Unicode too.
    let source_url =
        url::Url::from_directory_path(source_directory).map_err(|_| "INTEGRATION_OBJECTS")?;
    git_ok(
        root,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--",
            source_url.as_str(),
            &source_ref,
            &target_ref,
        ],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    let resolve = ["rev-parse", "--verify", "refs/studio/input^{commit}"];
    let source = git::value(root, &resolve).await?;
    let target = git::value(
        root,
        &["rev-parse", "--verify", "refs/studio/target^{commit}"],
    )
    .await?;
    let base = metadata.base_commit.to_ascii_lowercase();
    if !source.eq_ignore_ascii_case(&metadata.head_commit)
        || !object_id(&target)
        || base == source
        || !ancestor(root, &base, &source).await?
        || !ancestor(root, &base, &target).await?
    {
        return Err("INTEGRATION_OBJECTS");
    }
    if ancestor(root, &source, &target).await? {
        return Err("INTEGRATION_ALREADY_MERGED");
    }

    let files = check_diff(root, &base, &source).await?;
    let mut declared = metadata.changed_files.clone();
    declared.sort_unstable();
    if files.is_empty() || files != declared {
        return Err("INTEGRATION_SCOPE");
    }
    check_contract(root, &source, scope).await?;

    let (merge, code) = git::run(
        root,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &target,
            &source,
        ],
    )
    .await?;
    let mut parts = merge.split_terminator('\0');
    let tree = parts
        .next()
        .filter(|value| object_id(value))
        .ok_or("INTEGRATION_MERGE")?;
    let outcome = match code {
        0 => finish_candidate(root, tree, &target, &source, scope).await?,
        1 => {
            git_ok(
                root,
                &["update-ref", "refs/studio/conflict", tree],
                "INTEGRATION_STORAGE",
            )
            .await?;
            let paths = parts
                .take_while(|value| !value.is_empty())
                .map(str::to_owned)
                .collect();
            Outcome::Conflict { paths }
        }
        _ => return Err("INTEGRATION_MERGE"),
    };
    Ok((target, files, outcome))
}

async fn finish_candidate(
    root: &Path,
    tree: &str,
    target: &str,
    source: &str,
    scope: &Scope,
) -> Result<Outcome> {
    let sha = git_ok(
        root,
        &[
            "-c",
            "user.name=Local AI Studio",
            "-c",
            "user.email=studio@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit-tree",
            tree,
            "-p",
            target,
            "-p",
            source,
            "-m",
            "Local AI Studio integration candidate",
        ],
        "INTEGRATION_MERGE",
    )
    .await?;
    let sha = sha.trim().to_owned();
    if !object_id(&sha) {
        return Err("INTEGRATION_MERGE");
    }
    check_diff(root, target, &sha).await?;
    check_contract(root, &sha, scope).await?;
    let diff = candidate_diff(root, target, &sha).await?;
    git_ok(
        root,
        &["update-ref", CANDIDATE, &sha],
        "INTEGRATION_STORAGE",
    )
    .await?;
    Ok(Outcome::Ready { sha, diff })
}

pub(crate) async fn candidate_diff(root: &Path, target: &str, sha: &str) -> Result<String> {
    let diff = git_ok(
        root,
        &[
            "diff",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            target,
            sha,
            "--",
        ],
        "INTEGRATION_MERGE",
    )
    .await?;
    if diff.contains('\u{fffd}') || diff.lines().any(|line| line.starts_with("Binary files ")) {
        return Err("GIT_PATH_RESTRICTED");
    }
    Ok(diff)
}

async fn room_scope(store: &LocalStore, room: Uuid, task: Uuid) -> Result<(Uuid, Scope)> {
    let workspace = host_workspace(store, room).await?;
    let scope = workspace_scope(&workspace, task)?;
    Ok((workspace.actor_id, scope))
}

pub(crate) async fn host_workspace(
    store: &LocalStore,
    room: Uuid,
) -> Result<las_domain::workspace::Workspace> {
    let repository = store.get().await.map_err(|_| "STORAGE")?;
    let principal = repository
        .local_principal(room)
        .await
        .map_err(|_| "FORBIDDEN")?;
    let workspace = repository
        .local_workspace(principal)
        .await
        .map_err(|_| "STORAGE")?;
    if workspace.role != Role::Host {
        return Err("FORBIDDEN");
    }
    Ok(workspace)
}

fn workspace_scope(workspace: &las_domain::workspace::Workspace, task: Uuid) -> Result<Scope> {
    let entry = workspace
        .entries
        .iter()
        .find(|entry| entry.id == task && !entry.deleted && matches!(entry.item, Item::Task { .. }))
        .ok_or("NOT_FOUND")?;
    let contract = workspace
        .planning
        .plans
        .iter()
        .find(|plan| plan.tasks.iter().any(|link| link.id == task))
        .map(|plan| (plan.id, plan.version, plan.contract.clone()));
    Ok(Scope {
        task_version: entry.version,
        contract,
    })
}

fn runs_path(store: &LocalStore, room: Uuid, task: Uuid) -> Result<PathBuf> {
    Ok(store
        .path
        .parent()
        .ok_or("INTEGRATION_STORAGE")?
        .join("integration")
        .join(room.to_string())
        .join(task.to_string()))
}

async fn read_record(path: &Path) -> Result<Record> {
    let bytes = fs::read(path.join("record.json"))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    serde_json::from_slice(&bytes).map_err(|_| "INTEGRATION_STORAGE")
}

async fn is_current(record: &Record, scope: &Scope) -> bool {
    let run = &record.attempt;
    record.scope == *scope
        && branch_sha(&run.directory, &run.source_branch)
            .await
            .as_deref()
            == Ok(run.source_sha.as_str())
        && branch_sha(&run.directory, &run.target_branch)
            .await
            .as_deref()
            == Ok(run.target_sha.as_str())
}

#[tauri::command]
pub async fn integration_prepare(
    input: Prepare,
    store: State<'_, LocalStore>,
    integration: State<'_, Integration>,
) -> Result<Attempt> {
    if !input.confirmed {
        return Err("INTEGRATION_CONFIRM");
    }
    let _guard = integration.0.lock().await;
    let (_, scope) = room_scope(&store, input.room, input.task).await?;
    let repo = store.get().await.map_err(|_| "STORAGE")?;
    let report = repo.lasp_local_submissions(input.room, input.task).await?;
    let metadata = report
        .submissions
        .into_iter()
        .find(|row| row.id == input.submission && row.completed)
        .and_then(|row| row.change_set)
        .ok_or("INTEGRATION_SUBMISSION")?;
    if metadata.repository_id != Uuid::new_v5(&input.room, b"local-ai-studio-room-repository") {
        return Err("INTEGRATION_SCOPE");
    }
    let checkout = git::inspect(input.directory.clone()).await?;
    let id = Uuid::new_v4();
    let base_dir = runs_path(&store, input.room, input.task)?;
    fs::create_dir_all(&base_dir)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let scratch = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(&base_dir)
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let git_dir = scratch.path().join("repo.git");
    fs::create_dir(&git_dir)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let (target_sha, files, outcome) = prepare_git(
        &git_dir,
        &checkout.directory,
        &metadata,
        &input.target,
        &scope,
    )
    .await?;
    if scope != room_scope(&store, input.room, input.task).await?.1 {
        return Err("INTEGRATION_STALE");
    }
    let record = Record {
        scope,
        attempt: Attempt {
            id,
            submission: input.submission,
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            directory: checkout.directory,
            source_branch: metadata.branch,
            target_branch: input.target,
            base_sha: metadata.base_commit,
            source_sha: metadata.head_commit.to_ascii_lowercase(),
            target_sha,
            files,
            outcome,
            resolution_of: None,
            resolved_by: None,
            current: true,
            reviewed_sha: None,
            reviewed_by: None,
        },
    };
    let json = serde_json::to_vec(&record).map_err(|_| "INTEGRATION_STORAGE")?;
    fs::write(scratch.path().join("record.json"), json)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    fs::rename(scratch.path(), base_dir.join(id.to_string()))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    Ok(record.attempt)
}

#[tauri::command]
pub async fn integration_runs(
    room: Uuid,
    task: Uuid,
    store: State<'_, LocalStore>,
) -> Result<Vec<Attempt>> {
    let (_, scope) = room_scope(&store, room, task).await?;
    let mut attempts = Vec::new();
    for path in recent_record_dirs(&runs_path(&store, room, task)?).await? {
        let mut record = read_record(&path).await?;
        record.attempt.current = is_current(&record, &scope).await;
        attempts.push(record.attempt);
    }
    Ok(attempts)
}

async fn recent_record_dirs(path: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = match fs::read_dir(path).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("INTEGRATION_STORAGE"),
    };
    let mut paths = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?
    {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|value| Uuid::parse_str(value).is_ok())
        {
            let modified = entry
                .metadata()
                .await
                .and_then(|meta| meta.created())
                .unwrap_or(UNIX_EPOCH);
            paths.push((modified, entry.path()));
        }
    }
    paths.sort_unstable_by(|a, b| b.cmp(a));
    Ok(paths.into_iter().take(8).map(|(_, path)| path).collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approve {
    room: Uuid,
    task: Uuid,
    run: Uuid,
    sha: String,
    confirmed: bool,
}

#[tauri::command]
pub async fn integration_approve(
    input: Approve,
    store: State<'_, LocalStore>,
    integration: State<'_, Integration>,
) -> Result<Attempt> {
    if !input.confirmed {
        return Err("INTEGRATION_CONFIRM");
    }
    let _guard = integration.0.lock().await;
    let (member, scope) = room_scope(&store, input.room, input.task).await?;
    let path = runs_path(&store, input.room, input.task)?.join(input.run.to_string());
    let mut record = read_record(&path).await?;
    let current = &record.attempt;
    let Outcome::Ready { sha, .. } = &current.outcome else {
        return Err("INTEGRATION_MERGE");
    };
    if !is_current(&record, &scope).await
        || input.sha != *sha
        || git::value(
            &path.join("repo.git"),
            &["rev-parse", "--verify", CANDIDATE],
        )
        .await?
            != *sha
        || room_scope(&store, input.room, input.task).await?.1 != scope
    {
        return Err("INTEGRATION_STALE");
    }
    record.attempt.reviewed_sha = Some(input.sha);
    record.attempt.reviewed_by = Some(member);
    let json = serde_json::to_vec(&record).map_err(|_| "INTEGRATION_STORAGE")?;
    let temporary = path.join("record.new");
    fs::write(&temporary, json)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    fs::rename(temporary, path.join("record.json"))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    Ok(record.attempt)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) struct Fixture {
        pub(super) temp: tempfile::TempDir,
        pub(super) source: PathBuf,
        pub(super) base: String,
    }

    impl Fixture {
        pub(super) async fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("рабочая копия с пробелами");
            fs::create_dir(&source).await.unwrap();
            git_ok(
                &source,
                &["init", "-q", "--template=", "-b", "main"],
                "init",
            )
            .await
            .unwrap();
            fs::write(source.join("note.txt"), "base\n").await.unwrap();
            fs::write(source.join("other.txt"), "base\n").await.unwrap();
            commit(&source, "base").await;
            let base = branch_sha(&source, "main").await.unwrap();
            git_ok(&source, &["checkout", "-q", "-b", "task/note"], "checkout")
                .await
                .unwrap();
            fs::write(source.join("note.txt"), "worker\n")
                .await
                .unwrap();
            commit(&source, "task change").await;
            git_ok(&source, &["checkout", "-q", "main"], "checkout")
                .await
                .unwrap();
            Self { temp, source, base }
        }

        pub(super) async fn metadata(&self) -> ChangeSet {
            ChangeSet {
                repository_id: Uuid::new_v4(),
                base_commit: self.base.clone(),
                head_commit: branch_sha(&self.source, "task/note").await.unwrap(),
                branch: "task/note".into(),
                changed_files: vec!["note.txt".into()],
                artifact_ids: vec![],
            }
        }

        pub(super) async fn stage(&self) -> PathBuf {
            let path = self.temp.path().join(Uuid::new_v4().to_string());
            fs::create_dir(&path).await.unwrap();
            path
        }
    }

    pub(super) fn no_contract() -> Scope {
        Scope {
            task_version: Counter::ONE,
            contract: None,
        }
    }

    pub(super) async fn commit(path: &Path, message: &str) {
        git_ok(path, &["add", "--all"], "add").await.unwrap();
        git_ok(
            path,
            &[
                "-c",
                "user.name=Studio Test",
                "-c",
                "user.email=studio@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                message,
            ],
            "commit",
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn merge_candidate_keeps_dirty_worktree_unchanged_and_review_expires() {
        let fixture = Fixture::new().await;
        fs::write(fixture.source.join("other.txt"), "target\n")
            .await
            .unwrap();
        commit(&fixture.source, "independent target change").await;
        let target = branch_sha(&fixture.source, "main").await.unwrap();
        fs::write(fixture.source.join("note.txt"), "dirty user work\n")
            .await
            .unwrap();
        let before = git::value(&fixture.source, &["status", "--porcelain=v1"])
            .await
            .unwrap();
        let metadata = fixture.metadata().await;
        let stage = fixture.stage().await;
        let scope = no_contract();
        let canonical_source = git::inspect(fixture.source.clone())
            .await
            .unwrap()
            .directory;
        let (_, files, outcome) = prepare_git(&stage, &canonical_source, &metadata, "main", &scope)
            .await
            .unwrap();
        let Outcome::Ready { sha, diff } = &outcome else {
            panic!("clean merge expected")
        };
        assert!(diff.contains("+worker"));
        assert_eq!(
            git::value(&stage, &["show", &format!("{sha}:other.txt")])
                .await
                .unwrap(),
            "target"
        );
        assert_eq!(files, ["note.txt"]);
        let parents = git::value(&stage, &["show", "-s", "--format=%P", sha])
            .await
            .unwrap();
        assert_eq!(parents, format!("{target} {}", metadata.head_commit));
        let candidate = sha.clone();
        let record = Record {
            scope: scope.clone(),
            attempt: Attempt {
                id: Uuid::new_v4(),
                submission: Uuid::new_v4(),
                created: 0,
                directory: fixture.source.clone(),
                source_branch: metadata.branch,
                target_branch: "main".into(),
                base_sha: fixture.base,
                source_sha: metadata.head_commit,
                target_sha: target.clone(),
                files,
                outcome,
                resolution_of: None,
                resolved_by: None,
                current: true,
                reviewed_sha: Some(candidate),
                reviewed_by: Some(Uuid::new_v4()),
            },
        };
        assert!(is_current(&record, &scope).await);
        fs::write(
            stage.join("record.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .await
        .unwrap();
        let restored = read_record(&stage).await.unwrap();
        assert_eq!(restored.attempt.reviewed_sha, record.attempt.reviewed_sha);
        assert_eq!(branch_sha(&fixture.source, "main").await.unwrap(), target);
        assert_eq!(
            git::value(&fixture.source, &["status", "--porcelain=v1"])
                .await
                .unwrap(),
            before
        );
        assert_eq!(
            fs::read_to_string(fixture.source.join("note.txt"))
                .await
                .unwrap(),
            "dirty user work\n"
        );
        let next = Scope {
            task_version: Counter::ONE.next().unwrap(),
            contract: None,
        };
        assert!(!is_current(&restored, &next).await);
        commit(&fixture.source, "advance target").await;
        assert!(!is_current(&restored, &scope).await);
    }

    #[tokio::test]
    async fn conflicts_keep_their_objects_without_using_project_merge_drivers() {
        let fixture = Fixture::new().await;
        fs::write(fixture.source.join("note.txt"), "host conflicting edit\n")
            .await
            .unwrap();
        fs::write(
            fixture.source.join(".gitattributes"),
            "note.txt merge=custom\n",
        )
        .await
        .unwrap();
        commit(&fixture.source, "target conflict").await;
        git_ok(
            &fixture.source,
            &[
                "config",
                "merge.custom.driver",
                "unavailable-command-must-not-run",
            ],
            "config",
        )
        .await
        .unwrap();
        let metadata = fixture.metadata().await;
        let stage = fixture.stage().await;
        let (target, _, outcome) =
            prepare_git(&stage, &fixture.source, &metadata, "main", &no_contract())
                .await
                .unwrap();
        let Outcome::Conflict { paths } = outcome else {
            panic!("expected a conflict")
        };
        assert_eq!(paths, ["note.txt"]);
        let conflict = git::value(&stage, &["show", "refs/studio/conflict:note.txt"])
            .await
            .unwrap();
        assert!(conflict.contains("<<<<<<<") && conflict.contains("worker"));
        assert_eq!(branch_sha(&fixture.source, "main").await.unwrap(), target);
    }

    #[tokio::test]
    async fn refuses_false_sha_file_lists_and_symlink_changes() {
        let fixture = Fixture::new().await;
        let mut metadata = fixture.metadata().await;
        metadata.changed_files = vec!["other.txt".into()];
        let stage = fixture.stage().await;
        assert!(matches!(
            prepare_git(&stage, &fixture.source, &metadata, "main", &no_contract()).await,
            Err("INTEGRATION_SCOPE")
        ));
        metadata.changed_files = vec!["note.txt".into()];
        metadata.head_commit = fixture.base.clone();
        assert!(matches!(
            prepare_git(
                &fixture.stage().await,
                &fixture.source,
                &metadata,
                "main",
                &no_contract()
            )
            .await,
            Err("INTEGRATION_OBJECTS")
        ));

        git_ok(
            &fixture.source,
            &["checkout", "-q", "task/note"],
            "checkout",
        )
        .await
        .unwrap();
        let blob = git::value(&fixture.source, &["rev-parse", "HEAD:note.txt"])
            .await
            .unwrap();
        git_ok(
            &fixture.source,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{blob},link.txt"),
            ],
            "index",
        )
        .await
        .unwrap();
        git_ok(
            &fixture.source,
            &[
                "-c",
                "user.name=Studio Test",
                "-c",
                "user.email=studio@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "add symbolic link",
            ],
            "commit",
        )
        .await
        .unwrap();
        let mut metadata = fixture.metadata().await;
        metadata.changed_files.push("link.txt".into());
        assert!(matches!(
            prepare_git(
                &fixture.stage().await,
                &fixture.source,
                &metadata,
                "main",
                &no_contract()
            )
            .await,
            Err("GIT_PATH_RESTRICTED")
        ));
    }

    #[tokio::test]
    async fn linked_contract_must_match_both_source_and_candidate() {
        let fixture = Fixture::new().await;
        let contract: Contract = serde_json::from_value(serde_json::json!({"name":"Notes","endpoints":[{"method":"GET","path":"/notes","description":"List notes","auth":"none","request":null,"response":{"notes":"array"},"errors":[500]}]})).unwrap();
        let scope = Scope {
            task_version: Counter::ONE,
            contract: Some((Uuid::new_v4(), Counter::ONE, contract.clone())),
        };
        assert!(matches!(
            prepare_git(
                &fixture.stage().await,
                &fixture.source,
                &fixture.metadata().await,
                "main",
                &scope
            )
            .await,
            Err("INTEGRATION_CONTRACT")
        ));
        git_ok(
            &fixture.source,
            &["checkout", "-q", "task/note"],
            "checkout",
        )
        .await
        .unwrap();
        fs::write(
            fixture.source.join("contract.json"),
            serde_json::to_vec(&contract).unwrap(),
        )
        .await
        .unwrap();
        commit(&fixture.source, "add contract").await;
        let mut metadata = fixture.metadata().await;
        metadata.changed_files.push("contract.json".into());
        assert!(matches!(
            prepare_git(
                &fixture.stage().await,
                &fixture.source,
                &metadata,
                "main",
                &scope
            )
            .await,
            Ok((_, _, Outcome::Ready { .. }))
        ));
    }
}
