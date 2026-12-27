use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use las_domain::workspace::{Item, Workspace};
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::fs;
use uuid::Uuid;

use super::{
    check_contract, check_diff, finish_candidate, git_ok, host_workspace, is_current, read_record,
    recent_record_dirs, runs_path, workspace_scope, Integration, Outcome, Result, Scope, CANDIDATE,
};
use crate::{development::git, rooms::LocalStore};

pub mod conflicts;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    task: Uuid,
    run: Uuid,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Candidate {
    selection: Selection,
    title: String,
    sha: String,
    directory: PathBuf,
    target_branch: String,
    target_sha: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Input {
    candidate: Candidate,
    scope: Scope,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum BatchOutcome {
    Ready {
        sha: String,
        diff: String,
        files: Vec<String>,
    },
    Conflict {
        task: Uuid,
        paths: Vec<String>,
        completed: usize,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Batch {
    id: Uuid,
    created: u64,
    candidates: Vec<Candidate>,
    outcome: BatchOutcome,
    current: bool,
    reviewed_sha: Option<String>,
    reviewed_by: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolution_of: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_by: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct BatchRecord {
    batch: Batch,
    inputs: Vec<Input>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareBatch {
    room: Uuid,
    selections: Vec<Selection>,
    confirmed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveBatch {
    room: Uuid,
    run: Uuid,
    sha: String,
    confirmed: bool,
}

fn batch_path(store: &LocalStore, room: Uuid) -> Result<PathBuf> {
    Ok(store
        .path
        .parent()
        .ok_or("INTEGRATION_STORAGE")?
        .join("integration-batches")
        .join(room.to_string()))
}

fn validate_selections(selections: &[Selection]) -> Result<()> {
    if !(2..=8).contains(&selections.len())
        || selections
            .iter()
            .map(|entry| entry.task)
            .collect::<HashSet<_>>()
            .len()
            != selections.len()
    {
        return Err("INTEGRATION_BATCH_SELECTION");
    }
    Ok(())
}

fn compatible(inputs: &[Input]) -> Result<()> {
    validate_selections(
        &inputs
            .iter()
            .map(|entry| entry.candidate.selection.clone())
            .collect::<Vec<_>>(),
    )?;
    let first = &inputs[0].candidate;
    if inputs.iter().any(|input| {
        let entry = &input.candidate;
        entry.directory != first.directory
            || entry.target_branch != first.target_branch
            || entry.target_sha != first.target_sha
            || entry.sha.len() != first.sha.len()
            || !las_protocol::lasp::object_id(&entry.sha)
    }) {
        return Err("INTEGRATION_BATCH_TARGET");
    }
    // A single contract.json cannot represent incompatible versions of different plans.
    let mut contract = None;
    for input in inputs {
        if let Some((_, _, value)) = &input.scope.contract {
            if contract.is_some_and(|previous| previous != value) {
                return Err("INTEGRATION_CONTRACT");
            }
            contract = Some(value);
        }
    }
    Ok(())
}

async fn load_input(
    store: &LocalStore,
    room: Uuid,
    workspace: &Workspace,
    selection: &Selection,
) -> Result<Input> {
    let scope = workspace_scope(workspace, selection.task)?;
    let path = runs_path(store, room, selection.task)?.join(selection.run.to_string());
    let record = read_record(&path).await?;
    let run = &record.attempt;
    let Outcome::Ready { sha, .. } = &run.outcome else {
        return Err("INTEGRATION_BATCH_REVIEW");
    };
    if run.id != selection.run
        || run.reviewed_sha.as_deref() != Some(sha)
        || run.reviewed_by.is_none()
    {
        return Err("INTEGRATION_BATCH_REVIEW");
    }
    if !is_current(&record, &scope).await
        || git::value(
            &path.join("repo.git"),
            &["rev-parse", "--verify", CANDIDATE],
        )
        .await?
            != *sha
    {
        return Err("INTEGRATION_STALE");
    }
    let title = workspace
        .entries
        .iter()
        .find_map(|entry| match &entry.item {
            Item::Task { details, .. } if entry.id == selection.task && !entry.deleted => {
                Some(details.title.clone())
            }
            _ => None,
        })
        .ok_or("NOT_FOUND")?;
    Ok(Input {
        scope,
        candidate: Candidate {
            selection: selection.clone(),
            title,
            sha: sha.clone(),
            directory: run.directory.clone(),
            target_branch: run.target_branch.clone(),
            target_sha: run.target_sha.clone(),
        },
    })
}

async fn current_inputs(
    store: &LocalStore,
    room: Uuid,
    workspace: &Workspace,
    inputs: &[Input],
) -> bool {
    for input in inputs {
        match load_input(store, room, workspace, &input.candidate.selection).await {
            Ok(next) if next == *input => (),
            _ => return false,
        }
    }
    true
}

#[tauri::command]
pub async fn integration_batch_options(
    room: Uuid,
    store: State<'_, LocalStore>,
) -> Result<Vec<Candidate>> {
    let workspace = host_workspace(&store, room).await?;
    let mut candidates = Vec::new();
    for task in workspace
        .entries
        .iter()
        .filter(|entry| !entry.deleted && matches!(entry.item, Item::Task { .. }))
    {
        for path in recent_record_dirs(&runs_path(&store, room, task.id)?).await? {
            let record = read_record(&path).await?;
            if record.attempt.reviewed_sha.is_none() {
                continue;
            }
            let selection = Selection {
                task: task.id,
                run: record.attempt.id,
            };
            if let Ok(input) = load_input(&store, room, &workspace, &selection).await {
                candidates.push(input.candidate);
                break;
            }
        }
    }
    candidates.sort_by(|a, b| {
        a.title
            .cmp(&b.title)
            .then_with(|| a.selection.task.cmp(&b.selection.task))
    });
    Ok(candidates)
}

async fn combine(root: &Path, sources: &[PathBuf], inputs: &[Input]) -> Result<BatchOutcome> {
    compatible(inputs)?;
    if sources.len() != inputs.len() {
        return Err("INTEGRATION_BATCH_SELECTION");
    }
    let first = &inputs[0].candidate;
    let format = if first.sha.len() == 64 {
        "--object-format=sha256"
    } else {
        "--object-format=sha1"
    };
    git_ok(
        root,
        &["init", "--bare", "--template=", format, "."],
        "INTEGRATION_STORAGE",
    )
    .await?;
    for (index, (input, source)) in inputs.iter().zip(sources).enumerate() {
        let url = url::Url::from_directory_path(source).map_err(|_| "INTEGRATION_OBJECTS")?;
        let imported = format!("refs/studio/batch/input-{index}");
        let refspec = format!("{CANDIDATE}:{imported}");
        git_ok(
            root,
            &[
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
                "--",
                url.as_str(),
                &refspec,
                "refs/studio/target:refs/studio/target",
            ],
            "INTEGRATION_OBJECTS",
        )
        .await?;
        if git::value(root, &["rev-parse", "--verify", &imported]).await? != input.candidate.sha
            || git::value(root, &["rev-parse", "--verify", "refs/studio/target"]).await?
                != first.target_sha
        {
            return Err("INTEGRATION_STALE");
        }
    }
    continue_batch(root, inputs, 0, first.target_sha.clone()).await
}

async fn continue_batch(
    root: &Path,
    inputs: &[Input],
    start: usize,
    mut head: String,
) -> Result<BatchOutcome> {
    compatible(inputs)?;
    if start > inputs.len() || !las_protocol::lasp::object_id(&head) {
        return Err("INTEGRATION_MERGE");
    }
    for (index, input) in inputs.iter().enumerate().skip(start) {
        let (merge, code) = git::run(
            root,
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "-z",
                &head,
                &input.candidate.sha,
            ],
        )
        .await?;
        let mut fields = merge.split_terminator('\0');
        let tree = fields
            .next()
            .filter(|sha| las_protocol::lasp::object_id(sha))
            .ok_or("INTEGRATION_MERGE")?;
        match code {
            0 => {
                let Outcome::Ready { sha, .. } =
                    finish_candidate(root, tree, &head, &input.candidate.sha, &input.scope).await?
                else {
                    return Err("INTEGRATION_MERGE");
                };
                head = sha;
            }
            1 => {
                git_ok(
                    root,
                    &["update-ref", "refs/studio/conflict", tree],
                    "INTEGRATION_STORAGE",
                )
                .await?;
                git_ok(
                    root,
                    &["update-ref", "refs/studio/batch/before-conflict", &head],
                    "INTEGRATION_STORAGE",
                )
                .await?;
                let paths = fields
                    .take_while(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect();
                return Ok(BatchOutcome::Conflict {
                    task: input.candidate.selection.task,
                    paths,
                    completed: index,
                });
            }
            _ => return Err("INTEGRATION_MERGE"),
        }
        for input in inputs {
            check_contract(root, &head, &input.scope).await?;
        }
    }
    let first = &inputs[0].candidate;
    let files = check_diff(root, &first.target_sha, &head).await?;
    if files.is_empty() {
        return Err("INTEGRATION_BATCH_EMPTY");
    }
    let diff = git_ok(
        root,
        &[
            "diff",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            &first.target_sha,
            &head,
            "--",
        ],
        "INTEGRATION_MERGE",
    )
    .await?;
    if diff.contains('\u{fffd}') || diff.lines().any(|line| line.starts_with("Binary files ")) {
        return Err("GIT_PATH_RESTRICTED");
    }
    Ok(BatchOutcome::Ready {
        sha: head,
        diff,
        files,
    })
}

#[tauri::command]
pub async fn integration_batch_prepare(
    input: PrepareBatch,
    store: State<'_, LocalStore>,
    integration: State<'_, Integration>,
) -> Result<Batch> {
    if !input.confirmed {
        return Err("INTEGRATION_CONFIRM");
    }
    validate_selections(&input.selections)?;
    let _guard = integration.0.lock().await;
    let workspace = host_workspace(&store, input.room).await?;
    let mut inputs = Vec::new();
    let mut sources = Vec::new();
    for selection in &input.selections {
        inputs.push(load_input(&store, input.room, &workspace, selection).await?);
        sources.push(
            runs_path(&store, input.room, selection.task)?
                .join(selection.run.to_string())
                .join("repo.git"),
        );
    }
    compatible(&inputs)?;
    let path = batch_path(&store, input.room)?;
    fs::create_dir_all(&path)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let scratch = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(&path)
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let git_path = scratch.path().join("repo.git");
    fs::create_dir(&git_path)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let outcome = combine(&git_path, &sources, &inputs).await?;
    if !current_inputs(
        &store,
        input.room,
        &host_workspace(&store, input.room).await?,
        &inputs,
    )
    .await
    {
        return Err("INTEGRATION_STALE");
    }
    let record = BatchRecord {
        batch: Batch {
            id: Uuid::new_v4(),
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            candidates: inputs.iter().map(|input| input.candidate.clone()).collect(),
            outcome,
            current: true,
            reviewed_sha: None,
            reviewed_by: None,
            resolution_of: None,
            resolved_by: None,
        },
        inputs,
    };
    fs::write(
        scratch.path().join("record.json"),
        serde_json::to_vec(&record).map_err(|_| "INTEGRATION_STORAGE")?,
    )
    .await
    .map_err(|_| "INTEGRATION_STORAGE")?;
    fs::rename(scratch.path(), path.join(record.batch.id.to_string()))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    Ok(record.batch)
}

async fn read_batch(path: &Path) -> Result<BatchRecord> {
    let bytes = fs::read(path.join("record.json"))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    serde_json::from_slice(&bytes).map_err(|_| "INTEGRATION_STORAGE")
}

pub(crate) async fn execution_candidate(
    store: &LocalStore,
    room: Uuid,
    run: Uuid,
    sha: &str,
) -> Result<super::VerifiedCandidate> {
    let workspace = host_workspace(store, room).await?;
    let path = batch_path(store, room)?.join(run.to_string());
    let record = read_batch(&path).await?;
    let BatchOutcome::Ready { sha: actual, .. } = &record.batch.outcome else {
        return Err("EXECUTION_CANDIDATE");
    };
    let repo = path.join("repo.git");
    if record.batch.id != run
        || actual != sha
        || !current_inputs(store, room, &workspace, &record.inputs).await
        || git::value(&repo, &["rev-parse", "--verify", CANDIDATE]).await? != sha
    {
        return Err("INTEGRATION_STALE");
    }
    let first = &record
        .inputs
        .first()
        .ok_or("INTEGRATION_BATCH_SELECTION")?
        .candidate;
    Ok(super::VerifiedCandidate {
        repo,
        binding: serde_json::json!({"run":run,"sha":sha,"inputs":record.inputs}),
        target_sha: first.target_sha.clone(),
        target_branch: first.target_branch.clone(),
        approved_by: record
            .batch
            .reviewed_by
            .filter(|_| record.batch.reviewed_sha.as_deref() == Some(sha)),
        contract: record
            .inputs
            .into_iter()
            .find_map(|input| input.scope.contract.map(|(_, _, contract)| contract)),
    })
}

#[tauri::command]
pub async fn integration_batch_runs(
    room: Uuid,
    store: State<'_, LocalStore>,
) -> Result<Vec<Batch>> {
    let workspace = host_workspace(&store, room).await?;
    let mut batches = Vec::new();
    for path in recent_record_dirs(&batch_path(&store, room)?).await? {
        let mut record = read_batch(&path).await?;
        record.batch.current = current_inputs(&store, room, &workspace, &record.inputs).await;
        batches.push(record.batch);
    }
    Ok(batches)
}

#[tauri::command]
pub async fn integration_batch_approve(
    input: ApproveBatch,
    store: State<'_, LocalStore>,
    integration: State<'_, Integration>,
) -> Result<Batch> {
    if !input.confirmed {
        return Err("INTEGRATION_CONFIRM");
    }
    let _guard = integration.0.lock().await;
    let workspace = host_workspace(&store, input.room).await?;
    let path = batch_path(&store, input.room)?.join(input.run.to_string());
    let mut record = read_batch(&path).await?;
    let BatchOutcome::Ready { sha, .. } = &record.batch.outcome else {
        return Err("INTEGRATION_MERGE");
    };
    if *sha != input.sha
        || !current_inputs(&store, input.room, &workspace, &record.inputs).await
        || git::value(
            &path.join("repo.git"),
            &["rev-parse", "--verify", CANDIDATE],
        )
        .await?
            != *sha
        || !current_inputs(
            &store,
            input.room,
            &host_workspace(&store, input.room).await?,
            &record.inputs,
        )
        .await
    {
        return Err("INTEGRATION_STALE");
    }
    record.batch.reviewed_sha = Some(input.sha);
    record.batch.reviewed_by = Some(workspace.actor_id);
    record.batch.current = true;
    let temporary = path.join("record.new");
    fs::write(
        &temporary,
        serde_json::to_vec(&record).map_err(|_| "INTEGRATION_STORAGE")?,
    )
    .await
    .map_err(|_| "INTEGRATION_STORAGE")?;
    fs::rename(temporary, path.join("record.json"))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    Ok(record.batch)
}

#[cfg(test)]
mod tests {
    use super::super::{
        prepare_git,
        tests::{commit, Fixture},
        Attempt, Record,
    };
    use super::*;
    use las_application::rooms::RoomRepository;
    use las_domain::{workspace::WorkspaceCommand, CreateRoom, RoomCommand};

    pub(super) async fn fixture(
        conflicting: bool,
    ) -> (Fixture, LocalStore, Uuid, Vec<Input>, Vec<PathBuf>) {
        let fixture = Fixture::new().await;
        git_ok(
            &fixture.source,
            &["checkout", "-q", "-b", "task/other", &fixture.base],
            "checkout",
        )
        .await
        .unwrap();
        let file = if conflicting { "note.txt" } else { "other.txt" };
        fs::write(fixture.source.join(file), "second task\n")
            .await
            .unwrap();
        commit(&fixture.source, "second independent task").await;
        git_ok(&fixture.source, &["checkout", "-q", "main"], "checkout")
            .await
            .unwrap();
        let store = LocalStore::new(fixture.temp.path().join("data.sqlite"));
        let repo = store.get().await.map_err(|_| "store").unwrap();
        let room = repo
            .create_local_room(
                Uuid::new_v4(),
                CreateRoom {
                    name: "Batch".into(),
                    owner_name: "Host".into(),
                },
            )
            .await
            .unwrap();
        let principal = repo.local_principal(room.id).await.unwrap();
        let mut inputs = Vec::new();
        let mut sources = Vec::new();
        for (branch, filename) in [("task/note", "note.txt"), ("task/other", file)] {
            let details = serde_json::from_value(serde_json::json!({"title":branch,"description":"test","criteria":"review","priority":"normal","tags":[],"assignee":null,"dependencies":[],"idea":null})).unwrap();
            let task = repo
                .execute(
                    principal,
                    Uuid::new_v4(),
                    RoomCommand::Workspace {
                        change: WorkspaceCommand::CreateTask { details },
                    },
                )
                .await
                .unwrap()
                .resource_id;
            let workspace = host_workspace(&store, room.id).await.unwrap();
            let scope = workspace_scope(&workspace, task).unwrap();
            let mut metadata = fixture.metadata().await;
            metadata.branch = branch.into();
            metadata.head_commit = super::super::branch_sha(&fixture.source, branch)
                .await
                .unwrap();
            metadata.changed_files = vec![filename.into()];
            let run = Uuid::new_v4();
            let path = runs_path(&store, room.id, task)
                .unwrap()
                .join(run.to_string());
            let git = path.join("repo.git");
            fs::create_dir_all(&git).await.unwrap();
            let (target_sha, files, outcome) =
                prepare_git(&git, &fixture.source, &metadata, "main", &scope)
                    .await
                    .unwrap();
            let Outcome::Ready { sha, .. } = &outcome else {
                panic!("individual task must be clean")
            };
            let record = Record {
                scope,
                attempt: Attempt {
                    id: run,
                    submission: Uuid::new_v4(),
                    created: 0,
                    directory: fixture.source.clone(),
                    source_branch: branch.into(),
                    target_branch: "main".into(),
                    base_sha: fixture.base.clone(),
                    source_sha: metadata.head_commit,
                    target_sha,
                    files,
                    reviewed_sha: Some(sha.clone()),
                    reviewed_by: Some(principal.member_id),
                    outcome,
                    resolution_of: None,
                    resolved_by: None,
                    current: true,
                },
            };
            fs::write(
                path.join("record.json"),
                serde_json::to_vec(&record).unwrap(),
            )
            .await
            .unwrap();
            inputs.push(
                load_input(&store, room.id, &workspace, &Selection { task, run })
                    .await
                    .unwrap(),
            );
            sources.push(git);
        }
        (fixture, store, room.id, inputs, sources)
    }

    #[tokio::test]
    async fn combines_two_reviewed_tasks_and_keeps_dirty_source_and_history() {
        let (fixture, store, room, inputs, sources) = fixture(false).await;
        fs::write(fixture.source.join("note.txt"), "host uncommitted data\n")
            .await
            .unwrap();
        let stage = fixture.stage().await;
        let outcome = combine(&stage, &sources, &inputs).await.unwrap();
        let BatchOutcome::Ready { sha, diff, files } = &outcome else {
            panic!("combined candidate")
        };
        assert_eq!(files, &["note.txt", "other.txt"]);
        assert!(diff.contains("+worker") && diff.contains("+second task"));
        assert_eq!(
            git::value(&stage, &["show", &format!("{sha}:note.txt")])
                .await
                .unwrap(),
            "worker"
        );
        assert_eq!(
            git::value(&stage, &["show", &format!("{sha}:other.txt")])
                .await
                .unwrap(),
            "second task"
        );
        for input in &inputs {
            assert!(super::super::ancestor(&stage, &input.candidate.sha, sha)
                .await
                .unwrap());
        }
        assert_eq!(
            super::super::branch_sha(&fixture.source, "main")
                .await
                .unwrap(),
            fixture.base
        );
        assert_eq!(
            fs::read_to_string(fixture.source.join("note.txt"))
                .await
                .unwrap(),
            "host uncommitted data\n"
        );
        let workspace = host_workspace(&store, room).await.unwrap();
        assert!(current_inputs(&store, room, &workspace, &inputs).await);
        let record = BatchRecord {
            batch: Batch {
                id: Uuid::new_v4(),
                created: 0,
                candidates: inputs.iter().map(|input| input.candidate.clone()).collect(),
                outcome,
                current: true,
                reviewed_sha: None,
                reviewed_by: None,
                resolution_of: None,
                resolved_by: None,
            },
            inputs,
        };
        fs::write(
            stage.join("record.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .await
        .unwrap();
        let restored = read_batch(&stage).await.unwrap();
        assert!(
            restored.batch.reviewed_sha.is_none(),
            "individual reviews never approve the combined SHA"
        );
        assert_eq!(restored.inputs.len(), 2);
        let task = restored.inputs[1].candidate.selection.task;
        let entry = workspace
            .entries
            .iter()
            .find(|entry| entry.id == task)
            .unwrap();
        let Item::Task { details, .. } = &entry.item else {
            panic!("task")
        };
        let mut details = details.clone();
        details.criteria = "updated acceptance".into();
        let repo = store.get().await.map_err(|_| "store").unwrap();
        repo.execute(
            repo.local_principal(room).await.unwrap(),
            Uuid::new_v4(),
            RoomCommand::Workspace {
                change: WorkspaceCommand::UpdateTask {
                    id: task,
                    expected_version: entry.version,
                    details,
                },
            },
        )
        .await
        .unwrap();
        assert!(
            !current_inputs(
                &store,
                room,
                &host_workspace(&store, room).await.unwrap(),
                &restored.inputs
            )
            .await
        );
    }

    #[tokio::test]
    async fn conflicting_candidates_stop_without_changing_the_input_commits() {
        let (fixture, _store, _room, inputs, sources) = fixture(true).await;
        let stage = fixture.stage().await;
        let BatchOutcome::Conflict {
            task,
            paths,
            completed,
        } = combine(&stage, &sources, &inputs).await.unwrap()
        else {
            panic!("conflict expected")
        };
        assert_eq!(task, inputs[1].candidate.selection.task);
        assert_eq!(completed, 1);
        assert_eq!(paths, ["note.txt"]);
        assert!(
            git::value(&stage, &["show", "refs/studio/conflict:note.txt"])
                .await
                .unwrap()
                .contains("<<<<<<<")
        );
        for (input, source) in inputs.iter().zip(sources) {
            assert_eq!(
                git::value(&source, &["rev-parse", CANDIDATE])
                    .await
                    .unwrap(),
                input.candidate.sha
            );
        }
        assert_eq!(
            super::super::branch_sha(&fixture.source, "main")
                .await
                .unwrap(),
            fixture.base
        );
    }

    #[tokio::test]
    async fn duplicate_tasks_mixed_targets_missing_review_and_replaced_candidates_are_rejected() {
        let (_fixture, store, room, inputs, sources) = fixture(false).await;
        let duplicate = [
            inputs[0].candidate.selection.clone(),
            inputs[0].candidate.selection.clone(),
        ];
        assert_eq!(
            validate_selections(&duplicate).unwrap_err(),
            "INTEGRATION_BATCH_SELECTION"
        );
        let mut mixed = inputs.clone();
        mixed[1].candidate.target_sha = "f".repeat(40);
        assert_eq!(compatible(&mixed).unwrap_err(), "INTEGRATION_BATCH_TARGET");
        let workspace = host_workspace(&store, room).await.unwrap();
        let selection = &inputs[0].candidate.selection;
        let path = sources[0].parent().unwrap();
        let mut original = read_record(path).await.unwrap();
        original.attempt.reviewed_sha = None;
        fs::write(
            path.join("record.json"),
            serde_json::to_vec(&original).unwrap(),
        )
        .await
        .unwrap();
        assert!(matches!(
            load_input(&store, room, &workspace, selection).await,
            Err("INTEGRATION_BATCH_REVIEW")
        ));
        original.attempt.reviewed_sha = Some(inputs[0].candidate.sha.clone());
        fs::write(
            path.join("record.json"),
            serde_json::to_vec(&original).unwrap(),
        )
        .await
        .unwrap();
        git_ok(
            &sources[0],
            &["update-ref", CANDIDATE, &inputs[0].candidate.target_sha],
            "replace fixture ref",
        )
        .await
        .unwrap();
        assert!(!current_inputs(&store, room, &workspace, &inputs).await);
    }

    #[tokio::test]
    async fn a_target_advance_invalidates_all_inputs_and_batch_review() {
        let (fixture, store, room, inputs, sources) = fixture(false).await;
        let stage = fixture.stage().await;
        assert!(matches!(
            combine(&stage, &sources, &inputs).await,
            Ok(BatchOutcome::Ready { .. })
        ));
        fs::write(fixture.source.join("note.txt"), "changed target\n")
            .await
            .unwrap();
        commit(&fixture.source, "target moved").await;
        assert!(
            !current_inputs(
                &store,
                room,
                &host_workspace(&store, room).await.unwrap(),
                &inputs
            )
            .await
        );
    }
}
