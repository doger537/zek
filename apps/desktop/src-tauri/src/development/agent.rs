use super::git::hidden;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tauri::ipc::Channel;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::oneshot,
};
use zeroize::Zeroizing;

const MAX_EVENT: usize = 384 * 1024;
const MAX_RUN: usize = 4 * 1024 * 1024;

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Activity { label: String },
    Text { text: String },
    Finished { status: &'static str },
}

pub fn executable() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let package =
            PathBuf::from(appdata).join("npm/node_modules/@opencode/cli/bin/opencode.exe");
        if package.is_file() {
            return Some(package);
        }
    }
    let name = if cfg!(windows) {
        "opencode.exe"
    } else {
        "opencode"
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(name))
        .find(|path| path.is_file())
}

pub async fn version() -> Result<String, &'static str> {
    let path = executable().ok_or("OPENCODE_MISSING")?;
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        hidden(path).arg("--version").stdin(Stdio::null()).output(),
    )
    .await
    .map_err(|_| "OPENCODE_MISSING")?
    .map_err(|_| "OPENCODE_MISSING")?;
    let text = String::from_utf8(result.stdout).map_err(|_| "OPENCODE_VERSION")?;
    let version = text
        .trim()
        .strip_prefix("opencode v")
        .ok_or("OPENCODE_VERSION")?;
    let numbers: Vec<u32> = version
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .map_err(|_| "OPENCODE_VERSION")?;
    if !result.status.success() || !matches!(numbers.as_slice(), [2, minor, _] if *minor >= 6) {
        return Err("OPENCODE_VERSION");
    }
    Ok(version.into())
}

pub struct Model {
    name: String,
    config: Value,
}

impl Model {
    pub fn new(name: String, base: Option<&str>) -> Result<Self, &'static str> {
        let (provider, model) = name.split_once('/').ok_or("INVALID_MODEL")?;
        if name.len() > 160
            || model.is_empty()
            || !model
                .bytes()
                .all(|value| value.is_ascii_alphanumeric() || b"-._:/".contains(&value))
        {
            return Err("INVALID_MODEL");
        }
        let settings = match provider {
            "openai" => {
                json!({"settings":{"apiKey":"{env:STUDIO_RUN_API_KEY}","baseURL":"https://api.openai.com/v1"}})
            }
            "anthropic" => {
                json!({"settings":{"apiKey":"{env:STUDIO_RUN_API_KEY}","baseURL":"https://api.anthropic.com/v1"}})
            }
            "google" => {
                json!({"settings":{"apiKey":"{env:STUDIO_RUN_API_KEY}","baseURL":"https://generativelanguage.googleapis.com/v1beta"}})
            }
            "deepseek" => {
                json!({"settings":{"apiKey":"{env:STUDIO_RUN_API_KEY}","baseURL":"https://api.deepseek.com/v1"}})
            }
            "studio" => {
                let url = url::Url::parse(base.ok_or("INVALID_PROVIDER_URL")?)
                    .map_err(|_| "INVALID_PROVIDER_URL")?;
                let loopback = matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                    || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback());
                if url.host().is_none()
                    || !(url.scheme() == "https" || url.scheme() == "http" && loopback)
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                    || url.as_str().len() > 512
                {
                    return Err("INVALID_PROVIDER_URL");
                }
                json!({"name":"Studio compatible", "env":["STUDIO_RUN_API_KEY"], "package":"@opencode/ai/providers/openai-compatible",
                    "settings":{"apiKey":"{env:STUDIO_RUN_API_KEY}","baseURL":url.as_str().trim_end_matches('/')},"models":{(model):{"name":model}}})
            }
            _ => return Err("INVALID_MODEL"),
        };
        let config = json!({
            "model":name, "share":"disabled", "formatter":false, "lsp":false,
            "providers":{(provider):settings},
            "agents":{"title":{"model":name},"summary":{"model":name},"compaction":{"model":name}},
            "permissions":[{"action":"*","resource":"*","effect":"deny"},{"action":"glob","resource":"*","effect":"allow"},{"action":"grep","resource":"*","effect":"allow"},{"action":"read","resource":"*","effect":"allow"},{"action":"edit","resource":"*","effect":"allow"}],
            "policies":[
                {"action":"provider.use","resource":"*","effect":"deny"},{"action":"provider.use","resource":provider,"effect":"allow"},
                {"action":"plugin.use","resource":"*","effect":"deny"},{"action":"mcp.use","resource":"*","effect":"deny"},{"action":"skill.use","resource":"*","effect":"deny"},
                {"action":"tool.use","resource":"shell:*","effect":"deny"},{"action":"tool.use","resource":"external_directory:*","effect":"deny"},
                {"action":"tool.use","resource":"execute:*","effect":"deny"},{"action":"tool.use","resource":"subagent:*","effect":"deny"},
                {"action":"tool.use","resource":"webfetch:*","effect":"deny"},{"action":"websearch.use","resource":"*","effect":"deny"},
                {"action":"tool.use","resource":"read:*.env*","effect":"deny"},{"action":"tool.use","resource":"edit:*.env*","effect":"deny"},
                {"action":"tool.use","resource":"read:*.pem","effect":"deny"},{"action":"tool.use","resource":"read:*.key","effect":"deny"},
                {"action":"tool.use","resource":"edit:.git*","effect":"deny"},{"action":"tool.use","resource":"edit:*.opencode*","effect":"deny"},
                {"action":"tool.use","resource":"edit:*opencode.json*","effect":"deny"}
            ]
        });
        Ok(Self { name, config })
    }
}

