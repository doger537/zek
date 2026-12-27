use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    time::timeout,
};
use uuid::Uuid;

use crate::{development::git, integration};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Depot {
    pub path: PathBuf,
    created: SystemTime,
}

impl Depot {
    pub(super) async fn open(path: &Path, application_data: &Path) -> Result<Self> {
        if !path.is_absolute() || !local_path(path) {
            return Err("PUBLICATION_DESTINATION");
        }
        let path = tokio::fs::canonicalize(path)
            .await
            .map_err(|_| "PUBLICATION_DESTINATION")?;
        let data = tokio::fs::canonicalize(application_data)
            .await
            .map_err(|_| "PUBLICATION_STATE")?;
        if !local_path(&path) || path.starts_with(data) {
            return Err("PUBLICATION_DESTINATION");
        }
        let root = git::value(&path, &["rev-parse", "--absolute-git-dir"])
            .await
            .map_err(|_| "PUBLICATION_DESTINATION")?;
        let common = git::value(
            &path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await
        .map_err(|_| "PUBLICATION_DESTINATION")?;
        if tokio::fs::canonicalize(root)
            .await
            .map_err(|_| "PUBLICATION_DESTINATION")?
            != path
            || tokio::fs::canonicalize(common)
                .await
                .map_err(|_| "PUBLICATION_DESTINATION")?
                != path
            || git::value(&path, &["rev-parse", "--is-bare-repository"]).await? != "true"
        {
            return Err("PUBLICATION_DESTINATION");
        }
        let worktrees = git::value(&path, &["worktree", "list", "--porcelain", "-z"]).await?;
        let entries = worktrees
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .collect::<Vec<_>>();
        if !matches!(entries.as_slice(), [root, "bare"] if root.starts_with("worktree ")) {
            return Err("PUBLICATION_WORKTREES");
        }
        let created = tokio::fs::metadata(&path)
            .await
            .and_then(|meta| meta.created())
            .map_err(|_| "PUBLICATION_DESTINATION")?;
        Ok(Self { path, created })
    }

    pub(super) async fn recheck(&self, application_data: &Path) -> Result<()> {
        if Self::open(&self.path, application_data).await? != *self {
            return Err("PUBLICATION_DESTINATION_CHANGED");
        }
        Ok(())
    }

    pub(super) async fn tip(&self, reference: &str) -> Result<Option<String>> {
        match git::run(&self.path, &["symbolic-ref", "-q", reference])
            .await?
            .1
        {
            0 => return Err("PUBLICATION_SYMBOLIC_REF"),
            1 => (),
            _ => return Err("PUBLICATION_REF"),
        }
        let (value, code) = git::run(
            &self.path,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                reference,
            ],
        )
        .await?;
        let sha = value.trim();
        match code {
            0 if las_protocol::lasp::object_id(sha) => Ok(Some(sha.to_owned())),
            1 if sha.is_empty() => Ok(None),
            _ => Err("PUBLICATION_REF"),
        }
    }

    pub(super) async fn import(&self, source: &Path, sha: &str) -> Result<()> {
        let url = url::Url::from_directory_path(source).map_err(|_| "PUBLICATION_IMPORT")?;
        let (_, code) = git::run(
            &self.path,
            &[
                "-c",
                "fetch.writeCommitGraph=false",
                "fetch",
                "--no-prune",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
                "--no-write-fetch-head",
                "--refmap=",
                "--",
                url.as_str(),
                integration::CANDIDATE,
            ],
        )
        .await?;
        if code != 0 || git::value(&self.path, &["cat-file", "-t", sha]).await? != "commit" {
            return Err("PUBLICATION_IMPORT");
        }
        Ok(())
    }

    pub(super) async fn logged(&self, reference: &str, sha: &str, message: &str) -> Result<bool> {
        match git::run(&self.path, &["reflog", "exists", reference])
            .await?
            .1
        {
            0 => (),
            1 => return Ok(false),
            _ => return Err("PUBLICATION_REF"),
        }
        let log = git::value(
            &self.path,
            &[
                "reflog",
                "show",
                "--no-color",
                "-n512",
                "--format=%H%x00%gs",
                reference,
            ],
        )
        .await?;
        Ok(log
            .lines()
            .any(|line| line.split_once('\0') == Some((sha, message))))
    }
}

