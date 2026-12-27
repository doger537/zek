use std::{path::PathBuf, process::Stdio, time::Duration};

use serde::Serialize;
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::watch,
};
use uuid::Uuid;

use super::plans::Step;

pub(super) type Result<T> = std::result::Result<T, &'static str>;
const HOST: &str = "npipe:////./pipe/dockerDesktopLinuxEngine";
const LABEL: &str = "studio.localai.execution-probe";
const RUN_LABEL: &str = "studio.localai.execution-run";
const SCRIPT: &str = concat!(include_str!("probe.js"), "\ncheckIsolation({ memory: 268435456, pids: 64, workNoexec: true }).then((results) => { console.log(JSON.stringify(results)); process.exitCode = results.every((result) => result.passed) ? 0 : 1; });");
const RUN_SCRIPT: &str = concat!(include_str!("probe.js"), include_str!("run-node.js"));
const TMPFS: &str = "rw,noexec,nosuid,nodev,size=33554432,mode=1777";
pub(super) const LOG_LIMIT: usize = 32 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Container {
    pub id: Uuid,
    pub step: Option<Step>,
}

impl Container {
    fn name(self) -> String {
        match self.step {
            None => format!("las-isolation-probe-{}", self.id),
            Some(step) => format!("las-node-{}-{}", step.name(), self.id),
        }
    }

    fn label(self) -> &'static str {
        if self.step.is_some() {
            RUN_LABEL
        } else {
            LABEL
        }
    }

    fn limits(self) -> (u64, u64, &'static str, &'static str) {
        if self.step.is_some() {
            (
                1073741824,
                128,
                "rw,exec,nosuid,nodev,size=536870912,mode=1777",
                "rw,noexec,nosuid,nodev,size=67108864,mode=1777",
            )
        } else {
            (268435456, 64, TMPFS, TMPFS)
        }
    }

    fn entry_args(self) -> Vec<&'static str> {
        match self.step {
            None => vec!["-e", SCRIPT],
            Some(step) => vec!["-e", RUN_SCRIPT, step.name()],
        }
    }
}

pub(super) struct Docker {
    executable: PathBuf,
    config: tempfile::TempDir,
}

#[derive(Serialize)]
pub struct Environment {
    pub state: &'static str,
    pub engine_version: Option<String>,
    pub project_execution_enabled: bool,
}

fn installed() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let mut paths = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        paths.push(PathBuf::from(local).join("Programs/DockerDesktop/resources/bin/docker.exe"));
    }
    paths.push(PathBuf::from(
        "C:/Program Files/Docker/Docker/resources/bin/docker.exe",
    ));
    paths.into_iter().find(|path| path.is_file())
}

