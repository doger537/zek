mod git_target;

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tauri::State;
use uuid::Uuid;

use crate::{integration, rooms::LocalStore};

use super::{
    host,
    review::{self, Selection},
    runner, snapshot,
};
use git_target::{Depot, RefTransaction};

type Result<T> = std::result::Result<T, &'static str>;
const POLICY: &str = "local-bare-fast-forward-v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    selection: Selection,
    destination: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRequest {
    selection: Selection,
    destination: PathBuf,
    digest: String,
    confirmed_sha: String,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    destination: Depot,
    branch: String,
    expected: String,
    sha: String,
    reviewed_by: Uuid,
    checks: String,
    review: String,
    expires: u64,
    policy: String,
}

struct Ready {
    proposal: Proposal,
    source: PathBuf,
}

#[derive(Serialize)]
pub struct Preview {
    proposal: Proposal,
    digest: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    id: Uuid,
    selection: Selection,
    proposal: Proposal,
    confirmed_by: Uuid,
    started: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Applied,
    NotApplied,
    TargetChanged,
    Uncertain,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResultRecord {
    id: Uuid,
    outcome: Outcome,
    finished: u64,
    observed: Option<String>,
    error: Option<String>,
}

#[derive(Serialize)]
pub struct Publication {
    intent: Intent,
    result: Option<ResultRecord>,
}

fn application_data(store: &LocalStore) -> Result<&Path> {
    store.path.parent().ok_or("PUBLICATION_STATE")
}

fn directory(store: &LocalStore, selection: &Selection) -> Result<PathBuf> {
    Ok(selection.plan.path(store)?.join("publications"))
}

fn load(path: &Path, id: Uuid) -> Result<Option<Publication>> {
    let Some(intent): Option<Intent> = runner::read(&path.join("intent.json"))? else {
        return Ok(None);
    };
    let result: Option<ResultRecord> = runner::read(&path.join("result.json"))?;
    if intent.id != id || result.as_ref().is_some_and(|result| result.id != id) {
        return Err("PUBLICATION_STATE");
    }
    Ok(Some(Publication { intent, result }))
}

fn history(store: &LocalStore, selection: &Selection) -> Result<Vec<Publication>> {
    let folder = directory(store, selection)?;
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("PUBLICATION_STATE"),
    };
    let mut history = Vec::new();
    for entry in entries {
        let path = entry.map_err(|_| "PUBLICATION_STATE")?.path();
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| Uuid::parse_str(name).ok())
        else {
            continue;
        };
        if let Some(item) = load(&path, id)? {
            if item.intent.selection.plan != selection.plan {
                return Err("PUBLICATION_STATE");
            }
            history.push(item);
        }
    }
    history.sort_by_key(|item| std::cmp::Reverse((item.intent.started, item.intent.id)));
    Ok(history)
}

fn fingerprint(proposal: &Proposal) -> Result<String> {
    let bytes = serde_json::to_vec(proposal).map_err(|_| "PUBLICATION_STATE")?;
    Ok(snapshot::digest(&bytes))
}

async fn prepare(store: &LocalStore, selection: &Selection, destination: &Path) -> Result<Ready> {
    let evidence = review::publication_evidence(store, selection).await?;
    if evidence.sha == evidence.target_sha
        || !integration::ancestor(
            &evidence.candidate_repo,
            &evidence.target_sha,
            &evidence.sha,
        )
        .await?
    {
        return Err("PUBLICATION_NOT_FAST_FORWARD");
    }
    let depot = Depot::open(destination, application_data(store)?).await?;
    let reference = git_target::reference(&evidence.target_branch)?;
    if depot.tip(&reference).await?.as_deref() != Some(&evidence.target_sha) {
        return Err("PUBLICATION_TARGET_CHANGED");
    }
    Ok(Ready {
        source: evidence.candidate_repo,
        proposal: Proposal {
            destination: depot,
            branch: evidence.target_branch,
            expected: evidence.target_sha,
            sha: evidence.sha,
            reviewed_by: evidence.approved_by,
            checks: evidence.checks_digest,
            review: evidence.review_digest,
            expires: evidence.expires,
            policy: POLICY.into(),
        },
    })
}

