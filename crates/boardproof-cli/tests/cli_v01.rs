//! Integration tests for the minimal `v0.1` CLI entrypoint.

use std::process::Command;

fn boardproof_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_boardproof"))
}

#[test]
fn check_json_reports_outline_and_profile_applicability_deterministically() {
    let pcb_path = "../../tests/fixtures/compat/v01_4l_no_stackup_skips_rp/board.kicad_pcb";

    let run1 = boardproof_bin()
        .env("RAYON_NUM_THREADS", "1")
        .args([
            "check",
            pcb_path,
            "--format",
            "json",
            "--fab-profile",
            "jlcpcb-2l-1oz",
        ])
        .output()
        .expect("run boardproof 1");
    let run2 = boardproof_bin()
        .env("RAYON_NUM_THREADS", "8")
        .args([
            "check",
            pcb_path,
            "--format",
            "json",
            "--fab-profile",
            "jlcpcb-2l-1oz",
        ])
        .output()
        .expect("run boardproof 2");

    assert_eq!(run1.status.code(), Some(1));
    assert_eq!(run2.status.code(), Some(1));
    assert_eq!(run1.stdout, run2.stdout);

    let parsed: serde_json::Value =
        serde_json::from_slice(&run1.stdout).expect("stdout must be valid JSON");
    assert_eq!(parsed["schema"], "boardproof.report.v1");
    assert_eq!(parsed["tool"]["name"], "boardproof");
    assert_eq!(parsed["tool"]["license"], "Apache-2.0");
    assert_eq!(parsed["summary"]["status"], "fail");
    let diagnostics = parsed["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0]["subtype"], "missing_outline");
    assert_eq!(diagnostics[1]["subtype"], "layer_count");
    assert_eq!(parsed["project"]["copper_layers"], 4);
    assert_eq!(parsed["project"]["kicad_version_detected"], "9");
    assert_eq!(parsed["project"]["stackup_inferred"], true);
}

#[test]
fn malformed_pcb_returns_parse_exit_and_location() {
    let out = boardproof_bin()
        .args([
            "check",
            "../../tests/fixtures/compat/malformed_pcb/unclosed.kicad_pcb",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("line 1, column 1: unclosed '('")
    );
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
