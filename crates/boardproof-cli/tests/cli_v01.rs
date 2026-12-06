//! Integration tests for the minimal `v0.1` CLI entrypoint.

use std::process::Command;

fn boardproof_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_boardproof"))
}

#[test]
fn check_json_succeeds_deterministically_on_existing_kicad_pcb() {
    let temp_dir = std::env::temp_dir().join("boardproof_phase1_cli_test");
    std::fs::create_dir_all(&temp_dir).expect("create temp test dir");
    let pcb_path = temp_dir.join("minimal.kicad_pcb");
    std::fs::write(&pcb_path, "(kicad_pcb (version 20241229))\n").expect("write dummy pcb");

    let run1 = boardproof_bin()
        .args(["check", pcb_path.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run boardproof 1");
    let run2 = boardproof_bin()
        .args(["check", pcb_path.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run boardproof 2");

    assert_eq!(run1.status.code(), Some(0));
    assert_eq!(run2.status.code(), Some(0));
    assert_eq!(run1.stdout, run2.stdout);

    let parsed: serde_json::Value =
        serde_json::from_slice(&run1.stdout).expect("stdout must be valid JSON");
    assert_eq!(parsed["schema"], "boardproof.report.v1");
    assert_eq!(parsed["tool"]["name"], "boardproof");
    assert_eq!(parsed["tool"]["license"], "Apache-2.0");
    assert_eq!(parsed["summary"]["status"], "pass");
    assert_eq!(parsed["diagnostics"], serde_json::json!([]));

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn check_missing_target_returns_exit_code_3() {
    let out = boardproof_bin()
        .args([
            "check",
            "does_not_exist_99999.kicad_pcb",
            "--format",
            "json",
        ])
        .output()
        .expect("run boardproof on missing target");

    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn invalid_flag_returns_exit_code_2() {
    let out = boardproof_bin()
        .args(["check", "--not-a-valid-flag"])
        .output()
        .expect("run boardproof with invalid flag");

    assert_eq!(out.status.code(), Some(2));
}
