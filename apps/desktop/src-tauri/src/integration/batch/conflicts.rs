use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;
use tauri::State;
use tokio::fs;
use uuid::Uuid;

use super::super::{
    conflicts::{apply_resolutions, bundle_for, validate_resolutions, ConflictBundle, Resolution},
    finish_candidate, git_ok, host_workspace, Integration, Outcome, Result,
};
use super::{
    batch_path, compatible, continue_batch, current_inputs, read_batch, Batch, BatchOutcome,
    BatchRecord,
};
use crate::{development::git, rooms::LocalStore};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    room: Uuid,
    run: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolve {
    room: Uuid,
    run: Uuid,
    tree: String,
    resolutions: Vec<Resolution>,
    confirmed: bool,
}

async fn context(root: &Path, record: &BatchRecord) -> Result<(String, usize, ConflictBundle)> {
    compatible(&record.inputs)?;
    let BatchOutcome::Conflict {
        task,
        paths,
        completed,
    } = &record.batch.outcome
    else {
        return Err("INTEGRATION_MERGE");
    };
    let index = *completed;
    let input = record
        .inputs
        .get(index)
        .filter(|input| input.candidate.selection.task == *task)
        .ok_or("INTEGRATION_MERGE")?;
    let before = git_ok(
        root,
        &[
            "rev-parse",
            "--verify",
            "refs/studio/batch/before-conflict^{commit}",
        ],
        "INTEGRATION_OBJECTS",
    )
    .await?
    .trim()
    .to_owned();
    if !las_protocol::lasp::object_id(&before) {
        return Err("INTEGRATION_OBJECTS");
    }
    if git::value(
        root,
        &["rev-parse", "--verify", "refs/studio/target^{commit}"],
    )
    .await?
        != record.inputs[0].candidate.target_sha
    {
        return Err("INTEGRATION_STALE");
    }
    for (i, input) in record.inputs.iter().enumerate() {
        let reference = format!("refs/studio/batch/input-{i}^{{commit}}");
        if git::value(root, &["rev-parse", "--verify", &reference]).await? != input.candidate.sha {
            return Err("INTEGRATION_STALE");
        }
    }
    if !super::super::ancestor(root, &record.inputs[0].candidate.target_sha, &before).await? {
        return Err("INTEGRATION_OBJECTS");
    }
    for previous in &record.inputs[..index] {
        if !super::super::ancestor(root, &previous.candidate.sha, &before).await? {
            return Err("INTEGRATION_OBJECTS");
        }
    }
    let bundle = bundle_for(root, &before, &input.candidate.sha, paths).await?;
    // Ensure the saved conflict still describes precisely these parents and paths.
    let (merge, code) = git::run(
        root,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &before,
            &input.candidate.sha,
        ],
    )
    .await?;
    let mut fields = merge.split_terminator('\0');
    if code != 1
        || fields.next() != Some(bundle.tree.as_str())
        || fields
            .take_while(|value| !value.is_empty())
            .ne(paths.iter().map(String::as_str))
    {
        return Err("INTEGRATION_STALE");
    }
    Ok((before, index, bundle))
}

#[tauri::command]
pub async fn integration_batch_conflicts(
    input: Open,
    store: State<'_, LocalStore>,
) -> Result<ConflictBundle> {
    let workspace = host_workspace(&store, input.room).await?;
    let path = batch_path(&store, input.room)?.join(input.run.to_string());
    let record = read_batch(&path).await?;
    if !current_inputs(&store, input.room, &workspace, &record.inputs).await {
        return Err("INTEGRATION_STALE");
    }
    Ok(context(&path.join("repo.git"), &record).await?.2)
}