fn local_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        path.is_absolute()
    }
}

pub(super) fn reference(branch: &str) -> Result<String> {
    if !integration::valid_branch(branch) {
        return Err("PUBLICATION_REF");
    }
    Ok(format!("refs/heads/{branch}"))
}

pub(super) fn message(id: Uuid, old: &str) -> String {
    format!("Local AI Studio publish {id} from {old}")
}

pub(super) struct RefTransaction {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl RefTransaction {
    pub(super) async fn prepare(
        depot: &Depot,
        reference: &str,
        expected: &str,
        update: Option<(&str, &str)>,
    ) -> Result<Self> {
        let branch = reference
            .strip_prefix("refs/heads/")
            .ok_or("PUBLICATION_REF")?;
        if !integration::valid_branch(branch) || !las_protocol::lasp::object_id(expected) {
            return Err("PUBLICATION_REF");
        }
        let (args, edit) = match update {
            Some((sha, reason))
                if las_protocol::lasp::object_id(sha) && sha.len() == expected.len() =>
            {
                (
                    vec!["--create-reflog", "-m", reason],
                    format!("update {reference} {sha} {expected}"),
                )
            }
            Some(_) => return Err("PUBLICATION_REF"),
            None => (vec![], format!("verify {reference} {expected}")),
        };
        let mut argv = vec![
            "-c",
            "user.name=Local AI Studio",
            "-c",
            "user.email=studio@localhost",
            "-c",
            "core.fsync=committed",
            "update-ref",
            "--stdin",
        ];
        argv.extend(args);
        let mut child = git::command(&depot.path, &argv, true)?
            .spawn()
            .map_err(|_| "GIT_UNAVAILABLE")?;
        let input = child.stdin.take().ok_or("GIT_FAILED")?;
        let output = BufReader::new(child.stdout.take().ok_or("GIT_FAILED")?);
        let mut transaction = Self {
            child,
            input,
            output,
        };
        let sent = timeout(Duration::from_secs(8), async {
            transaction
                .write(&format!("start\noption no-deref\n{edit}\nprepare\n"))
                .await?;
            transaction.ack("start: ok").await?;
            transaction.ack("prepare: ok").await
        })
        .await
        .unwrap_or(Err("GIT_TIMEOUT"));
        if let Err(code) = sent {
            transaction.release(false).await;
            return Err(code);
        }
        Ok(transaction)
    }

    async fn write(&mut self, text: &str) -> Result<()> {
        self.input
            .write_all(text.as_bytes())
            .await
            .map_err(|_| "PUBLICATION_REF_TRANSACTION")?;
        self.input
            .flush()
            .await
            .map_err(|_| "PUBLICATION_REF_TRANSACTION")
    }

    async fn ack(&mut self, expected: &str) -> Result<()> {
        let mut line = String::new();
        (&mut self.output)
            .take(80)
            .read_line(&mut line)
            .await
            .map_err(|_| "PUBLICATION_REF_TRANSACTION")?;
        if line.trim_end_matches(['\r', '\n']) != expected {
            return Err("PUBLICATION_REF_TRANSACTION");
        }
        Ok(())
    }

    pub(super) async fn abort(self) {
        self.release(true).await;
    }

    async fn release(mut self, prepared: bool) {
        if prepared {
            let _ = timeout(Duration::from_secs(2), self.write("abort\n")).await;
        }
        drop(self.input);
        if timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }

    pub(super) async fn commit(mut self) -> Result<()> {
        let outcome = timeout(Duration::from_secs(8), async {
            self.write("commit\n").await?;
            self.ack("commit: ok").await
        })
        .await
        .unwrap_or(Err("GIT_TIMEOUT"));
        drop(self.input);
        let status = timeout(Duration::from_secs(2), self.child.wait()).await;
        if status.as_ref().is_err() {
            let _ = self.child.kill().await;
        }
        outcome?;
        if !matches!(status, Ok(Ok(exit)) if exit.success()) {
            return Err("PUBLICATION_REF_TRANSACTION");
        }
        Ok(())
    }
}