fn check_history(store: &LocalStore, selection: &Selection, proposal: &Proposal) -> Result<()> {
    let entries = history(store, selection)?;
    if entries.iter().any(|item| item.result.is_none()) {
        return Err("PUBLICATION_RECOVERY_REQUIRED");
    }
    if entries.iter().any(|item| {
        &item.intent.proposal == proposal
            && item
                .result
                .as_ref()
                .is_some_and(|result| result.outcome == Outcome::Applied)
    }) {
        return Err("PUBLICATION_ALREADY_APPLIED");
    }
    Ok(())
}

#[tauri::command]
pub async fn integration_publish_preview(
    input: PreviewRequest,
    store: State<'_, LocalStore>,
) -> Result<Preview> {
    host(&store, input.selection.plan.room).await?;
    let _guard = runner::review_guard(&store)?;
    let ready = prepare(&store, &input.selection, &input.destination).await?;
    check_history(&store, &input.selection, &ready.proposal)?;
    Ok(Preview {
        digest: fingerprint(&ready.proposal)?,
        proposal: ready.proposal,
    })
}

#[tauri::command]
pub async fn integration_publish_apply(
    input: ApplyRequest,
    store: State<'_, LocalStore>,
) -> Result<Publication> {
    let workspace = integration::host_workspace(&store, input.selection.plan.room).await?;
    if !las_protocol::lasp::object_id(&input.confirmed_sha) {
        return Err("PUBLICATION_CONFIRM_SHA");
    }
    let _guard = runner::review_guard(&store)?;
    let ready = prepare(&store, &input.selection, &input.destination).await?;
    if ready.proposal.sha != input.confirmed_sha {
        return Err("PUBLICATION_CONFIRM_SHA");
    }
    if fingerprint(&ready.proposal)? != input.digest {
        return Err("PUBLICATION_PREVIEW_CHANGED");
    }
    check_history(&store, &input.selection, &ready.proposal)?;
    let intent = Intent {
        id: Uuid::new_v4(),
        selection: input.selection,
        proposal: ready.proposal,
        confirmed_by: workspace.actor_id,
        started: runner::now(),
    };
    let path = directory(&store, &intent.selection)?.join(intent.id.to_string());
    fs::create_dir_all(&path).map_err(|_| "PUBLICATION_STATE")?;
    runner::write_new(&path.join("intent.json"), &intent)?;
    let applied = apply(&store, &path, &intent, &ready.source).await;
    let result = match applied {
        Ok(()) => result(
            &intent,
            Outcome::Applied,
            Some(intent.proposal.sha.clone()),
            None,
        ),
        Err(error) => reconcile(&store, &path, &intent, Some(error)).await?,
    };
    runner::write_new(&path.join("result.json"), &result)?;
    Ok(Publication {
        intent,
        result: Some(result),
    })
}

async fn apply(store: &LocalStore, path: &Path, intent: &Intent, source: &Path) -> Result<()> {
    let proposal = &intent.proposal;
    let reference = git_target::reference(&proposal.branch)?;
    let message = git_target::message(intent.id, &proposal.expected);
    proposal
        .destination
        .recheck(application_data(store)?)
        .await?;
    proposal.destination.import(source, &proposal.sha).await?;
    let transaction = RefTransaction::prepare(
        &proposal.destination,
        &reference,
        &proposal.expected,
        Some((&proposal.sha, &message)),
    )
    .await;
    let transaction = match transaction {
        Ok(transaction) => transaction,
        Err(error) => {
            let tip = proposal.destination.tip(&reference).await;
            if matches!(tip, Ok(current) if current.as_deref() != Some(&proposal.expected)) {
                return Err("PUBLICATION_TARGET_CHANGED");
            }
            return Err(error);
        }
    };
    let ready = async {
        // Git has locked the ref. In particular a symref must not be replaced
        // even if it originally pointed to a commit with the expected SHA.
        let current = prepare(store, &intent.selection, &proposal.destination.path).await?;
        if current.proposal != *proposal || runner::now() >= proposal.expires {
            return Err("PUBLICATION_PREVIEW_CHANGED");
        }
        runner::write_new(&path.join("ref-prepared.json"), &intent.id)
    }
    .await;
    if let Err(error) = ready {
        transaction.abort().await;
        return Err(error);
    }
    transaction.commit().await
}