async fn resume(
    root: &Path,
    original: &Path,
    record: &BatchRecord,
    tree: &str,
    resolutions: &[Resolution],
) -> Result<BatchOutcome> {
    let (before, index, bundle) = context(original, record).await?;
    validate_resolutions(&bundle, resolutions, tree)?;
    let input = &record.inputs[index];
    let format = if input.candidate.sha.len() == 64 {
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
    let url = url::Url::from_directory_path(original).map_err(|_| "INTEGRATION_OBJECTS")?;
    let mut args = vec![
        "fetch".to_owned(),
        "--no-tags".into(),
        "--no-write-fetch-head".into(),
        "--no-recurse-submodules".into(),
        "--no-auto-maintenance".into(),
        "--".into(),
        url.to_string(),
        "refs/studio/target:refs/studio/target".into(),
        "refs/studio/conflict:refs/studio/conflict".into(),
        "refs/studio/batch/before-conflict:refs/studio/batch/before-conflict".into(),
    ];
    args.extend(
        (0..record.inputs.len())
            .map(|i| format!("refs/studio/batch/input-{i}:refs/studio/batch/input-{i}")),
    );
    git_ok(
        root,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        "INTEGRATION_OBJECTS",
    )
    .await?;
    let (copied_before, copied_index, copied_bundle) = context(root, record).await?;
    if copied_before != before || copied_index != index || copied_bundle.tree != bundle.tree {
        return Err("INTEGRATION_STALE");
    }
    let tree =
        apply_resolutions(root, &bundle.tree, resolutions, input.candidate.sha.len()).await?;
    let Outcome::Ready { sha, .. } =
        finish_candidate(root, &tree, &before, &input.candidate.sha, &input.scope).await?
    else {
        return Err("INTEGRATION_MERGE");
    };
    for input in &record.inputs {
        super::super::check_contract(root, &sha, &input.scope).await?;
    }
    continue_batch(root, &record.inputs, index + 1, sha).await
}

#[tauri::command]
pub async fn integration_batch_resolve(
    input: Resolve,
    store: State<'_, LocalStore>,
    integration: State<'_, Integration>,
) -> Result<Batch> {
    if !input.confirmed {
        return Err("INTEGRATION_CONFIRM");
    }
    let _guard = integration.0.lock().await;
    let workspace = host_workspace(&store, input.room).await?;
    let base = batch_path(&store, input.room)?;
    let path = base.join(input.run.to_string());
    let mut record = read_batch(&path).await?;
    if !current_inputs(&store, input.room, &workspace, &record.inputs).await {
        return Err("INTEGRATION_STALE");
    }
    let scratch = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(&base)
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let repo = scratch.path().join("repo.git");
    fs::create_dir(&repo)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let outcome = resume(
        &repo,
        &path.join("repo.git"),
        &record,
        &input.tree,
        &input.resolutions,
    )
    .await?;
    if !current_inputs(
        &store,
        input.room,
        &host_workspace(&store, input.room).await?,
        &record.inputs,
    )
    .await
    {
        return Err("INTEGRATION_STALE");
    }
    record.batch.id = Uuid::new_v4();
    record.batch.created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    record.batch.outcome = outcome;
    record.batch.resolution_of = Some(input.run);
    record.batch.resolved_by = Some(workspace.actor_id);
    record.batch.reviewed_sha = None;
    record.batch.reviewed_by = None;
    record.batch.current = true;
    fs::write(
        scratch.path().join("record.json"),
        serde_json::to_vec(&record).map_err(|_| "INTEGRATION_STORAGE")?,
    )
    .await
    .map_err(|_| "INTEGRATION_STORAGE")?;
    fs::rename(scratch.path(), base.join(record.batch.id.to_string()))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    Ok(record.batch)
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        prepare_git, runs_path,
        tests::{commit, Fixture},
        workspace_scope, Attempt, Record, Scope,
    };
    use super::super::{combine, tests::fixture, BatchRecord, Input, Selection};
    use super::*;
    use las_application::rooms::RoomRepository;
    use las_domain::{workspace::WorkspaceCommand, RoomCommand};
    use std::path::PathBuf;

    async fn append_task(
        fixture: &Fixture,
        store: &LocalStore,
        room: Uuid,
        branch: &str,
        file: &str,
        content: &str,
    ) -> (Input, PathBuf) {
        git_ok(
            &fixture.source,
            &["checkout", "-q", "-b", branch, &fixture.base],
            "checkout",
        )
        .await
        .unwrap();
        fs::write(fixture.source.join(file), content).await.unwrap();
        commit(&fixture.source, "another task").await;
        git_ok(&fixture.source, &["checkout", "-q", "main"], "checkout")
            .await
            .unwrap();
        let repo = store.get().await.map_err(|_| "store").unwrap();
        let principal = repo.local_principal(room).await.unwrap();
        let details = serde_json::from_value(serde_json::json!({"title":branch,"description":"batch resume","criteria":"review","priority":"normal","tags":[],"dependencies":[]})).unwrap();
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
        let workspace = host_workspace(store, room).await.unwrap();
        let scope = workspace_scope(&workspace, task).unwrap();
        let mut metadata = fixture.metadata().await;
        metadata.branch = branch.to_owned();
        metadata.head_commit = super::super::super::branch_sha(&fixture.source, branch)
            .await
            .unwrap();
        metadata.changed_files = vec![file.to_owned()];
        let run = Uuid::new_v4();
        let path = runs_path(store, room, task).unwrap().join(run.to_string());
        let git = path.join("repo.git");
        fs::create_dir_all(&git).await.unwrap();
        let (target_sha, files, outcome) =
            prepare_git(&git, &fixture.source, &metadata, "main", &scope)
                .await
                .unwrap();
        let Outcome::Ready { sha, .. } = &outcome else {
            panic!("individual candidate")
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
                current: true,
                resolution_of: None,
                resolved_by: None,
            },
        };
        fs::write(
            path.join("record.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .await
        .unwrap();
        (
            super::super::load_input(store, room, &workspace, &Selection { task, run })
                .await
                .unwrap(),
            git,
        )
    }

    fn record(inputs: Vec<Input>, outcome: BatchOutcome) -> BatchRecord {
        BatchRecord {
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
        }
    }

    #[tokio::test]
    async fn resolution_continues_remaining_tasks_preserves_original_and_requires_review() {
        let (fixture, store, room, mut inputs, mut sources) = fixture(true).await;
        let (third, third_source) = append_task(
            &fixture,
            &store,
            room,
            "task/third",
            "other.txt",
            "third independent\n",
        )
        .await;
        inputs.push(third);
        sources.push(third_source);
        let original = fixture.stage().await;
        let outcome = combine(&original, &sources, &inputs).await.unwrap();
        let record = record(inputs, outcome);
        let (before, index, bundle) = context(&original, &record).await.unwrap();
        assert_eq!(index, 1);
        let bundle_text = serde_json::to_value(&bundle).unwrap();
        assert_eq!(bundle_text["files"][0]["target"], "worker\n");
        assert_eq!(bundle_text["files"][0]["source"], "second task\n");
        fs::write(fixture.source.join("other.txt"), "host dirty\n")
            .await
            .unwrap();
        let resolution = vec![Resolution {
            path: "note.txt".into(),
            content: Some("resolved both tasks\n".into()),
        }];
        let output = fixture.stage().await;
        let outcome = resume(&output, &original, &record, &bundle.tree, &resolution)
            .await
            .unwrap();
        let BatchOutcome::Ready { sha, diff, files } = &outcome else {
            panic!("all three should merge")
        };
        assert_eq!(files, &["note.txt", "other.txt"]);
        assert!(diff.contains("+resolved both tasks") && diff.contains("+third independent"));
        assert_eq!(
            git::value(&output, &["show", &format!("{sha}:other.txt")])
                .await
                .unwrap(),
            "third independent"
        );
        for input in &record.inputs {
            assert!(
                super::super::super::ancestor(&output, &input.candidate.sha, sha)
                    .await
                    .unwrap()
            );
        }
        assert_eq!(context(&original, &record).await.unwrap().0, before);
        assert!(matches!(
            record.batch.outcome,
            BatchOutcome::Conflict { completed: 1, .. }
        ));
        assert!(record.batch.reviewed_sha.is_none());
        assert_eq!(
            fs::read_to_string(fixture.source.join("other.txt"))
                .await
                .unwrap(),
            "host dirty\n"
        );
        assert_eq!(
            super::super::super::branch_sha(&fixture.source, "main")
                .await
                .unwrap(),
            fixture.base
        );
        let workspace = host_workspace(&store, room).await.unwrap();
        assert!(current_inputs(&store, room, &workspace, &record.inputs).await);
        let later_task = record.inputs[2].candidate.selection.task;
        let entry = workspace
            .entries
            .iter()
            .find(|entry| entry.id == later_task)
            .unwrap();
        let las_domain::workspace::Item::Task { details, .. } = &entry.item else {
            panic!("task")
        };
        let mut details = details.clone();
        details.criteria = "updated later task criteria".into();
        let repo = store.get().await.map_err(|_| "store").unwrap();
        repo.execute(
            repo.local_principal(room).await.unwrap(),
            Uuid::new_v4(),
            RoomCommand::Workspace {
                change: WorkspaceCommand::UpdateTask {
                    id: later_task,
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
                &record.inputs
            )
            .await,
            "changing a task after the conflict must also invalidate continuation"
        );
    }

    #[tokio::test]
    async fn another_conflict_stops_again_until_a_new_solution_is_confirmed() {
        let (fixture, store, room, mut inputs, mut sources) = fixture(true).await;
        let (third, source) = append_task(
            &fixture,
            &store,
            room,
            "task/third",
            "note.txt",
            "third conflicting task\n",
        )
        .await;
        inputs.push(third);
        sources.push(source);
        let original = fixture.stage().await;
        let outcome = combine(&original, &sources, &inputs).await.unwrap();
        let mut record = record(inputs, outcome);
        let bundle = context(&original, &record).await.unwrap().2;
        let next = fixture.stage().await;
        let solution = [Resolution {
            path: "note.txt".into(),
            content: Some("first two\n".into()),
        }];
        record.batch.outcome = resume(&next, &original, &record, &bundle.tree, &solution)
            .await
            .unwrap();
        assert!(matches!(
            record.batch.outcome,
            BatchOutcome::Conflict { completed: 2, .. }
        ));
        fs::write(
            next.join("record.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .await
        .unwrap();
        let restored = read_batch(&next).await.unwrap();
        let bundle = context(&next, &restored).await.unwrap().2;
        let final_repo = fixture.stage().await;
        let solution = [Resolution {
            path: "note.txt".into(),
            content: Some("all three\n".into()),
        }];
        let BatchOutcome::Ready { sha, .. } =
            resume(&final_repo, &next, &restored, &bundle.tree, &solution)
                .await
                .unwrap()
        else {
            panic!("final candidate")
        };
        assert_eq!(
            git::value(&final_repo, &["show", &format!("{sha}:note.txt")])
                .await
                .unwrap(),
            "all three"
        );
    }

    #[tokio::test]
    async fn rejects_wrong_tree_incomplete_solutions_and_leftover_markers() {
        let (fixture, _store, _room, inputs, sources) = fixture(true).await;
        let original = fixture.stage().await;
        let outcome = combine(&original, &sources, &inputs).await.unwrap();
        let record = record(inputs, outcome);
        let bundle = context(&original, &record).await.unwrap().2;
        let solution = [Resolution {
            path: "note.txt".into(),
            content: Some("resolved\n".into()),
        }];
        assert!(matches!(
            resume(
                &fixture.stage().await,
                &original,
                &record,
                "wrong-tree",
                &solution
            )
            .await,
            Err("INTEGRATION_STALE")
        ));
        assert!(matches!(
            resume(
                &fixture.stage().await,
                &original,
                &record,
                &bundle.tree,
                &[]
            )
            .await,
            Err("INTEGRATION_SCOPE")
        ));
        let marked = [Resolution {
            path: "note.txt".into(),
            content: Some("<<<<<<< left\n=======\n>>>>>>> right\n".into()),
        }];
        assert!(matches!(
            resume(
                &fixture.stage().await,
                &original,
                &record,
                &bundle.tree,
                &marked
            )
            .await,
            Err("INTEGRATION_CONFLICT_MARKERS")
        ));
    }

    #[tokio::test]
    async fn verifies_contracts_of_all_tasks_after_resolution_and_saved_parent_refs() {
        let (fixture, _store, _room, inputs, sources) = fixture(true).await;
        let original = fixture.stage().await;
        let outcome = combine(&original, &sources, &inputs).await.unwrap();
        let mut record = record(inputs, outcome);
        let bundle = context(&original, &record).await.unwrap().2;
        let contract = serde_json::from_value(serde_json::json!({"name":"Notes","endpoints":[{"method":"GET","path":"/notes","description":"Read notes","auth":"none","response":{},"errors":[]}]})).unwrap();
        record.inputs[0].scope = Scope {
            task_version: record.inputs[0].scope.task_version,
            contract: Some((Uuid::new_v4(), las_domain::Counter::ONE, contract)),
        };
        let solution = [Resolution {
            path: "note.txt".into(),
            content: Some("resolved\n".into()),
        }];
        assert!(matches!(
            resume(
                &fixture.stage().await,
                &original,
                &record,
                &bundle.tree,
                &solution
            )
            .await,
            Err("INTEGRATION_CONTRACT")
        ));
        git_ok(
            &original,
            &[
                "update-ref",
                "refs/studio/batch/before-conflict",
                &fixture.base,
            ],
            "replace parent",
        )
        .await
        .unwrap();
        assert!(matches!(
            context(&original, &record).await,
            Err("INTEGRATION_OBJECTS")
        ));
    }
}
