use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;

use super::super::{
    confirmed_cleanup,
    docker::{Container, Docker, Result, RunOutput, LOG_LIMIT},
    plans::Step,
};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Versions {
    node: String,
    npm: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Exit {
    code: Option<i32>,
    signal: Option<String>,
}

impl Exit {
    fn valid(&self) -> bool {
        match (&self.code, &self.signal) {
            (Some(0..=255), None) => true,
            (None, Some(signal)) => {
                signal.starts_with("SIG")
                    && signal.len() <= 24
                    && signal
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            }
            _ => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installed {
    install: Exit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ran {
    result: Exit,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StepReport {
    step: Step,
    command: Vec<String>,
    versions: Option<Versions>,
    install: Option<Exit>,
    script: Option<Exit>,
    container_exit_code: Option<i32>,
    oom_killed: bool,
    elapsed_ms: u64,
    log: String,
    log_truncated: bool,
    error: Option<String>,
}

pub(super) fn version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(&byte))
}

fn decode<T: serde::de::DeserializeOwned>(line: &str) -> Result<T> {
    serde_json::from_str(line).map_err(|_| "EXECUTION_OUTPUT")
}

impl StepReport {
    pub(super) fn passed(&self, expected: Step) -> bool {
        self.step == expected
            && self.command == expected.argv()
            && self
                .versions
                .as_ref()
                .is_some_and(|versions| version(&versions.node) && version(&versions.npm))
            && self
                .install
                .as_ref()
                .is_some_and(|exit| exit.valid() && exit.code == Some(0))
            && self
                .script
                .as_ref()
                .is_some_and(|exit| exit.valid() && exit.code == Some(0))
            && self.container_exit_code == Some(0)
            && !self.oom_killed
            && self.error.is_none()
    }

    pub(super) fn metadata(&self) -> serde_json::Value {
        serde_json::json!({"command": self.command, "versions": self.versions, "exit": self.container_exit_code})
    }

    fn evaluate(&mut self, output: &RunOutput, container_exit: i32) -> Result<()> {
        if self.oom_killed {
            return Err("EXECUTION_OOM");
        }
        if container_exit == 124
            && output
                .protocol
                .bytes
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                < 3
        {
            return Err("EXECUTION_TIMEOUT");
        }
        if output.protocol.truncated {
            return Err("EXECUTION_OUTPUT");
        }
        let text = std::str::from_utf8(&output.protocol.bytes).map_err(|_| "EXECUTION_OUTPUT")?;
        let mut lines = text.lines();
        let versions: Versions = decode(lines.next().ok_or("EXECUTION_RUN_SETUP")?)?;
        if !version(&versions.node) || !version(&versions.npm) {
            return Err("EXECUTION_OUTPUT");
        }
        self.versions = Some(versions);
        let Installed { install } = decode(lines.next().ok_or("EXECUTION_RUN_SETUP")?)?;
        if !install.valid() {
            return Err("EXECUTION_OUTPUT");
        }
        let installed = install.code == Some(0);
        self.install = Some(install);
        if !installed {
            if container_exit != 66 || lines.next().is_some() {
                return Err("EXECUTION_OUTPUT");
            }
            return Err("EXECUTION_NPM_CI");
        }
        let Ran { result } = decode(lines.next().ok_or("EXECUTION_RUN_SETUP")?)?;
        if !result.valid() || result.code.unwrap_or(67) != container_exit || lines.next().is_some()
        {
            return Err("EXECUTION_OUTPUT");
        }
        let succeeded = result.code == Some(0);
        self.script = Some(result);
        if succeeded {
            Ok(())
        } else {
            Err("EXECUTION_SCRIPT_FAILED")
        }
    }
}

pub(super) async fn run(
    docker: &Docker,
    id: Uuid,
    step: Step,
    image: &str,
    payload: &[u8],
    stop: &mut watch::Receiver<bool>,
) -> (StepReport, Result<()>, bool) {
    let spec = Container {
        id,
        step: Some(step),
    };
    let timer = std::time::Instant::now();
    let mut report = StepReport {
        step,
        command: step.argv(),
        versions: None,
        install: None,
        script: None,
        container_exit_code: None,
        oom_killed: false,
        elapsed_ms: 0,
        log: String::new(),
        log_truncated: false,
        error: None,
    };
    let mut attempted = false;
    let mut replied = false;
    let mut output = RunOutput::default();
    let result = async {
        if *stop.borrow() {
            return Err("EXECUTION_CANCELLED");
        }
        attempted = true;
        // Don't cancel create midway on a user click: Docker may still create the named container.
        let (_sender, mut creating) = watch::channel(false);
        let container = docker
            .create(spec, image, &mut creating, &mut replied)
            .await?;
        let cli_exit = docker
            .start_attached(&container, payload, stop, &mut output)
            .await?;
        let after = docker.inspect(spec, image, &container, stop).await?;
        let state = &after["State"];
        let exit = state["ExitCode"]
            .as_i64()
            .and_then(|code| i32::try_from(code).ok());
        if state["Status"] != "exited"
            || state["Running"] != false
            || state["Error"].as_str() != Some("")
            || exit != Some(cli_exit)
        {
            return Err("EXECUTION_CONTAINER_EXIT");
        }
        report.container_exit_code = exit;
        report.oom_killed = state["OOMKilled"]
            .as_bool()
            .ok_or("EXECUTION_CONTAINER_EXIT")?;
        report.evaluate(&output, cli_exit)
    }
    .await;
    let removed = !attempted || docker.remove(spec).await;
    let cleaned = confirmed_cleanup(removed, attempted, replied);
    let result = if cleaned {
        result
    } else {
        result.and(Err("EXECUTION_CLEANUP"))
    };
    report.elapsed_ms = timer.elapsed().as_millis() as u64;
    (report.log, report.log_truncated) = log_text(&output);
    report.error = result.err().map(str::to_owned);
    (report, result, cleaned)
}

fn log_text(output: &RunOutput) -> (String, bool) {
    // Project-controlled control characters and bidi overrides aren't meaningful evidence.
    let mut text = String::from_utf8_lossy(&output.logs.bytes)
        .chars()
        .filter(|ch| {
            matches!(ch, '\n' | '\t')
                || !ch.is_control()
                    && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect::<String>();
    let mut truncated = output.logs.truncated;
    if text.len() > LOG_LIMIT {
        let start = text.ceil_char_boundary(text.len() - LOG_LIMIT);
        text.drain(..start);
        truncated = true;
    }
    (text, truncated)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::execution::snapshot;

    fn fixture(package: serde_json::Value, lock: serde_json::Value) -> Vec<u8> {
        let files = [
            ("package.json", package.to_string()),
            ("package-lock.json", lock.to_string()),
        ];
        let manifest = files.iter().map(|(path, bytes)| json!({
            "path": path, "size": bytes.len(), "mode": "100644", "sha256": snapshot::digest(bytes.as_bytes()),
        })).collect::<Vec<_>>();
        let mut payload = serde_json::to_vec(&manifest).unwrap();
        payload.push(b'\n');
        for (_, bytes) in files {
            payload.extend(bytes.into_bytes());
        }
        payload
    }

    #[tokio::test]
    #[ignore = "requires Docker Desktop, LAS_EXECUTION_TEST_IMAGE and LAS_EXECUTION_CACHED_TEST_IMAGE (with is-number@7.0.0 tarball cached)"]
    async fn real_docker_npm_ci_uses_only_the_caches_in_the_selected_image() {
        let package = json!({"name":"runner-fixture","private":true,"dependencies":{"is-number":"7.0.0"},"scripts":{
            "test":"node -e \"if (!require('is-number')(42)) process.exit(11); console.log('CACHE_FIXTURE_OK')\""
        }});
        let lock = json!({"name":"runner-fixture","lockfileVersion":3,"packages":{
            "":{"name":"runner-fixture","dependencies":{"is-number":"7.0.0"}},
            "node_modules/is-number":{"version":"7.0.0","resolved":"https://registry.npmjs.org/is-number/-/is-number-7.0.0.tgz",
                "integrity":"sha512-41Cifkg6e8TylSpdtTpeLVMqvSBEVzTttHvERD741+pnZ8ANv0004MRL43QKPDlK9cGvNp6NZWZUBlbGXYxxng=="}
        }});
        let payload = fixture(package, lock);
        let docker = Docker::new().unwrap();
        let (_sender, mut stop) = watch::channel(false);
        for (variable, cached) in [
            ("LAS_EXECUTION_TEST_IMAGE", false),
            ("LAS_EXECUTION_CACHED_TEST_IMAGE", true),
        ] {
            let image = std::env::var(variable).unwrap();
            docker.verify_image(&image, &mut stop).await.unwrap();
            let (report, result, cleaned) = run(
                &docker,
                Uuid::new_v4(),
                Step::Test,
                &image,
                &payload,
                &mut stop,
            )
            .await;
            assert!(cleaned, "{variable}: {}", report.log);
            if cached {
                assert_eq!(result, Ok(()), "{variable}: {}", report.log);
                assert!(report.log.contains("CACHE_FIXTURE_OK"));
            } else {
                assert_eq!(result, Err("EXECUTION_NPM_CI"), "{}", report.log);
                assert!(report.log.contains("ENOTCACHED"));
                assert!(report.script.is_none());
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires Docker Desktop and LAS_EXECUTION_TEST_IMAGE set to a trusted local immutable image"]
    async fn real_docker_cancellation_removes_the_running_container() {
        let docker = Docker::new().unwrap();
        let image = std::env::var("LAS_EXECUTION_TEST_IMAGE").unwrap();
        let package = json!({"name":"runner-fixture","private":true,"scripts":{
            "test":"node -e \"console.log('WAITING_FOR_CANCEL'); setInterval(() => {}, 1000)\""
        }});
        let payload = fixture(
            package,
            json!({"name":"runner-fixture","lockfileVersion":3,"packages":{"":{"name":"runner-fixture"}}}),
        );
        let (sender, mut stop) = watch::channel(false);
        docker.verify_image(&image, &mut stop).await.unwrap();
        let id = Uuid::new_v4();
        let name = format!("las-node-test-{id}");
        let cancel_when_running = async {
            let observed = tokio::time::timeout(Duration::from_secs(25), async {
                let (_sender, mut stop) = watch::channel(false);
                loop {
                    let args = [
                        "container",
                        "ls",
                        "--quiet",
                        "--filter",
                        &format!("name=^/{name}$"),
                    ]
                    .map(str::to_owned);
                    if docker
                        .call(&args, Duration::from_secs(2), &mut stop)
                        .await
                        .is_ok_and(|(text, code)| code == 0 && !text.trim().is_empty())
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            })
            .await;
            sender.send(true).unwrap();
            observed
        };
        let ((report, result, cleaned), observed) = tokio::join!(
            run(&docker, id, Step::Test, &image, &payload, &mut stop),
            cancel_when_running
        );
        assert!(observed.is_ok(), "container never started: {}", report.log);
        assert_eq!(result, Err("EXECUTION_CANCELLED"), "{}", report.log);
        assert!(cleaned);
        let args = [
            "container",
            "ls",
            "--all",
            "--quiet",
            "--filter",
            &format!("name=^/{name}$"),
        ]
        .map(str::to_owned);
        let (_sender, mut stop) = watch::channel(false);
        let (text, status) = docker
            .call(&args, Duration::from_secs(3), &mut stop)
            .await
            .unwrap();
        assert_eq!(status, 0);
        assert!(text.trim().is_empty());
    }
}
