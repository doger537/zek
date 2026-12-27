use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{fs, io::AsyncReadExt};

use super::docker::Result;
use crate::development::git;

const MAX_FILES: usize = 1000;
const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_TOTAL: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct File {
    pub path: String,
    pub mode: String,
    pub blob: String,
    pub size: usize,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub commit: String,
    pub tree: String,
    pub files: Vec<File>,
    pub bytes: usize,
    pub digest: String,
}

pub(super) struct Snapshot {
    pub manifest: Manifest,
    pub package: serde_json::Value,
}

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn source_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && !path
            .chars()
            .any(|ch| ch.is_control() || "\\:*?\"<>|".contains(ch))
        && path.split('/').all(|part| {
            let name = part.to_lowercase();
            let stem = name.split('.').next().unwrap_or("");
            !part.is_empty()
                && !matches!(part, "." | "..")
                && !part.ends_with([' ', '.'])
                && !matches!(
                    name.as_str(),
                    ".git"
                        | ".ssh"
                        | ".aws"
                        | ".docker"
                        | ".npmrc"
                        | ".pypirc"
                        | ".netrc"
                        | "secrets"
                        | "credentials"
                        | "id_rsa"
                        | "id_ed25519"
                        | "node_modules"
                )
                && !name.starts_with(".env")
                && ![".pem", ".key", ".p12", ".pfx", ".sqlite", ".db"]
                    .iter()
                    .any(|ext| name.ends_with(ext))
                && !matches!(stem, "con" | "prn" | "aux" | "nul")
                && !((stem.starts_with("com") || stem.starts_with("lpt"))
                    && stem.len() == 4
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        })
}

fn validate_paths(files: &[File]) -> Result<()> {
    if files.is_empty() || files.len() > MAX_FILES {
        return Err("EXECUTION_SNAPSHOT_LIMIT");
    }
    let mut names = BTreeMap::new();
    let mut previous = None;
    let mut total = 0usize;
    for file in files {
        if !source_path(&file.path) || !matches!(file.mode.as_str(), "100644" | "100755") {
            return Err("EXECUTION_SNAPSHOT_PATH");
        }
        if !las_protocol::lasp::object_id(&file.blob) {
            return Err("EXECUTION_SNAPSHOT_FORMAT");
        }
        if previous.is_some_and(|path: &str| path >= file.path.as_str()) {
            return Err("EXECUTION_SNAPSHOT_PATH");
        }
        previous = Some(file.path.as_str());
        let mut prefix = String::new();
        for part in file.path.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let key = prefix.to_lowercase();
            if names
                .insert(key, prefix.clone())
                .is_some_and(|original| original != prefix)
            {
                return Err("EXECUTION_SNAPSHOT_PATH");
            }
        }
        total = total
            .checked_add(file.size)
            .ok_or("EXECUTION_SNAPSHOT_LIMIT")?;
        if file.size > MAX_FILE || total > MAX_TOTAL {
            return Err("EXECUTION_SNAPSHOT_LIMIT");
        }
    }
    // Exact-file prefixes are not directories, even on case-insensitive filesystems.
    let file_paths = files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    for file in files {
        let mut prefix = file.path.as_str();
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            if file_paths.contains(parent) {
                return Err("EXECUTION_SNAPSHOT_PATH");
            }
            prefix = parent;
        }
    }
    Ok(())
}