pub struct Run {
    pub root: PathBuf,
    pub state: PathBuf,
    pub model: Model,
    pub prompt: String,
    pub key: Zeroizing<String>,
    pub session: Option<String>,
    pub events: Channel<Event>,
    pub stop: oneshot::Receiver<()>,
}

fn valid_session(value: &str) -> bool {
    value.starts_with("ses_")
        && value.len() <= 100
        && value
            .bytes()
            .all(|value| value.is_ascii_alphanumeric() || value == b'_')
}

fn clean(value: &str, secret: &str, max: usize) -> String {
    let redacted = value.replace(secret, "[ключ скрыт]");
    redacted
        .chars()
        .filter(|character| !character.is_control() || *character == '\n' || *character == '\t')
        .take(max)
        .collect()
}

async fn execute(run: &mut Run) -> Result<(bool, Option<String>), &'static str> {
    let exe = executable().ok_or("OPENCODE_MISSING")?;
    version().await?;
    let mut command = hidden(exe);
    command
        .env_clear()
        .current_dir(&run.root)
        .args([
            "--standalone",
            "--log-level",
            "none",
            "run",
            "--format",
            "json",
            "--agent",
            "build",
            "--model",
            &run.model.name,
        ])
        .env("OPENCODE_CONFIG_CONTENT", run.model.config.to_string())
        .env("STUDIO_RUN_API_KEY", OsString::from(run.key.as_str()))
        .env("XDG_DATA_HOME", run.state.join("data"))
        .env("XDG_CONFIG_HOME", run.state.join("config"))
        .env("XDG_CACHE_HOME", run.state.join("cache"))
        .env("XDG_STATE_HOME", run.state.join("state"))
        .env("HOME", &run.state)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("USERPROFILE", &run.state)
        .env("TMP", &run.state)
        .env("TEMP", &run.state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "SystemDrive",
        "ProgramData",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(id) = &run.session {
        command.args(["--session", id]);
    }
    let mut child = command.spawn().map_err(|_| "OPENCODE_MISSING")?;
    drop(command);
    let mut input = child.stdin.take().ok_or("OPEN_CODE_FAILED")?;
    let stdout = child.stdout.take().ok_or("OPEN_CODE_FAILED")?;
    let mut reader = BufReader::new(stdout);
    let mut failed = false;
    let mut produced = false;
    let mut session = None;
    let job = async {
        input
            .write_all(run.prompt.as_bytes())
            .await
            .map_err(|_| "OPEN_CODE_FAILED")?;
        input.shutdown().await.map_err(|_| "OPEN_CODE_FAILED")?;
        drop(input);
        let mut total = 0;
        loop {
            use tokio::io::AsyncReadExt;
            let mut line = Vec::new();
            let count = (&mut reader)
                .take(MAX_EVENT as u64 + 1)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| "OPEN_CODE_FAILED")?;
            total += count;
            if count == 0 {
                break;
            }
            if count > MAX_EVENT || total > MAX_RUN {
                return Err("OUTPUT_LIMIT");
            }
            let Ok(value) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if let Some(id) = value["sessionID"].as_str().filter(|id| valid_session(id)) {
                session = Some(id.to_owned());
            }
            let event = match value["type"].as_str() {
                Some("text") => value["part"]["text"].as_str().map(|text| Event::Text {
                    text: clean(text, &run.key, 100_000),
                }),
                Some("tool_use") => {
                    let name = value["part"]["tool"].as_str().unwrap_or("tool");
                    let file = if matches!(name, "read" | "edit" | "write") {
                        value["part"]["state"]["input"]["path"]
                            .as_str()
                            .and_then(|path| Path::new(path).file_name())
                            .and_then(|part| part.to_str())
                    } else {
                        None
                    };
                    let label = format!(
                        "Инструмент · {}{}",
                        clean(name, &run.key, 64),
                        file.map_or_else(String::new, |file| format!(
                            " · {}",
                            clean(file, &run.key, 160)
                        ))
                    );
                    Some(Event::Activity { label })
                }
                Some("error") => {
                    failed = true;
                    Some(Event::Activity { label: "OpenCode сообщил об ошибке модели или доступа. Проверь идентификатор модели, ключ и локальные разрешения.".into() })
                }
                Some("retry") => Some(Event::Activity {
                    label: "OpenCode повторяет обращение к провайдеру".into(),
                }),
                _ => None,
            };
            if let Some(event) = event {
                produced = true;
                run.events.send(event).map_err(|_| "STOPPED")?;
            }
        }
        let status = child.wait().await.map_err(|_| "OPEN_CODE_FAILED")?;
        Ok((status.success() && produced && !failed, session))
    };
    tokio::select! {
        _ = &mut run.stop => Err("STOPPED"),
        result = tokio::time::timeout(Duration::from_secs(900), job) => result.map_err(|_| "RUN_TIMEOUT")?,
    }
}

pub async fn perform(mut run: Run) -> Option<String> {
    let _ = run.events.send(Event::Activity {
        label: "OpenCode · запуск локального сеанса".into(),
    });
    let (status, session) = match execute(&mut run).await {
        Ok((true, session)) => ("completed", session),
        Ok((false, session)) => ("failed", session),
        Err(error) => (error, None),
    };
    let _ = run.events.send(Event::Finished { status });
    session
}

pub fn protected_git_config(path: &Path) -> bool {
    path.ancestors().any(|directory| {
        directory.join("opencode.json").exists()
            || directory.join("opencode.jsonc").exists()
            || directory.join(".opencode").exists()
    })
}
