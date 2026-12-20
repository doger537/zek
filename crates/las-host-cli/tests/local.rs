use serde_json::{json, Value};
use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use uuid::Uuid;

fn run(path: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_las-host"))
        .arg("--database")
        .arg(path)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}
fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn local_scenario_crosses_real_process_boundaries_and_retries_without_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cli.sqlite");
    let create_id = Uuid::new_v4().to_string();
    let args = [
        "room-create",
        "--command-id",
        &create_id,
        "--name",
        "Комната",
        "--owner",
        "Local owner",
    ];
    let room = success(run(&path, &args, None));
    assert_eq!(success(run(&path, &args, None)), room);
    let room_id = room["id"].as_str().unwrap();
    let post_id = Uuid::new_v4().to_string();
    let post_args = [
        "room-command",
        "--room-id",
        room_id,
        "--command-id",
        &post_id,
    ];
    let message = json!({"type":"post_message", "text":"Сохранено между запусками"}).to_string();
    let receipt = success(run(&path, &post_args, Some(&message)));
    assert_eq!(success(run(&path, &post_args, Some(&message))), receipt);
    let snapshot = success(run(&path, &["room-snapshot", "--room-id", room_id], None));
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["messages"][0]["text"], "Сохранено между запусками");
    assert_eq!(snapshot["sequence"], "2");
    assert_eq!(
        success(run(&path, &["room-list"], None))
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let error = run(
        &path,
        &post_args,
        Some(r#"{"type":"post_message","text":"changed"}"#),
    );
    assert!(!error.status.success());
    assert!(error.stdout.is_empty());
}

#[test]
fn local_cli_rejects_unknown_fields_and_does_not_echo_payload_in_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.sqlite");
    let args = [
        "room-command",
        "--room-id",
        "11111111-1111-4111-8111-111111111111",
        "--command-id",
        "22222222-2222-4222-8222-222222222222",
    ];
    let output = run(
        &path,
        &args,
        Some(r#"{"type":"post_message","text":"test-canary-do-not-log","actor_id":"spoof"}"#),
    );
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("test-canary"));
    assert!(output.stdout.is_empty());
}

#[test]
fn cli_backup_restore_preserves_history_without_overwriting_destination() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sqlite");
    let create_id = Uuid::new_v4().to_string();
    let room = success(run(
        &source,
        &[
            "room-create",
            "--command-id",
            &create_id,
            "--name",
            "Room",
            "--owner",
            "Owner",
        ],
        None,
    ));
    let backup = dir.path().join("backup.sqlite");
    success(run(
        &source,
        &["backup", "--destination", backup.to_str().unwrap()],
        None,
    ));
    let restored = dir.path().join("restored.sqlite");
    success(run(
        &restored,
        &["restore", "--source", backup.to_str().unwrap()],
        None,
    ));
    let list = success(run(&restored, &["room-list"], None));
    assert_eq!(list[0], room);
    assert!(!run(
        &restored,
        &["restore", "--source", backup.to_str().unwrap()],
        None
    )
    .status
    .success());
}