fn parse_tree(bytes: &[u8], sha_len: usize) -> Result<Vec<File>> {
    let mut files = Vec::new();
    for line in bytes
        .split(|byte| *byte == 0)
        .filter(|line| !line.is_empty())
    {
        let line = std::str::from_utf8(line).map_err(|_| "EXECUTION_SNAPSHOT_PATH")?;
        let (meta, path) = line.split_once('\t').ok_or("EXECUTION_SNAPSHOT_FORMAT")?;
        let fields = meta.split_ascii_whitespace().collect::<Vec<_>>();
        let [mode, "blob", blob, size] = fields.as_slice() else {
            return Err("EXECUTION_SNAPSHOT_PATH");
        };
        if blob.len() != sha_len {
            return Err("EXECUTION_SNAPSHOT_FORMAT");
        }
        files.push(File {
            path: path.into(),
            mode: (*mode).into(),
            blob: (*blob).into(),
            size: size.parse().map_err(|_| "EXECUTION_SNAPSHOT_FORMAT")?,
            sha256: String::new(),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    validate_paths(&files)?;
    Ok(files)
}

fn parse_blobs<'a>(files: &[File], mut bytes: &'a [u8]) -> Result<Vec<&'a [u8]>> {
    let mut blobs = Vec::with_capacity(files.len());
    for file in files {
        let end = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or("EXECUTION_SNAPSHOT_FORMAT")?;
        let header = std::str::from_utf8(&bytes[..end]).map_err(|_| "EXECUTION_SNAPSHOT_FORMAT")?;
        if header != format!("{} blob {}", file.blob, file.size) {
            return Err("EXECUTION_SNAPSHOT_FORMAT");
        }
        bytes = &bytes[end + 1..];
        if bytes.len() <= file.size || bytes[file.size] != b'\n' {
            return Err("EXECUTION_SNAPSHOT_FORMAT");
        }
        let content = &bytes[..file.size];
        if content
            .windows(b"PRIVATE KEY-----".len())
            .any(|part| part == b"PRIVATE KEY-----")
        {
            return Err("EXECUTION_SNAPSHOT_SECRET");
        }
        blobs.push(content);
        bytes = &bytes[file.size + 1..];
    }
    if !bytes.is_empty() {
        return Err("EXECUTION_SNAPSHOT_FORMAT");
    }
    Ok(blobs)
}

fn manifest_digest(manifest: &Manifest) -> Result<String> {
    Ok(digest(
        &serde_json::to_vec(&(
            &manifest.commit,
            &manifest.tree,
            &manifest.files,
            manifest.bytes,
        ))
        .map_err(|_| "EXECUTION_STATE")?,
    ))
}

pub(super) async fn prepare(repo: &Path, commit: &str, destination: &Path) -> Result<Snapshot> {
    if !las_protocol::lasp::object_id(commit) {
        return Err("EXECUTION_CANDIDATE");
    }
    let tree = git::value(
        repo,
        &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
    )
    .await?;
    if !las_protocol::lasp::object_id(&tree) || tree.len() != commit.len() {
        return Err("EXECUTION_SNAPSHOT_FORMAT");
    }
    let (listing, code) = git::run_bytes(
        repo,
        &["ls-tree", "-r", "--full-tree", "-l", "-z", &tree],
        None,
        1024 * 1024,
    )
    .await?;
    if code != 0 {
        return Err("EXECUTION_SNAPSHOT_FORMAT");
    }
    let mut files = parse_tree(&listing, commit.len())?;
    let requests = files
        .iter()
        .map(|file| format!("{}\n", file.blob))
        .collect::<String>();
    let total = files.iter().map(|file| file.size).sum::<usize>();
    let (objects, code) = git::run_bytes(
        repo,
        &["cat-file", "--batch"],
        Some(requests.as_bytes()),
        total + MAX_FILES * 100,
    )
    .await?;
    if code != 0 {
        return Err("EXECUTION_SNAPSHOT_FORMAT");
    }
    let blobs = parse_blobs(&files, &objects)?;
    let package_index = files
        .iter()
        .position(|file| file.path == "package.json")
        .ok_or("EXECUTION_NODE_PACKAGE")?;
    if !files.iter().any(|file| file.path == "package-lock.json")
        || blobs[package_index].len() > 65536
    {
        return Err("EXECUTION_NODE_PACKAGE");
    }
    let package =
        serde_json::from_slice(blobs[package_index]).map_err(|_| "EXECUTION_NODE_PACKAGE")?;
    fs::create_dir(destination)
        .await
        .map_err(|_| "EXECUTION_STATE")?;
    for (index, (file, blob)) in files.iter_mut().zip(blobs).enumerate() {
        file.sha256 = digest(blob);
        fs::write(destination.join(format!("{index:04}.blob")), blob)
            .await
            .map_err(|_| "EXECUTION_STATE")?;
    }
    let mut manifest = Manifest {
        commit: commit.into(),
        tree,
        files,
        bytes: total,
        digest: String::new(),
    };
    manifest.digest = manifest_digest(&manifest)?;
    Ok(Snapshot { manifest, package })
}

pub(super) async fn verify(root: &Path, manifest: &Manifest) -> Result<()> {
    validate_paths(&manifest.files)?;
    if !las_protocol::lasp::object_id(&manifest.commit)
        || !las_protocol::lasp::object_id(&manifest.tree)
        || manifest.commit.len() != manifest.tree.len()
        || manifest.files.iter().any(|file| {
            file.blob.len() != manifest.commit.len()
                || file.sha256.len() != 64
                || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        || manifest.digest != manifest_digest(manifest)?
        || manifest.bytes != manifest.files.iter().map(|file| file.size).sum::<usize>()
    {
        return Err("EXECUTION_PLAN_CORRUPT");
    }
    for (index, file) in manifest.files.iter().enumerate() {
        checked_blob(root, index, file).await?;
    }
    Ok(())
}

async fn checked_blob(root: &Path, index: usize, file: &File) -> Result<Vec<u8>> {
    let path = root.join(format!("{index:04}.blob"));
    let meta = fs::symlink_metadata(&path)
        .await
        .map_err(|_| "EXECUTION_PLAN_CORRUPT")?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != file.size as u64 {
        return Err("EXECUTION_PLAN_CORRUPT");
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .await
        .map_err(|_| "EXECUTION_PLAN_CORRUPT")?
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "EXECUTION_PLAN_CORRUPT")?;
    if bytes.len() != file.size || digest(&bytes) != file.sha256 {
        return Err("EXECUTION_PLAN_CORRUPT");
    }
    Ok(bytes)
}

// The caller loaded and validated this manifest. Check the exact bytes again as
// they enter the bounded frame that will be sent to every fresh container.
pub(super) async fn payload(root: &Path, manifest: &Manifest) -> Result<Vec<u8>> {
    let mut frame = serde_json::to_vec(&manifest.files).map_err(|_| "EXECUTION_SNAPSHOT_FORMAT")?;
    if frame.len() > 1024 * 1024 {
        return Err("EXECUTION_SNAPSHOT_LIMIT");
    }
    frame.reserve(manifest.bytes + 1);
    frame.push(b'\n');
    for (index, file) in manifest.files.iter().enumerate() {
        frame.extend(checked_blob(root, index, file).await?);
    }
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn git_ok(root: &Path, args: &[&str]) -> String {
        let (value, code) = git::run(root, args).await.unwrap();
        assert_eq!(code, 0, "{args:?}");
        value.trim().to_owned()
    }

    async fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git_ok(dir.path(), &["init", "-q", "--template=", "-b", "main"]).await;
        git_ok(dir.path(), &["config", "core.autocrlf", "false"]).await;
        fs::write(
            dir.path().join("package.json"),
            br#"{"scripts":{"test":"node test.js","build":"node build.js"}}"#,
        )
        .await
        .unwrap();
        fs::write(
            dir.path().join("package-lock.json"),
            b"{\"lockfileVersion\":3}",
        )
        .await
        .unwrap();
        fs::write(dir.path().join("test.js"), b"process.exit(0);\n")
            .await
            .unwrap();
        dir
    }

    async fn commit(root: &Path) -> String {
        git_ok(root, &["add", "--all"]).await;
        git_ok(
            root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "snapshot fixture",
            ],
        )
        .await;
        git_ok(root, &["rev-parse", "HEAD"]).await
    }

    #[tokio::test]
    async fn snapshots_committed_bytes_including_binary_and_export_ignored_files() {
        let repo = fixture().await;
        fs::write(repo.path().join("payload.bin"), [0, 255, 128, 10, 0])
            .await
            .unwrap();
        fs::write(
            repo.path().join(".gitattributes"),
            "payload.bin export-ignore\n*.txt export-subst\n",
        )
        .await
        .unwrap();
        fs::write(repo.path().join("revision.txt"), "$Format:%H$\n")
            .await
            .unwrap();
        git_ok(repo.path(), &["add", "--all"]).await;
        git_ok(repo.path(), &["update-index", "--chmod=+x", "test.js"]).await;
        let sha = commit(repo.path()).await;
        fs::write(repo.path().join("test.js"), "uncommitted host work\n")
            .await
            .unwrap();
        fs::write(
            repo.path().join(".env"),
            "UNTRACKED_SECRET=keep outside snapshot",
        )
        .await
        .unwrap();
        let storage = tempfile::tempdir().unwrap();
        let output = storage.path().join("blobs");
        let snapshot = prepare(repo.path(), &sha, &output).await.unwrap();
        verify(&output, &snapshot.manifest).await.unwrap();
        assert_eq!(
            snapshot
                .manifest
                .files
                .iter()
                .find(|file| file.path == "test.js")
                .unwrap()
                .mode,
            "100755"
        );
        for (name, bytes) in [
            ("payload.bin", vec![0, 255, 128, 10, 0]),
            ("revision.txt", b"$Format:%H$\n".to_vec()),
            ("test.js", b"process.exit(0);\n".to_vec()),
        ] {
            let index = snapshot
                .manifest
                .files
                .iter()
                .position(|file| file.path == name)
                .unwrap();
            assert_eq!(
                fs::read(output.join(format!("{index:04}.blob")))
                    .await
                    .unwrap(),
                bytes
            );
        }
        assert!(!snapshot
            .manifest
            .files
            .iter()
            .any(|file| file.path == ".env"));
        assert_eq!(
            fs::read_to_string(repo.path().join("test.js"))
                .await
                .unwrap(),
            "uncommitted host work\n"
        );
        let second = prepare(repo.path(), &sha, &storage.path().join("second"))
            .await
            .unwrap();
        assert_eq!(snapshot.manifest, second.manifest);
        fs::write(output.join("0000.blob"), "tampered")
            .await
            .unwrap();
        assert!(verify(&output, &snapshot.manifest).await.is_err());
    }

    #[tokio::test]
    async fn rejects_symlinks_known_secret_names_and_private_key_marker_without_copying() {
        let repo = fixture().await;
        let initial = commit(repo.path()).await;
        let blob = git_ok(repo.path(), &["rev-parse", "HEAD:test.js"]).await;
        git_ok(
            repo.path(),
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{blob},linked"),
            ],
        )
        .await;
        git_ok(
            repo.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "link",
            ],
        )
        .await;
        let linked = git_ok(repo.path(), &["rev-parse", "HEAD"]).await;
        let storage = tempfile::tempdir().unwrap();
        assert!(matches!(
            prepare(repo.path(), &linked, &storage.path().join("symlink")).await,
            Err("EXECUTION_SNAPSHOT_PATH")
        ));
        // Operate only in this test-owned repo: restore its index to the initial tree.
        git_ok(repo.path(), &["read-tree", &initial]).await;
        fs::write(repo.path().join(".env.local"), "do not copy")
            .await
            .unwrap();
        let secret = commit(repo.path()).await;
        assert!(matches!(
            prepare(repo.path(), &secret, &storage.path().join("secret-name")).await,
            Err("EXECUTION_SNAPSHOT_PATH")
        ));
        fs::remove_file(repo.path().join(".env.local"))
            .await
            .unwrap();
        fs::write(
            repo.path().join("note.txt"),
            "-----BEGIN PRIVATE KEY-----\nfixture only\n-----END PRIVATE KEY-----",
        )
        .await
        .unwrap();
        let key = commit(repo.path()).await;
        assert!(matches!(
            prepare(repo.path(), &key, &storage.path().join("key")).await,
            Err("EXECUTION_SNAPSHOT_SECRET")
        ));
        assert!(!storage.path().join("key").exists());
    }

    #[test]
    fn validates_paths_modes_case_collisions_and_byte_limits() {
        let file = |path: &str| File {
            path: path.into(),
            mode: "100644".into(),
            blob: "a".repeat(40),
            size: 0,
            sha256: digest(b""),
        };
        for path in [
            "../escape",
            "/absolute",
            "C:/escape",
            "dir\\escape",
            ".git/config",
            ".npmrc",
            ".env.example",
            "secrets/value",
            "a/b. ",
            "CON.txt",
            "file:key",
        ] {
            assert!(validate_paths(&[file(path)]).is_err(), "{path}");
        }
        assert!(validate_paths(&[file("File.txt"), file("file.txt")]).is_err());
        assert!(validate_paths(&[file("Dir/a"), file("dir/b")]).is_err());
        assert!(validate_paths(&[file("a"), file("a-other"), file("a/x")]).is_err());
        let mut huge = file("huge");
        huge.size = MAX_FILE + 1;
        assert!(validate_paths(&[huge]).is_err());
        let mut module = file("module");
        module.mode = "160000".into();
        assert!(validate_paths(&[module]).is_err());
    }

    #[test]
    fn rejects_truncated_mismatched_or_excess_batch_output() {
        let file = File {
            path: "a".into(),
            mode: "100644".into(),
            blob: "a".repeat(40),
            size: 3,
            sha256: String::new(),
        };
        let valid = format!("{} blob 3\nabc\n", file.blob).into_bytes();
        assert_eq!(
            parse_blobs(std::slice::from_ref(&file), &valid).unwrap(),
            [b"abc".as_slice()]
        );
        assert!(parse_blobs(std::slice::from_ref(&file), &valid[..valid.len() - 1]).is_err());
        let mut extra = valid.clone();
        extra.push(b'x');
        assert!(parse_blobs(std::slice::from_ref(&file), &extra).is_err());
        let wrong = String::from_utf8(valid)
            .unwrap()
            .replace("blob 3", "blob 4");
        assert!(parse_blobs(&[file], wrong.as_bytes()).is_err());
    }
}