fn result(
    intent: &Intent,
    outcome: Outcome,
    observed: Option<String>,
    error: Option<&str>,
) -> ResultRecord {
    ResultRecord {
        id: intent.id,
        outcome,
        observed,
        error: error.map(str::to_owned),
        finished: runner::now(),
    }
}

async fn reconcile(
    store: &LocalStore,
    path: &Path,
    intent: &Intent,
    error: Option<&str>,
) -> Result<ResultRecord> {
    let checkpoint: Option<Uuid> = runner::read(&path.join("ref-prepared.json"))?;
    if checkpoint.is_none() {
        let outcome = if error == Some("PUBLICATION_TARGET_CHANGED") {
            Outcome::TargetChanged
        } else {
            Outcome::NotApplied
        };
        return Ok(result(intent, outcome, None, error));
    }
    if checkpoint != Some(intent.id) || intent.proposal.policy != POLICY {
        return Err("PUBLICATION_STATE");
    }
    let proposal = &intent.proposal;
    proposal
        .destination
        .recheck(application_data(store)?)
        .await?;
    let reference = git_target::reference(&proposal.branch)?;
    let tip = match proposal.destination.tip(&reference).await {
        Ok(Some(tip)) => tip,
        Ok(None) | Err("PUBLICATION_SYMBOLIC_REF") => {
            return Ok(result(intent, Outcome::TargetChanged, None, error))
        }
        Err(code) => return Err(code),
    };
    // An earlier Git process may still be completing a prepared transaction.
    // Do not conclude anything until Git grants us a verification lock.
    let transaction =
        RefTransaction::prepare(&proposal.destination, &reference, &tip, None).await?;
    let observed = async {
        proposal
            .destination
            .recheck(application_data(store)?)
            .await?;
        if proposal.destination.tip(&reference).await?.as_deref() != Some(&tip) {
            return Err("PUBLICATION_TARGET_CHANGED");
        }
        let logged = proposal
            .destination
            .logged(
                &reference,
                &proposal.sha,
                &git_target::message(intent.id, &proposal.expected),
            )
            .await?;
        Ok(match (tip.as_str(), logged) {
            (sha, true) if sha == proposal.sha => Outcome::Applied,
            (sha, false) if sha == proposal.expected => Outcome::NotApplied,
            (sha, _) if sha != proposal.expected && sha != proposal.sha => Outcome::TargetChanged,
            _ => Outcome::Uncertain,
        })
    }
    .await;
    transaction.abort().await;
    let outcome = observed?;
    Ok(result(
        intent,
        outcome,
        Some(tip),
        error.filter(|_| outcome != Outcome::Applied),
    ))
}

#[tauri::command]
pub async fn integration_publish_history(
    selection: Selection,
    store: State<'_, LocalStore>,
) -> Result<Vec<Publication>> {
    host(&store, selection.plan.room).await?;
    history(&store, &selection)
}

#[tauri::command]
pub async fn integration_publish_recover(
    selection: Selection,
    id: Uuid,
    store: State<'_, LocalStore>,
) -> Result<Publication> {
    host(&store, selection.plan.room).await?;
    let _guard = runner::review_guard(&store)?;
    recover(&store, &selection, id).await
}

