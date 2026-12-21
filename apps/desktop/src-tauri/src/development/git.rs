use serde::Serialize;
use std::{
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub(super) const MAX_TEXT: usize = 256 * 1024;

pub(super) fn hidden(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.kill_on_drop(true);
    command
}

pub(crate) async fn git(root: &Path, args: &[&str]) -> Result<(String, bool), &'static str> {
    let (output, status) = run(root, args).await?;
    Ok((output, status == 0))
}

pub(crate) async fn run(root: &Path, args: &[&str]) -> Result<(String, i32), &'static str> {
    run_input(root, args, None).await
}

pub(crate) async fn run_input(
    root: &Path,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<(String, i32), &'static str> {
    let path = std::env::var_os("PATH").ok_or("GIT_UNAVAILABLE")?;
    let file = if cfg!(windows) { "git.exe" } else { "git" };
    let program = std::env::split_paths(&path)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(file))
        .find(|path| path.is_file())
        .ok_or("GIT_UNAVAILABLE")?;
    let mut command = hidden(program);
    for (name, _) in std::env::vars_os().filter(|(name, _)| {
        name.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
    }) {
        command.env_remove(name);
    }
    command
        .current_dir(root)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.file.allow=always",
            "--no-pager",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|_| "GIT_UNAVAILABLE")?;
    let stdout = child.stdout.take().ok_or("GIT_UNAVAILABLE")?;
    let stdin = child.stdin.take();
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        let mut data = Vec::new();
        let read = async {
            stdout
                .take(MAX_TEXT as u64 + 1)
                .read_to_end(&mut data)
                .await
                .map_err(|_| "GIT_FAILED")?;
            Ok::<_, &'static str>(())
        };
        let write = async {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                stdin.write_all(input).await.map_err(|_| "GIT_FAILED")?;
                stdin.shutdown().await.map_err(|_| "GIT_FAILED")?;
            }
            Ok::<_, &'static str>(())
        };
        tokio::try_join!(read, write)?;
        if data.len() > MAX_TEXT {
            return Err("GIT_LIMIT");
        }
        let status = child.wait().await.map_err(|_| "GIT_FAILED")?;
        Ok((
            String::from_utf8_lossy(&data).into_owned(),
            status.code().unwrap_or(-1),
        ))
    })
    .await
    .map_err(|_| "GIT_TIMEOUT")??;
    Ok(result)
}

pub(crate) async fn value(root: &Path, args: &[&str]) -> Result<String, &'static str> {
    let (text, success) = git(root, args).await?;
    if success {
        Ok(text.trim_end_matches(['\r', '\n']).into())
    } else {
        Err("NOT_GIT_ROOT")
    }
}

#[derive(Clone, Serialize)]
pub struct Checkout {
    pub directory: PathBuf,
    pub branch: String,
    pub linked: bool,
}

pub async fn reject_process_filters(root: &Path) -> Result<(), &'static str> {
    let (filters, _) = git(
        root,
        &[
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            "^filter\\..*\\.(clean|smudge|process)$",
        ],
    )
    .await?;
    if !filters.is_empty() {
        return Err("GIT_FILTERS_UNSUPPORTED");
    }
    Ok(())
}

pub async fn inspect(directory: PathBuf) -> Result<Checkout, &'static str> {
    if !directory.is_absolute() {
        return Err("ABSOLUTE_PATH_REQUIRED");
    }
    let directory = tokio::fs::canonicalize(directory)
        .await
        .map_err(|_| "PATH_UNAVAILABLE")?;
    let top = value(&directory, &["rev-parse", "--show-toplevel"]).await?;
    if tokio::fs::canonicalize(top)
        .await
        .map_err(|_| "NOT_GIT_ROOT")?
        != directory
    {
        return Err("NOT_GIT_ROOT");
    }
    let git_dir = value(&directory, &["rev-parse", "--absolute-git-dir"]).await?;
    let common = value(
        &directory,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let linked = tokio::fs::canonicalize(git_dir)
        .await
        .map_err(|_| "NOT_GIT_ROOT")?
        != tokio::fs::canonicalize(common)
            .await
            .map_err(|_| "NOT_GIT_ROOT")?;
    let branch = value(&directory, &["branch", "--show-current"]).await?;
    Ok(Checkout {
        directory,
        branch,
        linked,
    })
}

pub(crate) fn viewable(path: &Path) -> bool {
    path.components().all(|component| match component {
        Component::Normal(part) => part.to_str().is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            !name.starts_with('.')
                && !name.ends_with([' ', '.'])
                && !name.contains(':')
                && !matches!(
                    name.as_str(),
                    "node_modules" | "target" | "secrets" | "credentials" | "id_rsa" | "id_ed25519"
                )
                && ![".pem", ".key", ".pfx", ".p12", ".sqlite"]
                    .iter()
                    .any(|extension| name.ends_with(extension))
        }),
        _ => false,
    })
}