pub(super) fn image_id(image: &str) -> bool {
    image.strip_prefix("sha256:").is_some_and(|id| {
        id.len() == 64
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn container_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn empty(value: &Value) -> bool {
    value.is_null()
        || value.as_array().is_some_and(Vec::is_empty)
        || value.as_object().is_some_and(serde_json::Map::is_empty)
}

fn safe_env(value: &Value, container: bool) -> bool {
    value.as_array().is_some_and(|items| {
        items.iter().all(|item| {
            item.as_str()
                .and_then(|entry| entry.split_once('='))
                .is_some_and(|(key, value)| {
                    let standard = matches!(key, "PATH" | "NODE_VERSION" | "YARN_VERSION" | "LANG");
                    (standard || container && matches!(key, "HOME" | "HOSTNAME"))
                        && value.len() <= 2048
                        && !value.chars().any(char::is_control)
                })
        })
    })
}

fn image_policy(value: &Value, image: &str) -> Result<()> {
    if value["Id"] != image
        || value["Os"] != "linux"
        || value["Architecture"] != "amd64"
        || !empty(&value["Config"]["Volumes"])
        || !safe_env(&value["Config"]["Env"], false)
    {
        return Err("EXECUTION_IMAGE_POLICY");
    }
    Ok(())
}

fn create_args(spec: Container, image: &str) -> Vec<String> {
    let (memory, pids, work, tmp) = spec.limits();
    let mut args = [
        "container",
        "create",
        "--name",
        &spec.name(),
        "--label",
        &format!("{}={}", spec.label(), spec.id),
        "--pull=never",
        "--platform=linux/amd64",
        "--runtime=runc",
        "--network=none",
        "--ipc=none",
        "--cgroupns=private",
        "--read-only",
        "--user=65534:65534",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges=true",
        "--security-opt=seccomp=builtin",
        "--cpus=1",
        &format!("--memory={memory}"),
        &format!("--memory-swap={memory}"),
        &format!("--pids-limit={pids}"),
        "--ulimit=nofile=256:256",
        "--ulimit=core=0:0",
        "--tmpfs",
        &format!("/work:{work}"),
        "--tmpfs",
        &format!("/tmp:{tmp}"),
        "--workdir=/work",
        "--env=HOME=/work",
        "--no-healthcheck",
        "--restart=no",
        "--log-driver=local",
        "--log-opt=max-size=1m",
        "--log-opt=max-file=1",
        "--log-opt=compress=false",
        "--entrypoint=/usr/local/bin/node",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    if spec.step.is_some() {
        args.push("--interactive".into());
    }
    args.push(image.to_owned());
    args.extend(spec.entry_args().into_iter().map(str::to_owned));
    args
}

fn owned(value: &Value, spec: Container) -> bool {
    value["Name"].as_str() == Some(format!("/{}", spec.name()).as_str())
        && value["Config"]["Labels"][spec.label()].as_str() == Some(spec.id.to_string().as_str())
        && value["Id"].as_str().is_some_and(container_id)
}

fn container_policy(value: &Value, spec: Container, image: &str) -> Result<()> {
    let (memory, pids, work, tmp) = spec.limits();
    let host = &value["HostConfig"];
    let config = &value["Config"];
    let tmpfs = host["Tmpfs"]
        .as_object()
        .ok_or("EXECUTION_CONTAINER_POLICY")?;
    let cap_drop = host["CapDrop"]
        .as_array()
        .ok_or("EXECUTION_CONTAINER_POLICY")?;
    let security = host["SecurityOpt"]
        .as_array()
        .ok_or("EXECUTION_CONTAINER_POLICY")?;
    let approved_security = security.len() == 2
        && security.iter().any(|item| {
            matches!(
                item.as_str(),
                Some("no-new-privileges=true" | "no-new-privileges")
            )
        })
        && security.iter().any(|item| item == "seccomp=builtin");
    let mounts = value["Mounts"]
        .as_array()
        .ok_or("EXECUTION_CONTAINER_POLICY")?;
    if !owned(value, spec)
        || value["Image"] != image
        || config["Image"] != image
        || config["User"] != "65534:65534"
        || config["WorkingDir"] != "/work"
        || config["Entrypoint"] != serde_json::json!(["/usr/local/bin/node"])
        || config["Cmd"] != serde_json::json!(spec.entry_args())
        || config["OpenStdin"] != spec.step.is_some()
        || config["Tty"] != false
        || !safe_env(&config["Env"], true)
        || !empty(&config["Volumes"])
        || !empty(&config["ExposedPorts"])
        || config["Healthcheck"]["Test"] != serde_json::json!(["NONE"])
        || host["NetworkMode"] != "none"
        || host["IpcMode"] != "none"
        || host["CgroupnsMode"] != "private"
        || host["ReadonlyRootfs"] != true
        || host["Privileged"] != false
        || host["Runtime"] != "runc"
        || host["Memory"].as_u64() != Some(memory)
        || host["MemorySwap"].as_u64() != Some(memory)
        || host["NanoCpus"].as_u64() != Some(1_000_000_000)
        || host["PidsLimit"].as_u64() != Some(pids)
        || !host["Ulimits"].as_array().is_some_and(|limits| {
            limits.len() == 2
                && limits.iter().any(|limit| {
                    limit == &serde_json::json!({"Name":"nofile","Soft":256,"Hard":256})
                })
                && limits
                    .iter()
                    .any(|limit| limit == &serde_json::json!({"Name":"core","Soft":0,"Hard":0}))
        })
        || cap_drop.len() != 1
        || cap_drop[0] != "ALL"
        || !approved_security
        || !empty(&host["CapAdd"])
        || !empty(&host["Binds"])
        || !empty(&host["Mounts"])
        || !empty(&host["Devices"])
        || !empty(&host["DeviceRequests"])
        || !empty(&host["VolumesFrom"])
        || !empty(&host["PortBindings"])
        || host["PublishAllPorts"] != false
        || !matches!(host["PidMode"].as_str(), Some(""))
        || !matches!(host["UTSMode"].as_str(), Some(""))
        || !matches!(host["UsernsMode"].as_str(), Some(""))
        || host["RestartPolicy"]["Name"] != "no"
        || host["LogConfig"]["Type"] != "local"
        || host["LogConfig"]["Config"]["max-size"] != "1m"
        || host["LogConfig"]["Config"]["max-file"] != "1"
        || host["LogConfig"]["Config"]["compress"] != "false"
        || tmpfs.len() != 2
        || tmpfs.get("/work").and_then(Value::as_str) != Some(work)
        || tmpfs.get("/tmp").and_then(Value::as_str) != Some(tmp)
        || mounts.iter().any(|mount| {
            mount["Type"] != "tmpfs"
                || !matches!(mount["Destination"].as_str(), Some("/work" | "/tmp"))
        })
    {
        return Err("EXECUTION_CONTAINER_POLICY");
    }
    Ok(())
}

impl Docker {
    pub fn new() -> Result<Self> {
        if !cfg!(windows) {
            return Err("EXECUTION_PLATFORM");
        }
        let directory = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or("EXECUTION_STATE")?
            .join("Temp/opencode");
        std::fs::create_dir_all(&directory).map_err(|_| "EXECUTION_STATE")?;
        Ok(Self {
            executable: installed().ok_or("EXECUTION_DOCKER_MISSING")?,
            config: tempfile::Builder::new()
                .prefix("las-docker-config-")
                .tempdir_in(directory)
                .map_err(|_| "EXECUTION_STATE")?,
        })
    }

    pub(super) fn command(&self, args: &[String]) -> Command {
        let mut command = Command::new(&self.executable);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        command
            .kill_on_drop(true)
            .env_clear()
            .current_dir(self.config.path())
            .arg("--config")
            .arg(self.config.path())
            .args(["--host", HOST])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for key in ["SystemRoot", "WINDIR", "SystemDrive"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
    }

    pub async fn call(
        &self,
        args: &[String],
        timeout: Duration,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(String, i32)> {
        if *stop.borrow() {
            return Err("EXECUTION_CANCELLED");
        }
        let mut child = self
            .command(args)
            .spawn()
            .map_err(|_| "EXECUTION_DOCKER_MISSING")?;
        let stdout = child.stdout.take().ok_or("EXECUTION_OUTPUT")?;
        let result = tokio::select! {
            _ = stop.changed() => Err("EXECUTION_CANCELLED"),
            result = tokio::time::timeout(timeout, async {
                let mut output = Vec::new();
                stdout.take(65537).read_to_end(&mut output).await.map_err(|_| "EXECUTION_OUTPUT")?;
                if output.len() > 65536 { return Err("EXECUTION_OUTPUT"); }
                let status = child.wait().await.map_err(|_| "EXECUTION_OUTPUT")?;
                Ok((String::from_utf8(output).map_err(|_| "EXECUTION_OUTPUT")?, status.code().unwrap_or(-1)))
            }) => result.unwrap_or(Err("EXECUTION_TIMEOUT")),
        };
        if result.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        result
    }

    pub async fn json(&self, args: &[&str], stop: &mut watch::Receiver<bool>) -> Result<Value> {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let (text, code) = self.call(&args, Duration::from_secs(8), stop).await?;
        if code != 0 {
            return Err("EXECUTION_DOCKER_UNAVAILABLE");
        }
        serde_json::from_str(&text).map_err(|_| "EXECUTION_OUTPUT")
    }

    pub async fn environment(&self, stop: &mut watch::Receiver<bool>) -> Result<Environment> {
        let info = self.json(&["info", "--format", "{{json .}}"], stop).await?;
        let version = info["ServerVersion"]
            .as_str()
            .filter(|version| {
                version.len() <= 80
                    && version
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(&byte))
            })
            .map(str::to_owned);
        let state =
            if info["OSType"] == "linux" && info["CgroupVersion"] == "2" && version.is_some() {
                "ready_for_probe"
            } else {
                "unsupported_engine"
            };
        Ok(Environment {
            state,
            engine_version: version,
            project_execution_enabled: false,
        })
    }

    pub(super) async fn verify_image(
        &self,
        image: &str,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        if !image_id(image) {
            return Err("EXECUTION_IMAGE_ID");
        }
        let inspected = self
            .json(&["image", "inspect", "--format", "{{json .}}", image], stop)
            .await?;
        image_policy(&inspected, image)
    }

    pub(super) async fn create(
        &self,
        spec: Container,
        image: &str,
        stop: &mut watch::Receiver<bool>,
        reply_received: &mut bool,
    ) -> Result<String> {
        let (text, code) = self
            .call(&create_args(spec, image), Duration::from_secs(12), stop)
            .await?;
        *reply_received = true;
        let container = text.trim();
        if code != 0 || !container_id(container) {
            return Err("EXECUTION_CREATE");
        }
        let value = self.inspect(spec, image, container, stop).await?;
        if value["State"]["Status"] != "created" || value["State"]["Running"] != false {
            return Err("EXECUTION_CONTAINER_POLICY");
        }
        Ok(container.to_owned())
    }

    pub(super) async fn inspect(
        &self,
        spec: Container,
        image: &str,
        container: &str,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<Value> {
        let value = self
            .json(
                &["container", "inspect", "--format", "{{json .}}", container],
                stop,
            )
            .await?;
        container_policy(&value, spec, image)?;
        if value["Id"] != container {
            return Err("EXECUTION_CONTAINER_POLICY");
        }
        Ok(value)
    }

    pub(super) async fn start_attached(
        &self,
        container: &str,
        payload: &[u8],
        stop: &mut watch::Receiver<bool>,
        output: &mut RunOutput,
    ) -> Result<i32> {
        if *stop.borrow() {
            return Err("EXECUTION_CANCELLED");
        }
        let args =
            ["container", "start", "--attach", "--interactive", container].map(str::to_owned);
        let mut child = self
            .command(&args)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| "EXECUTION_DOCKER_MISSING")?;
        let mut stdin = child.stdin.take().ok_or("EXECUTION_OUTPUT")?;
        let stdout = child.stdout.take().ok_or("EXECUTION_OUTPUT")?;
        let stderr = child.stderr.take().ok_or("EXECUTION_OUTPUT")?;
        let result = tokio::select! {
            biased;
            _ = stop.changed() => Err("EXECUTION_CANCELLED"),
            result = tokio::time::timeout(Duration::from_secs(240), async {
                let send = async move {
                    // A preflight failure can legitimately close stdin early. Inspect the exit and logs.
                    let _ = stdin.write_all(payload).await;
                    let _ = stdin.shutdown().await;
                };
                let (_, protocol, logs, status) = tokio::join!(
                    send, output.protocol.read(stdout, 4096), output.logs.read(stderr, LOG_LIMIT), child.wait()
                );
                protocol?;
                logs?;
                status.map_err(|_| "EXECUTION_OUTPUT")?.code().ok_or("EXECUTION_OUTPUT")
            }) => result.unwrap_or(Err("EXECUTION_TIMEOUT")),
        };
        if result.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        result
    }

    pub async fn run_probe(
        &self,
        id: Uuid,
        image: &str,
        stop: &mut watch::Receiver<bool>,
        attempted_create: &mut bool,
        create_reply_received: &mut bool,
    ) -> Result<Vec<super::Check>> {
        if self.environment(stop).await?.state != "ready_for_probe" {
            return Err("EXECUTION_ENGINE_POLICY");
        }
        self.verify_image(image, stop).await?;
        let spec = Container { id, step: None };
        *attempted_create = true;
        let container = self
            .create(spec, image, stop, create_reply_received)
            .await?;
        let args = ["container", "start", "--attach", &container]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let (output, code) = self.call(&args, Duration::from_secs(15), stop).await?;
        let after = self.inspect(spec, image, &container, stop).await?;
        #[cfg(test)]
        eprintln!("Synthetic probe: CLI exit={code}, running={}, OOM={}, container exit={}, output bytes={}",
            after["State"]["Running"], after["State"]["OOMKilled"], after["State"]["ExitCode"], output.len());
        #[cfg(test)]
        if let Some(error) = after["State"]["Error"]
            .as_str()
            .filter(|value| !value.is_empty())
        {
            eprintln!(
                "Synthetic container startup error: {}",
                error.chars().take(1000).collect::<String>()
            );
        }
        if !matches!(code, 0 | 1)
            || after["State"]["Running"] != false
            || after["State"]["OOMKilled"] != false
            || after["State"]["ExitCode"].as_i64() != Some(code as i64)
        {
            return Err("EXECUTION_PROBE_FAILED");
        }
        let checks = super::decode_checks(&output)?;
        #[cfg(test)]
        for check in &checks {
            eprintln!("Synthetic check {}: {}", check.name, check.passed);
        }
        if (code == 0) != checks.iter().all(|check| check.passed) {
            return Err("EXECUTION_PROBE_FAILED");
        }
        Ok(checks)
    }

    pub async fn cleanup(&self, id: Uuid) -> bool {
        self.remove(Container { id, step: None }).await
    }

    pub(super) async fn remove(&self, spec: Container) -> bool {
        let (_sender, mut stop) = watch::channel(false);
        let name = spec.name();
        let args = ["container", "inspect", "--format", "{{json .}}", &name]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let Ok((text, code)) = self.call(&args, Duration::from_secs(8), &mut stop).await else {
            return false;
        };
        if code != 0 {
            // A failed inspect can also mean an unavailable daemon. Confirm absence.
            let args = [
                "container",
                "ls",
                "--all",
                "--quiet",
                "--no-trunc",
                "--filter",
                &format!("name=^/{name}$"),
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
            return matches!(self.call(&args, Duration::from_secs(8), &mut stop).await, Ok((text, 0)) if text.trim().is_empty());
        }
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return false;
        };
        if !owned(&value, spec) {
            return false;
        }
        let Some(container) = value["Id"].as_str() else {
            return false;
        };
        let args = ["container", "rm", "--force", container]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        matches!(
            self.call(&args, Duration::from_secs(8), &mut stop).await,
            Ok((_, 0))
        )
    }
}

#[derive(Default)]
pub(super) struct RunOutput {
    pub protocol: Tail,
    pub logs: Tail,
}

#[derive(Default)]
pub(super) struct Tail {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

impl Tail {
    async fn read(&mut self, mut pipe: impl AsyncRead + Unpin, limit: usize) -> Result<()> {
        let mut buffer = [0; 4096];
        loop {
            let size = pipe
                .read(&mut buffer)
                .await
                .map_err(|_| "EXECUTION_OUTPUT")?;
            if size == 0 {
                return Ok(());
            }
            let overflow = (self.bytes.len() + size).saturating_sub(limit);
            if overflow > 0 {
                self.truncated = true;
                self.bytes.drain(..overflow);
            }
            self.bytes.extend_from_slice(&buffer[..size]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn bounded_capture_drains_the_pipe_and_keeps_the_tail() {
        let mut tail = Tail::default();
        let mut bytes = vec![b'a'; LOG_LIMIT * 2];
        bytes.extend(b"end\n");
        tail.read(bytes.as_slice(), LOG_LIMIT).await.unwrap();
        assert!(tail.truncated);
        assert_eq!(tail.bytes.len(), LOG_LIMIT);
        assert!(tail.bytes.ends_with(b"end\n"));
    }

    fn probe(id: Uuid) -> Container {
        Container { id, step: None }
    }

    fn inspected(id: Uuid, image: &str) -> Value {
        json!({
            "Id":"a".repeat(64), "Name":format!("/{}",probe(id).name()), "Image":image,
            "Config":{"Image":image,"User":"65534:65534","WorkingDir":"/work","Entrypoint":["/usr/local/bin/node"],"Cmd":["-e",SCRIPT],
                "OpenStdin":false,"Tty":false,
                "Labels":{(LABEL):id.to_string()},"Env":["PATH=/usr/local/bin:/usr/bin:/bin","NODE_VERSION=22.21.0","HOME=/work"],"Volumes":null,"ExposedPorts":null,"Healthcheck":{"Test":["NONE"]}},
            "Mounts":[],
            "HostConfig":{"Tmpfs":{"/work":TMPFS,"/tmp":TMPFS},"CapDrop":["ALL"],"CapAdd":null,"SecurityOpt":["no-new-privileges=true","seccomp=builtin"],
                "NetworkMode":"none","IpcMode":"none","CgroupnsMode":"private","ReadonlyRootfs":true,"Privileged":false,"Runtime":"runc",
                "Memory":268435456,"MemorySwap":268435456,"NanoCpus":1000000000,"PidsLimit":64,"Binds":null,"Mounts":null,"Devices":[],"DeviceRequests":null,
                "VolumesFrom":null,"PortBindings":{},"PublishAllPorts":false,"PidMode":"","UTSMode":"","UsernsMode":"","RestartPolicy":{"Name":"no"},"LogConfig":{"Type":"local","Config":{"max-size":"1m","max-file":"1","compress":"false"}},
                "Ulimits":[{"Name":"nofile","Soft":256,"Hard":256},{"Name":"core","Soft":0,"Hard":0}]}
        })
    }

    #[test]
    fn requires_immutable_image_and_overrides_entrypoint_and_network() {
        let id = Uuid::new_v4();
        let image = format!("sha256:{}", "f".repeat(64));
        assert!(image_id(&image));
        for value in [
            "node:22",
            "--privileged",
            "https://registry/image",
            "sha256:short",
        ] {
            assert!(!image_id(value));
        }
        let args = create_args(probe(id), &image);
        for flag in [
            "--pull=never",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges=true",
            "--security-opt=seccomp=builtin",
            "--user=65534:65534",
            "--memory=268435456",
            "--memory-swap=268435456",
            "--pids-limit=64",
            "--cpus=1",
            "--entrypoint=/usr/local/bin/node",
            "--no-healthcheck",
            "--log-opt=max-size=1m",
            "--log-opt=max-file=1",
            "--log-opt=compress=false",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}");
        }
        assert_eq!(
            &args[args.len() - 3..],
            &[image, "-e".into(), SCRIPT.into()]
        );
        for flag in [
            "--privileged",
            "--mount",
            "--volume",
            "-v",
            "--publish",
            "-p",
            "--env-file",
            "--use-api-socket",
        ] {
            assert!(!args.iter().any(|arg| arg == flag));
        }
    }

    #[test]
    fn rejects_weakened_settings_mounts_and_secret_environment() {
        let id = Uuid::new_v4();
        let image = format!("sha256:{}", "a".repeat(64));
        let original = inspected(id, &image);
        container_policy(&original, probe(id), &image).unwrap();
        for (key, replacement) in [
            ("Privileged", json!(true)),
            ("ReadonlyRootfs", json!(false)),
            ("NetworkMode", json!("host")),
            ("Memory", json!(0)),
            ("MemorySwap", json!(-1)),
            ("PidsLimit", json!(0)),
            ("NanoCpus", json!(0)),
            ("PidMode", json!("host")),
            ("IpcMode", json!("host")),
            ("UsernsMode", json!("host")),
            (
                "SecurityOpt",
                json!(["no-new-privileges=true", "no-new-privileges=true"]),
            ),
            ("CapAdd", json!(["SYS_ADMIN"])),
            ("Binds", json!(["/:/host"])),
            ("PortBindings", json!({"80/tcp":[{"HostPort":"8000"}]})),
            ("Devices", json!([{"PathOnHost":"/dev/sda"}])),
        ] {
            let mut changed = original.clone();
            changed["HostConfig"][key] = replacement;
            assert!(
                container_policy(&changed, probe(id), &image).is_err(),
                "{key}"
            );
        }
        let mut changed = original.clone();
        changed["HostConfig"]["LogConfig"]["Config"]["compress"] = json!("true");
        assert!(container_policy(&changed, probe(id), &image).is_err());
        let mut changed = original.clone();
        changed["Mounts"] = json!([{"Type":"bind","Source":"/","Destination":"/host"}]);
        assert!(container_policy(&changed, probe(id), &image).is_err());
        let mut changed = original.clone();
        changed["Config"]["Env"] = json!(["GITHUB_TOKEN=not-real"]);
        assert!(container_policy(&changed, probe(id), &image).is_err());
        let mut changed = original;
        changed["Config"]["Cmd"] = json!(["-e", "untrusted code"]);
        assert!(container_policy(&changed, probe(id), &image).is_err());
    }

    #[test]
    fn image_volumes_or_extra_environment_are_not_accepted() {
        let image = format!("sha256:{}", "a".repeat(64));
        let safe = json!({"Id":image,"Os":"linux","Architecture":"amd64","Config":{"Volumes":null,"Env":["PATH=/usr/local/bin:/usr/bin:/bin","NODE_VERSION=22"]}});
        image_policy(&safe, &image).unwrap();
        let mut changed = safe.clone();
        changed["Config"]["Volumes"] = json!({"/data":{}});
        assert!(image_policy(&changed, &image).is_err());
        let mut changed = safe;
        changed["Config"]["Env"] = json!(["HTTP_PROXY=http://example.test"]);
        assert!(image_policy(&changed, &image).is_err());
    }

    #[test]
    fn cleanup_needs_both_matching_label_and_name() {
        let id = Uuid::new_v4();
        let image = format!("sha256:{}", "a".repeat(64));
        let safe = inspected(id, &image);
        assert!(owned(&safe, probe(id)));
        assert!(!owned(&safe, probe(Uuid::new_v4())));
        let mut changed = safe.clone();
        changed["Config"]["Labels"][LABEL] = json!(Uuid::new_v4());
        assert!(!owned(&changed, probe(id)));
        let mut changed = safe;
        changed["Name"] = json!("/other-user-container");
        assert!(!owned(&changed, probe(id)));
    }

    #[tokio::test]
    #[ignore = "requires Docker Desktop Linux/cgroup2 and LAS_EXECUTION_TEST_IMAGE=sha256:<trusted local Node image ID>"]
    async fn real_docker_probe_opt_in() {
        let image = std::env::var("LAS_EXECUTION_TEST_IMAGE")
            .expect("explicit local trusted image ID required");
        assert!(image_id(&image));
        let docker = Docker::new().unwrap();
        let id = Uuid::new_v4();
        let (_sender, mut stop) = watch::channel(false);
        let mut attempted = false;
        let mut received = false;
        let result = docker
            .run_probe(id, &image, &mut stop, &mut attempted, &mut received)
            .await;
        let cleaned = if attempted {
            docker.cleanup(id).await
        } else {
            true
        };
        assert!(cleaned, "cleanup must be confirmed");
        let checks = result.unwrap();
        assert_eq!(checks.len(), super::super::CHECKS.len());
        assert!(checks.iter().all(|check| check.passed));
    }
}
