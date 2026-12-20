use std::process::Command;

#[test]
fn check_returns_real_process_info_as_json() {
    let output = Command::new(env!("CARGO_BIN_EXE_las-host"))
        .arg("--check")
        .output()
        .expect("headless binary should run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("check output should be JSON");
    assert_eq!(report["productName"], "Local AI Studio");
    assert_eq!(report["hostService"], "not_checked");
    assert_eq!(report["operatingSystem"], std::env::consts::OS);
    assert!(report["processId"].as_u64().is_some_and(|id| id > 0));
    assert!(output.stderr.is_empty());
}

#[test]
fn unsupported_commands_fail_instead_of_claiming_to_start_a_server() {
    for args in [vec![], vec!["start"], vec!["--check", "unexpected"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_las-host"))
            .args(args)
            .output()
            .expect("headless binary should run");
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("not implemented"));
    }
}

#[test]
fn version_and_help_exit_successfully() {
    for argument in ["--version", "--help"] {
        let output = Command::new(env!("CARGO_BIN_EXE_las-host"))
            .arg(argument)
            .output()
            .expect("headless binary should run");
        assert!(output.status.success());
        assert!(!output.stdout.is_empty());
    }
}