pub async fn files(root: &Path) -> Result<Vec<String>, &'static str> {
    let result = value(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )
    .await?;
    let mut files: Vec<_> = result
        .split('\0')
        .filter(|name| !name.is_empty() && viewable(Path::new(name)))
        .take(800)
        .map(str::to_owned)
        .collect();
    files.sort_unstable();
    files.dedup();
    Ok(files)
}

pub async fn read(root: &Path, relative: &str) -> Result<String, &'static str> {
    let relative = Path::new(relative);
    if relative.as_os_str().is_empty() || !viewable(relative) {
        return Err("FILE_NOT_AVAILABLE");
    }
    let path = tokio::fs::canonicalize(root.join(relative))
        .await
        .map_err(|_| "FILE_NOT_AVAILABLE")?;
    if !path.starts_with(root)
        || !tokio::fs::metadata(&path)
            .await
            .map_err(|_| "FILE_NOT_AVAILABLE")?
            .is_file()
    {
        return Err("FILE_NOT_AVAILABLE");
    }
    let mut content = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|_| "FILE_NOT_AVAILABLE")?
        .take(MAX_TEXT as u64 + 1)
        .read_to_end(&mut content)
        .await
        .map_err(|_| "FILE_NOT_AVAILABLE")?;
    if content.len() > MAX_TEXT || content.contains(&0) {
        return Err("FILE_NOT_TEXT");
    }
    String::from_utf8(content).map_err(|_| "FILE_NOT_TEXT")
}

#[derive(Serialize)]
pub struct Diff {
    pub text: String,
    pub status: String,
    pub whitespace: String,
    pub contract: &'static str,
}

pub async fn changes(root: &Path) -> Result<Diff, &'static str> {
    reject_process_filters(root).await?;
    let text = value(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "HEAD",
            "--",
        ],
    )
    .await?;
    let status = value(
        root,
        &[
            "status",
            "--short",
            "--ignore-submodules=all",
            "--untracked-files=normal",
        ],
    )
    .await?;
    let (notice, passed) = git(
        root,
        &[
            "diff",
            "--check",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "HEAD",
            "--",
        ],
    )
    .await?;
    let whitespace = if passed {
        "Проверка пробелов Git: OK".into()
    } else if notice.trim().is_empty() {
        "Git не завершил проверку".into()
    } else {
        notice
    };
    let contract = match read(root, "contract.json").await {
        Ok(text) if serde_json::from_str::<serde_json::Value>(&text).is_ok() => {
            "contract.json: корректный JSON"
        }
        Ok(_) => "contract.json: ошибка синтаксиса JSON",
        Err(_) => "contract.json: отсутствует или недоступен",
    };
    Ok(Diff {
        text,
        status,
        whitespace,
        contract,
    })
}

pub(crate) async fn bridge_head(checkout: &Checkout) -> Result<String, &'static str> {
    use las_protocol::lasp;
    if !checkout.linked || !lasp::safe_branch(&checkout.branch) {
        return Err("LINKED_WORKTREE_REQUIRED");
    }
    let head = value(
        &checkout.directory,
        &["rev-parse", "--verify", "HEAD^{commit}"],
    )
    .await?;
    if !lasp::object_id(&head) {
        return Err("INVALID_GIT_METADATA");
    }
    Ok(head)
}

pub(crate) async fn bridge_diff(
    checkout: &Checkout,
    base: &str,
) -> Result<(String, Vec<String>, String), &'static str> {
    use las_protocol::lasp;
    if !lasp::object_id(base) {
        return Err("INVALID_GIT_METADATA");
    }
    let head = bridge_head(checkout).await?;
    if head.len() != base.len() || head.eq_ignore_ascii_case(base) {
        return Err("NO_COMMITTED_DIFF");
    }
    let root = &checkout.directory;
    reject_process_filters(root).await?;
    // A full object ID is required; -- keeps file names out of revision selection.
    let (_, is_ancestor) = git(root, &["merge-base", "--is-ancestor", base, &head]).await?;
    if !is_ancestor {
        return Err("INVALID_GIT_METADATA");
    }
    let names = value(
        root,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            base,
            &head,
            "--",
        ],
    )
    .await?;
    let files: Vec<_> = names.split_terminator('\0').map(str::to_owned).collect();
    if files.is_empty() {
        return Err("NO_COMMITTED_DIFF");
    }
    if files.len() > 1000
        || files.iter().any(|path| {
            !lasp::safe_path(path) || !viewable(Path::new(path)) || path.contains('\u{fffd}')
        })
    {
        return Err("GIT_PATH_RESTRICTED");
    }
    let (patch, succeeded) = git(
        root,
        &[
            "diff",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
            &head,
            "--",
        ],
    )
    .await?;
    if !succeeded || !patch.starts_with("diff --git ") {
        return Err("GIT_FAILED");
    }
    if patch.len() > lasp::PATCH_LIMIT
        || patch.contains('\u{fffd}')
        || patch
            .lines()
            .any(|line| line.starts_with("Binary files ") || line == "GIT binary patch")
    {
        return Err("GIT_LIMIT");
    }
    Ok((head, files, patch))
}
