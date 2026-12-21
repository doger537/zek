use std::{
    collections::BTreeSet,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::fs;
use uuid::Uuid;

use super::{
    check_diff, finish_candidate, git_ok, is_current, read_record, room_scope, runs_path, Attempt,
    Integration, Outcome, Record, Result,
};
use crate::{development::git, rooms::LocalStore};

const CONFLICT_REF: &str = "refs/studio/conflict";
const MAX_FILE: usize = 64 * 1024;
const MAX_TOTAL: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictInput {
    room: Uuid,
    task: Uuid,
    run: Uuid,
}

#[derive(Serialize)]
pub struct ConflictFile {
    path: String,
    base: Option<String>,
    target: Option<String>,
    source: Option<String>,
    result: Option<String>,
}

#[derive(Serialize)]
pub struct ConflictBundle {
    pub(super) tree: String,
    merge_base: String,
    files: Vec<ConflictFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub(super) path: String,
    pub(super) content: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveInput {
    room: Uuid,
    task: Uuid,
    run: Uuid,
    tree: String,
    resolutions: Vec<Resolution>,
    confirmed: bool,
}

struct Entry {
    mode: String,
    blob: String,
}

fn supported_path(path: &str) -> bool {
    las_protocol::lasp::safe_path(path) && git::viewable(Path::new(path))
}

async fn entry(root: &Path, revision: &str, path: &str) -> Result<Option<Entry>> {
    if !supported_path(path) {
        return Err("GIT_PATH_RESTRICTED");
    }
    let output = git_ok(
        root,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            "--full-tree",
            revision,
            "--",
            path,
        ],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    if output.is_empty() {
        return Ok(None);
    }
    let (metadata, found_path) = output
        .strip_suffix('\0')
        .and_then(|line| line.split_once('\t'))
        .ok_or("INTEGRATION_CONFLICT_TYPE")?;
    let [mode, kind, blob]: [&str; 3] = metadata
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "INTEGRATION_CONFLICT_TYPE")?;
    if found_path != path
        || kind != "blob"
        || !matches!(mode, "100644" | "100755")
        || !las_protocol::lasp::object_id(blob)
    {
        return Err("INTEGRATION_CONFLICT_TYPE");
    }
    Ok(Some(Entry {
        mode: mode.to_owned(),
        blob: blob.to_owned(),
    }))
}

async fn text(root: &Path, revision: &str, path: &str) -> Result<Option<String>> {
    let Some(entry) = entry(root, revision, path).await? else {
        return Ok(None);
    };
    let size = git_ok(
        root,
        &["cat-file", "-s", &entry.blob],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    if size
        .trim()
        .parse::<usize>()
        .map_err(|_| "INTEGRATION_OBJECTS")?
        > MAX_FILE
    {
        return Err("INTEGRATION_CONFLICT_LIMIT");
    }
    let content = git_ok(
        root,
        &["cat-file", "blob", &entry.blob],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    if content.contains('\u{fffd}')
        || content
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t' | '\r'))
    {
        return Err("INTEGRATION_CONFLICT_TYPE");
    }
    Ok(Some(content))
}

async fn bundle(root: &Path, run: &Attempt) -> Result<ConflictBundle> {
    let Outcome::Conflict { paths } = &run.outcome else {
        return Err("INTEGRATION_MERGE");
    };
    bundle_for(root, &run.target_sha, &run.source_sha, paths).await
}

pub(super) async fn bundle_for(
    root: &Path,
    target: &str,
    source: &str,
    paths: &[String],
) -> Result<ConflictBundle> {
    if paths.is_empty() || paths.len() > 8 {
        return Err("INTEGRATION_CONFLICT_LIMIT");
    }
    let tree = git_ok(
        root,
        &["rev-parse", "--verify", CONFLICT_REF],
        "INTEGRATION_OBJECTS",
    )
    .await?
    .trim()
    .to_owned();
    if !las_protocol::lasp::object_id(&tree) {
        return Err("INTEGRATION_OBJECTS");
    }
    let merge_base = git_ok(
        root,
        &["merge-base", "--all", target, source],
        "INTEGRATION_OBJECTS",
    )
    .await?
    .trim()
    .to_owned();
    if !las_protocol::lasp::object_id(&merge_base) {
        return Err("INTEGRATION_CONFLICT_TYPE");
    }
    let mut files = Vec::new();
    let mut total = 0;
    for path in paths {
        let file = ConflictFile {
            path: path.clone(),
            base: text(root, &merge_base, path).await?,
            target: text(root, target, path).await?,
            source: text(root, source, path).await?,
            result: text(root, &tree, path).await?,
        };
        total += [&file.base, &file.target, &file.source, &file.result]
            .iter()
            .map(|text| text.as_deref().map_or(0, str::len))
            .sum::<usize>();
        if total > MAX_TOTAL {
            return Err("INTEGRATION_CONFLICT_LIMIT");
        }
        files.push(file);
    }
    Ok(ConflictBundle {
        tree,
        merge_base,
        files,
    })
}

#[tauri::command]
pub async fn integration_conflicts(
    input: ConflictInput,
    store: State<'_, LocalStore>,
) -> Result<ConflictBundle> {
    let (_, scope) = room_scope(&store, input.room, input.task).await?;
    let path = runs_path(&store, input.room, input.task)?.join(input.run.to_string());
    let record = read_record(&path).await?;
    if !is_current(&record, &scope).await {
        return Err("INTEGRATION_STALE");
    }
    bundle(&path.join("repo.git"), &record.attempt).await
}

pub(super) fn validate_resolutions(
    bundle: &ConflictBundle,
    resolutions: &[Resolution],
    tree: &str,
) -> Result<()> {
    if bundle.tree != tree {
        return Err("INTEGRATION_STALE");
    }
    let actual: BTreeSet<_> = resolutions.iter().map(|item| item.path.as_str()).collect();
    let expected: BTreeSet<_> = bundle.files.iter().map(|item| item.path.as_str()).collect();
    if actual != expected || actual.len() != resolutions.len() {
        return Err("INTEGRATION_SCOPE");
    }
    let mut total = 0;
    for item in resolutions {
        if !supported_path(&item.path) {
            return Err("GIT_PATH_RESTRICTED");
        }
        if let Some(content) = &item.content {
            total += content.len();
            if content.len() > MAX_FILE || total > MAX_TOTAL {
                return Err("INTEGRATION_CONFLICT_LIMIT");
            }
            if content
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
            {
                return Err("INTEGRATION_CONFLICT_TYPE");
            }
            if content.lines().any(|line| {
                line.starts_with("<<<<<<< ")
                    || line == "======="
                    || line.starts_with(">>>>>>> ")
                    || line.starts_with("||||||| ")
            }) {
                return Err("INTEGRATION_CONFLICT_MARKERS");
            }
        }
    }
    Ok(())
}

async fn resolve_tree(
    root: &Path,
    original: &Path,
    bundle: &ConflictBundle,
    record: &Record,
    resolutions: &[Resolution],
) -> Result<Outcome> {
    let format = if record.attempt.source_sha.len() == 64 {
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
            "refs/studio/input:refs/studio/input",
            "refs/studio/target:refs/studio/target",
            "refs/studio/conflict:refs/studio/conflict",
        ],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    let copied = git_ok(
        root,
        &["rev-parse", "--verify", CONFLICT_REF],
        "INTEGRATION_OBJECTS",
    )
    .await?;
    if copied.trim() != bundle.tree {
        return Err("INTEGRATION_STALE");
    }
    let tree = apply_resolutions(
        root,
        &bundle.tree,
        resolutions,
        record.attempt.source_sha.len(),
    )
    .await?;
    finish_candidate(
        root,
        &tree,
        &record.attempt.target_sha,
        &record.attempt.source_sha,
        &record.scope,
    )
    .await
}

pub(super) async fn apply_resolutions(
    root: &Path,
    tree: &str,
    resolutions: &[Resolution],
    sha_len: usize,
) -> Result<String> {
    git_ok(root, &["read-tree", tree], "INTEGRATION_MERGE").await?;
    for resolution in resolutions {
        if let Some(content) = &resolution.content {
            let old = entry(root, tree, &resolution.path)
                .await?
                .ok_or("INTEGRATION_CONFLICT_TYPE")?;
            let (blob, code) = git::run_input(
                root,
                &["hash-object", "-w", "--stdin"],
                Some(content.as_bytes()),
            )
            .await?;
            let blob = blob.trim();
            if code != 0 || !las_protocol::lasp::object_id(blob) {
                return Err("INTEGRATION_MERGE");
            }
            git_ok(
                root,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &old.mode,
                    blob,
                    &resolution.path,
                ],
                "INTEGRATION_MERGE",
            )
            .await?;
        } else {
            let removal = format!("0 {}\t{}\0", "0".repeat(sha_len), resolution.path);
            let (_, code) = git::run_input(
                root,
                &["update-index", "-z", "--index-info"],
                Some(removal.as_bytes()),
            )
            .await?;
            if code != 0 {
                return Err("INTEGRATION_MERGE");
            }
        }
    }
    let tree = git_ok(root, &["write-tree"], "INTEGRATION_MERGE").await?;
    let tree = tree.trim();
    if !las_protocol::lasp::object_id(tree) {
        return Err("INTEGRATION_MERGE");
    }
    Ok(tree.to_owned())
}

#[tauri::command]
pub async fn integration_resolve(
    input: ResolveInput,
    store: State<'_, LocalStore>,
    integration: State<'_, Integration>,
) -> Result<Attempt> {
    if !input.confirmed {
        return Err("INTEGRATION_CONFIRM");
    }
    let _guard = integration.0.lock().await;
    let (member, scope) = room_scope(&store, input.room, input.task).await?;
    let base = runs_path(&store, input.room, input.task)?;
    let original = base.join(input.run.to_string());
    let mut record = read_record(&original).await?;
    if !is_current(&record, &scope).await {
        return Err("INTEGRATION_STALE");
    }
    let original_git = original.join("repo.git");
    let bundle = bundle(&original_git, &record.attempt).await?;
    validate_resolutions(&bundle, &input.resolutions, &input.tree)?;
    let scratch = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(&base)
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let repo = scratch.path().join("repo.git");
    fs::create_dir(&repo)
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    let outcome = resolve_tree(&repo, &original_git, &bundle, &record, &input.resolutions).await?;
    if !is_current(
        &record,
        &room_scope(&store, input.room, input.task).await?.1,
    )
    .await
    {
        return Err("INTEGRATION_STALE");
    }
    let Outcome::Ready { sha, .. } = &outcome else {
        return Err("INTEGRATION_MERGE");
    };
    record.attempt.files = check_diff(&repo, &record.attempt.target_sha, sha).await?;
    record.attempt.id = Uuid::new_v4();
    record.attempt.created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    record.attempt.resolution_of = Some(input.run);
    record.attempt.resolved_by = Some(member);
    record.attempt.outcome = outcome;
    record.attempt.reviewed_sha = None;
    record.attempt.reviewed_by = None;
    record.attempt.current = true;
    fs::write(
        scratch.path().join("record.json"),
        serde_json::to_vec(&record).map_err(|_| "INTEGRATION_STORAGE")?,
    )
    .await
    .map_err(|_| "INTEGRATION_STORAGE")?;
    fs::rename(scratch.path(), base.join(record.attempt.id.to_string()))
        .await
        .map_err(|_| "INTEGRATION_STORAGE")?;
    Ok(record.attempt)
}

#[cfg(test)]
mod tests {
    use super::super::{
        prepare_git,
        tests::{commit, no_contract, Fixture},
    };
    use super::*;

    async fn fixture() -> (Fixture, Record, std::path::PathBuf) {
        let fixture = Fixture::new().await;
        fs::write(fixture.source.join("note.txt"), "host\n")
            .await
            .unwrap();
        commit(&fixture.source, "host conflict").await;
        let metadata = fixture.metadata().await;
        let root = fixture.stage().await;
        let (target_sha, files, outcome) =
            prepare_git(&root, &fixture.source, &metadata, "main", &no_contract())
                .await
                .unwrap();
        assert!(matches!(outcome, Outcome::Conflict { .. }));
        let record = Record {
            scope: no_contract(),
            attempt: Attempt {
                id: Uuid::new_v4(),
                submission: Uuid::new_v4(),
                created: 0,
                directory: fixture.source.clone(),
                source_branch: metadata.branch,
                target_branch: "main".into(),
                base_sha: fixture.base.clone(),
                source_sha: metadata.head_commit,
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
        (fixture, record, root)
    }

    #[tokio::test]
    async fn creates_a_candidate_without_changing_the_conflict_or_dirty_worktree() {
        let (fixture, record, original) = fixture().await;
        let bundle = bundle(&original, &record.attempt).await.unwrap();
        assert_eq!(bundle.files[0].base.as_deref(), Some("base\n"));
        assert_eq!(bundle.files[0].target.as_deref(), Some("host\n"));
        assert_eq!(bundle.files[0].source.as_deref(), Some("worker\n"));
        assert!(bundle.files[0]
            .result
            .as_deref()
            .unwrap()
            .contains("<<<<<<<"));
        let resolutions = vec![Resolution {
            path: "note.txt".into(),
            content: Some("host and worker\n".into()),
        }];
        validate_resolutions(&bundle, &resolutions, &bundle.tree).unwrap();
        fs::write(fixture.source.join("other.txt"), "unsaved host file\n")
            .await
            .unwrap();
        let stage = fixture.stage().await;
        let Outcome::Ready { sha, diff } =
            resolve_tree(&stage, &original, &bundle, &record, &resolutions)
                .await
                .unwrap()
        else {
            panic!("expected resolved candidate")
        };
        assert!(diff.contains("+host and worker"));
        assert_eq!(
            text(&stage, &sha, "note.txt").await.unwrap().as_deref(),
            Some("host and worker\n")
        );
        let parents = git::value(&stage, &["show", "-s", "--format=%P", &sha])
            .await
            .unwrap();
        assert_eq!(
            parents,
            format!(
                "{} {}",
                record.attempt.target_sha, record.attempt.source_sha
            )
        );
        assert_eq!(
            git::value(&original, &["rev-parse", CONFLICT_REF])
                .await
                .unwrap(),
            bundle.tree
        );
        assert_eq!(
            fs::read_to_string(fixture.source.join("note.txt"))
                .await
                .unwrap(),
            "host\n"
        );
        assert_eq!(
            fs::read_to_string(fixture.source.join("other.txt"))
                .await
                .unwrap(),
            "unsaved host file\n"
        );
        assert!(super::super::is_current(&record, &record.scope).await);
    }

    #[tokio::test]
    async fn supports_explicit_file_deletion_in_candidate_only() {
        let (fixture, record, original) = fixture().await;
        let bundle = bundle(&original, &record.attempt).await.unwrap();
        let resolutions = vec![Resolution {
            path: "note.txt".into(),
            content: None,
        }];
        validate_resolutions(&bundle, &resolutions, &bundle.tree).unwrap();
        let stage = fixture.stage().await;
        let Outcome::Ready { sha, .. } =
            resolve_tree(&stage, &original, &bundle, &record, &resolutions)
                .await
                .unwrap()
        else {
            panic!("candidate")
        };
        assert!(entry(&stage, &sha, "note.txt").await.unwrap().is_none());
        assert_eq!(
            fs::read_to_string(fixture.source.join("note.txt"))
                .await
                .unwrap(),
            "host\n"
        );
    }

    #[tokio::test]
    async fn rejects_changed_tree_unrelated_files_duplicates_and_markers() {
        let (_fixture, record, original) = fixture().await;
        let bundle = bundle(&original, &record.attempt).await.unwrap();
        let valid = || Resolution {
            path: "note.txt".into(),
            content: Some("resolved\n".into()),
        };
        assert_eq!(
            validate_resolutions(&bundle, &[valid()], "unrelated-tree").unwrap_err(),
            "INTEGRATION_STALE"
        );
        assert_eq!(
            validate_resolutions(&bundle, &[], &bundle.tree).unwrap_err(),
            "INTEGRATION_SCOPE"
        );
        assert_eq!(
            validate_resolutions(&bundle, &[valid(), valid()], &bundle.tree).unwrap_err(),
            "INTEGRATION_SCOPE"
        );
        let other = Resolution {
            path: "../note.txt".into(),
            content: Some("outside".into()),
        };
        assert_eq!(
            validate_resolutions(&bundle, &[other], &bundle.tree).unwrap_err(),
            "INTEGRATION_SCOPE"
        );
        let marked = Resolution {
            path: "note.txt".into(),
            content: bundle.files[0].result.clone(),
        };
        assert_eq!(
            validate_resolutions(&bundle, &[marked], &bundle.tree).unwrap_err(),
            "INTEGRATION_CONFLICT_MARKERS"
        );
        let oversized = Resolution {
            path: "note.txt".into(),
            content: Some("x".repeat(MAX_FILE + 1)),
        };
        assert_eq!(
            validate_resolutions(&bundle, &[oversized], &bundle.tree).unwrap_err(),
            "INTEGRATION_CONFLICT_LIMIT"
        );
    }

    #[tokio::test]
    async fn conflict_resolution_cannot_skip_the_required_contract() {
        let (fixture, mut record, original) = fixture().await;
        let contract = serde_json::from_value(serde_json::json!({"name":"Notes","endpoints":[{"method":"GET","path":"/notes","description":"Read notes","auth":"none","request":null,"response":{"items":"array"},"errors":[500]}]})).unwrap();
        record.scope.contract = Some((Uuid::new_v4(), las_domain::Counter::ONE, contract));
        let bundle = bundle(&original, &record.attempt).await.unwrap();
        let resolutions = vec![Resolution {
            path: "note.txt".into(),
            content: Some("resolved\n".into()),
        }];
        let stage = fixture.stage().await;
        assert!(matches!(
            resolve_tree(&stage, &original, &bundle, &record, &resolutions).await,
            Err("INTEGRATION_CONTRACT")
        ));
        assert_eq!(
            git::value(&original, &["rev-parse", CONFLICT_REF])
                .await
                .unwrap(),
            bundle.tree
        );
    }
}