async fn recover(store: &LocalStore, selection: &Selection, id: Uuid) -> Result<Publication> {
    let path = directory(store, selection)?.join(id.to_string());
    let mut item = load(&path, id)?.ok_or("PUBLICATION_STATE")?;
    if item.intent.selection.plan != selection.plan {
        return Err("PUBLICATION_STATE");
    }
    if item.result.is_none() {
        let result = reconcile(store, &path, &item.intent, None).await?;
        runner::write_new(&path.join("result.json"), &result)?;
        item.result = Some(result);
    }
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::development::git;
    use serde_json::json;

    const MAIN: &str = "refs/heads/main";

    async fn git_ok(root: &Path, args: &[&str]) -> String {
        git::value(root, args).await.unwrap()
    }

    async fn init(path: &Path) {
        fs::create_dir_all(path).unwrap();
        git_ok(path, &["init", "--bare", "--template=", "-b", "main", "."]).await;
    }

    async fn commit(path: &Path, tree: &str, parent: Option<&str>, message: &str) -> String {
        let mut args = vec![
            "-c",
            "user.name=Studio",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit-tree",
            tree,
        ];
        if let Some(parent) = parent {
            args.extend(["-p", parent]);
        }
        args.extend(["-m", message]);
        git_ok(path, &args).await
    }

    struct Fixture {
        _root: tempfile::TempDir,
        store: LocalStore,
        source: PathBuf,
        depot: Depot,
        tree: String,
        old: String,
        new: String,
    }

    async fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        fs::create_dir(&data).unwrap();
        let store = LocalStore::new(data.join("workspace.sqlite"));
        let source = data.join("source.git");
        let target = root.path().join("target.git");
        init(&source).await;
        init(&target).await;
        let (tree, code) = git::run_input(&source, &["mktree"], Some(b""))
            .await
            .unwrap();
        assert_eq!(code, 0);
        let tree = tree.trim().to_owned();
        let old = commit(&source, &tree, None, "baseline").await;
        let new = commit(&source, &tree, Some(&old), "candidate").await;
        git_ok(&source, &["update-ref", integration::CANDIDATE, &old]).await;
        let depot = Depot::open(&target, &data).await.unwrap();
        depot.import(&source, &old).await.unwrap();
        git_ok(&target, &["update-ref", MAIN, &old]).await;
        git_ok(&source, &["update-ref", integration::CANDIDATE, &new]).await;
        Fixture {
            _root: root,
            store,
            source,
            depot,
            tree,
            old,
            new,
        }
    }

    impl Fixture {
        fn intent(&self) -> Intent {
            Intent {
                id: Uuid::new_v4(),
                selection: serde_json::from_value(json!({"checks": Uuid::new_v4(), "plan": {
                    "room": Uuid::new_v4(), "candidate": {"kind":"batch","run":Uuid::new_v4()}, "plan":Uuid::new_v4()
                }})).unwrap(),
                proposal: Proposal { destination: self.depot.clone(), branch: "main".into(), expected: self.old.clone(), sha: self.new.clone(), reviewed_by: Uuid::new_v4(), checks: "checks fixture".into(), review: "review fixture".into(), expires: runner::now() + 60, policy: POLICY.into() },
                confirmed_by: Uuid::new_v4(), started: runner::now(),
            }
        }

        fn journal(&self, intent: &Intent, prepared: bool) {
            let path = directory(&self.store, &intent.selection)
                .unwrap()
                .join(intent.id.to_string());
            fs::create_dir_all(&path).unwrap();
            runner::write_new(&path.join("intent.json"), intent).unwrap();
            if prepared {
                runner::write_new(&path.join("ref-prepared.json"), &intent.id).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn import_changes_no_refs_and_cas_rejects_a_concurrent_fast_forward() {
        let fixture = fixture().await;
        let target = &fixture.depot.path;
        assert_eq!(
            fixture.depot.tip(MAIN).await.unwrap(),
            Some(fixture.old.clone())
        );
        assert!(git::value(target, &["cat-file", "-t", &fixture.new])
            .await
            .is_err());
        fixture
            .depot
            .import(&fixture.source, &fixture.new)
            .await
            .unwrap();
        assert_eq!(
            fixture.depot.tip(MAIN).await.unwrap(),
            Some(fixture.old.clone())
        );
        assert!(!target.join("FETCH_HEAD").exists());
        assert_eq!(
            git_ok(target, &["for-each-ref", "--format=%(refname)"]).await,
            MAIN
        );
        let competing = commit(target, &fixture.tree, Some(&fixture.old), "concurrent").await;
        git_ok(target, &["update-ref", MAIN, &competing, &fixture.old]).await;
        assert!(RefTransaction::prepare(
            &fixture.depot,
            MAIN,
            &fixture.old,
            Some((&fixture.new, "fixture CAS"))
        )
        .await
        .is_err());
        assert_eq!(fixture.depot.tip(MAIN).await.unwrap(), Some(competing));
    }

    #[tokio::test]
    async fn bare_destination_policy_rejects_managed_storage_linked_worktrees_and_symbolic_targets()
    {
        let fixture = fixture().await;
        let target = &fixture.depot.path;
        let data = application_data(&fixture.store).unwrap();
        assert_eq!(
            Depot::open(&fixture.source, data).await.unwrap_err(),
            "PUBLICATION_DESTINATION"
        );
        git_ok(target, &["update-ref", "refs/heads/pointer", &fixture.old]).await;
        git_ok(target, &["symbolic-ref", MAIN, "refs/heads/pointer"]).await;
        assert_eq!(
            fixture.depot.tip(MAIN).await,
            Err("PUBLICATION_SYMBOLIC_REF")
        );
        let worktree = fixture._root.path().join("worktree");
        git_ok(
            target,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                &fixture.old,
            ],
        )
        .await;
        assert_eq!(
            Depot::open(target, data).await.unwrap_err(),
            "PUBLICATION_WORKTREES"
        );
    }

    #[tokio::test]
    async fn recovery_distinguishes_ref_committed_before_restart_from_an_independent_update() {
        let fixture = fixture().await;
        let committed = fixture.intent();
        let not_prepared = fixture.intent();
        let aborted = fixture.intent();
        let independently_changed = fixture.intent();
        fixture.journal(&not_prepared, false);
        fixture.journal(&aborted, true);
        fixture
            .depot
            .import(&fixture.source, &fixture.new)
            .await
            .unwrap();
        let reopened = LocalStore::new(fixture.store.path.clone());
        let state = recover(&reopened, &aborted.selection, aborted.id)
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(state.outcome, Outcome::NotApplied);
        assert_eq!(
            fixture.depot.tip(MAIN).await.unwrap(),
            Some(fixture.old.clone())
        );
        fixture.journal(&committed, true);
        let marker = git_target::message(committed.id, &fixture.old);
        let prepared = RefTransaction::prepare(
            &fixture.depot,
            MAIN,
            &fixture.old,
            Some((&fixture.new, &marker)),
        )
        .await
        .unwrap();
        assert!(
            RefTransaction::prepare(&fixture.depot, MAIN, &fixture.old, None)
                .await
                .is_err()
        );
        prepared.commit().await.unwrap();
        // This attempt's process is gone before it could write result.json.
        let result = recover(&reopened, &committed.selection, committed.id)
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result.outcome, Outcome::Applied);
        let duplicate = recover(&reopened, &committed.selection, committed.id)
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(duplicate.finished, result.finished);
        let stopped = recover(&reopened, &not_prepared.selection, not_prepared.id)
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(stopped.outcome, Outcome::NotApplied);
        fixture.journal(&independently_changed, true);
        let uncertain = recover(
            &reopened,
            &independently_changed.selection,
            independently_changed.id,
        )
        .await
        .unwrap()
        .result
        .unwrap();
        assert_eq!(uncertain.outcome, Outcome::Uncertain);
        assert_eq!(
            fixture.depot.tip(MAIN).await.unwrap(),
            Some(fixture.new.clone())
        );
        let overtaken = fixture.intent();
        fixture.journal(&overtaken, true);
        let advanced = commit(
            &fixture.depot.path,
            &fixture.tree,
            Some(&fixture.new),
            "later external update",
        )
        .await;
        git_ok(
            &fixture.depot.path,
            &["update-ref", MAIN, &advanced, &fixture.new],
        )
        .await;
        let result = recover(&reopened, &overtaken.selection, overtaken.id)
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result.outcome, Outcome::TargetChanged);
        assert_eq!(result.observed.as_deref(), Some(advanced.as_str()));
        assert_eq!(fixture.depot.tip(MAIN).await.unwrap(), Some(advanced));
    }
}
