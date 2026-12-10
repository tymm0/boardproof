//! Phase 3 end-to-end CLI integration tests: subcommands, config/waivers, determinism,
//! exit codes, and read-only output path safety (including symlinks & hard links).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "boardproof_cli_p3_{prefix}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn boardproof_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_boardproof"))
}

fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(rel)
}

#[test]
fn version_list_rules_explain_fab_profiles_and_schema_subcommands() {
    // --version
    let ver = boardproof_bin().arg("--version").output().unwrap();
    assert_eq!(ver.status.code(), Some(0));
    let ver_stdout = String::from_utf8(ver.stdout).unwrap();
    assert!(ver_stdout.contains("boardproof "));
    assert!(ver_stdout.contains("KiCad 8-10"));

    for ids in ["", "   ", "jlcpcb-2l-1oz,"] {
        let result = boardproof_bin()
            .args(["check", "--fab-profile", ids])
            .arg(fixture_path("compat/kicad10_usb_breakout/board.kicad_pcb"))
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{ids:?}");
    }

    // list-rules --json
    let rules = boardproof_bin()
        .args(["list-rules", "--json"])
        .output()
        .unwrap();
    assert_eq!(rules.status.code(), Some(0));
    let parsed_rules: serde_json::Value = serde_json::from_slice(&rules.stdout).unwrap();
    let entries = parsed_rules.as_array().unwrap();
    assert_eq!(entries.len(), 36);
    for id in ["DFM-PROFILE", "WAIVER-EXPIRED", "WAIVER-UNUSED"] {
        assert_eq!(entries.iter().filter(|r| r["id"] == id).count(), 1);
        assert!(
            boardproof_bin()
                .args(["explain", id])
                .status()
                .unwrap()
                .success()
        );
    }

    // list-rules --engine rp
    let rp_rules = boardproof_bin()
        .args(["list-rules", "--engine", "rp", "--json"])
        .output()
        .unwrap();
    assert_eq!(rp_rules.status.code(), Some(0));
    let parsed_rp: serde_json::Value = serde_json::from_slice(&rp_rules.stdout).unwrap();
    assert_eq!(parsed_rp.as_array().unwrap().len(), 4);

    // explain THM-001
    let explain = boardproof_bin()
        .args(["explain", "THM-001"])
        .output()
        .unwrap();
    assert_eq!(explain.status.code(), Some(0));
    let explain_out = String::from_utf8(explain.stdout).unwrap();
    assert!(explain_out.contains("THM-001"));
    assert!(explain_out.contains("delta_T"));
    assert!(explain_out.contains("k_ext = 0.048"));

    // explain unknown rule -> Exit Code 2 with suggestion
    let bad_explain = boardproof_bin()
        .args(["explain", "RP-009"])
        .output()
        .unwrap();
    assert_eq!(bad_explain.status.code(), Some(2));
    let bad_err = String::from_utf8(bad_explain.stderr).unwrap();
    assert!(bad_err.contains("Did you mean \"RP-001\"?"));

    // fab-profiles
    let fabs = boardproof_bin()
        .args(["fab-profiles", "--json"])
        .output()
        .unwrap();
    assert_eq!(fabs.status.code(), Some(0));
    let parsed_fabs: serde_json::Value = serde_json::from_slice(&fabs.stdout).unwrap();
    assert_eq!(parsed_fabs.as_array().unwrap().len(), 6);

    // schema (Draft 2020-12 & deterministic)
    let s1 = boardproof_bin().arg("schema").output().unwrap();
    let s2 = boardproof_bin().arg("schema").output().unwrap();
    assert_eq!(s1.status.code(), Some(0));
    assert_eq!(s1.stdout, s2.stdout);
    let schema_json: serde_json::Value = serde_json::from_slice(&s1.stdout).unwrap();
    assert_eq!(
        schema_json["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
}

#[test]
fn init_scaffolds_valid_config_and_refuses_overwrite_without_force() {
    let tmp = TempDir::new("init");
    let src_board = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let dst_board = tmp.path().join("split.kicad_pcb");
    fs::copy(&src_board, &dst_board).unwrap();

    let first = boardproof_bin()
        .args(["init", tmp.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0));

    let generated = tmp.path().join("boardproof.toml");
    assert!(generated.is_file());
    let content = fs::read_to_string(&generated).unwrap();
    // Must parse cleanly under strict validation!
    boardproof_config::load_config_from_str("boardproof.toml", &content)
        .expect("scaffolded boardproof.toml must be strictly valid");

    // Second run without --force -> Exit Code 2
    let second = boardproof_bin()
        .args(["init", tmp.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(2));

    // With --force -> Exit Code 0
    let third = boardproof_bin()
        .args(["init", tmp.path().to_str().unwrap(), "--force"])
        .output()
        .unwrap();
    assert_eq!(third.status.code(), Some(0));
}

#[test]
fn all_four_formats_and_out_files_are_byte_identical_and_verbose_stays_on_stderr() {
    let tmp = TempDir::new("formats");
    let board = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");

    for format in ["terminal", "json", "sarif", "markdown"] {
        let a = boardproof_bin()
            .env("RAYON_NUM_THREADS", "1")
            .args([
                "check",
                board.to_str().unwrap(),
                "--format",
                format,
                "--color",
                "never",
            ])
            .output()
            .unwrap();
        let b = boardproof_bin()
            .env("RAYON_NUM_THREADS", "8")
            .args([
                "check",
                board.to_str().unwrap(),
                "--format",
                format,
                "--color",
                "never",
                "--verbose",
            ])
            .output()
            .unwrap();
        assert_eq!(a.status.code(), Some(1), "format={format}");
        assert_eq!(b.status.code(), Some(1), "format={format}");
        // Even with `--verbose`, stdout MUST remain byte-identical!
        assert_eq!(a.stdout, b.stdout, "stdout diverged for format={format}");
        assert!(a.stderr.is_empty());
        assert!(String::from_utf8_lossy(&b.stderr).contains("[verbose]"));
    }

    // Write all four `--*-out` artifacts simultaneously.
    let json_out = tmp.path().join("out/report.json");
    let sarif_out = tmp.path().join("out/report.sarif");
    let html_out = tmp.path().join("out/report.html");
    let md_out = tmp.path().join("out/report.md");

    let run = boardproof_bin()
        .args([
            "check",
            board.to_str().unwrap(),
            "--fail-on",
            "none",
            "--json-out",
            json_out.to_str().unwrap(),
            "--sarif-out",
            sarif_out.to_str().unwrap(),
            "--html-out",
            html_out.to_str().unwrap(),
            "--markdown-out",
            md_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0));

    let sarif_val: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&sarif_out).unwrap()).unwrap();
    assert_eq!(sarif_val["version"], "2.1.0");
    let first_result = &sarif_val["runs"][0]["results"][0];
    assert_eq!(first_result["ruleId"], "RP-001");
    assert_eq!(
        first_result["locations"][0]["physicalLocation"]["region"]["startLine"],
        7
    );
    assert!(
        fs::read_to_string(&html_out)
            .unwrap()
            .contains("<!DOCTYPE html>")
    );
    assert!(
        fs::read_to_string(&md_out)
            .unwrap()
            .contains("BoardProof Verification Report")
    );
    assert!(
        fs::read_to_string(&json_out)
            .unwrap()
            .contains("boardproof.report.v1")
    );
}

#[test]
fn waivers_as_of_expiry_and_strict_waivers_behave_deterministically() {
    for (date, valid) in [
        ("+202-+1-+1", false),
        ("1900-02-29", false),
        ("2025-02-29", false),
        ("2000-02-29", true),
        ("2024-02-29", true),
    ] {
        let output = boardproof_bin()
            .args(["check", "--as-of", date, "--fail-on", "none"])
            .arg(fixture_path("compat/kicad10_usb_breakout/board.kicad_pcb"))
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if valid { 0 } else { 2 }),
            "{date}"
        );
    }

    let tmp = TempDir::new("waivers");
    let board = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let cfg_path = tmp.path().join("boardproof.toml");

    fs::write(
        &cfg_path,
        r#"
schema_version = 1

[[waivers]]
rule = "RP-001"
nets = ["USB_DP"]
reason = "Prototype rev A accepted after bench EMI check."
author = "tfull"
expires = "2026-12-31"

[[waivers]]
rule = "DFM-011"
reason = "Unused waiver to verify --strict-waivers warning."
"#,
    )
    .unwrap();

    // Before expiry (`--as-of 2026-12-06`): RP-001 is waived -> Exit Code 0!
    let before = boardproof_bin()
        .args([
            "check",
            board.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "--as-of",
            "2026-12-06",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(before.status.code(), Some(0));
    let before_json: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(before_json["summary"]["errors"], 0);
    assert_eq!(before_json["summary"]["waived"], 1);
    assert_eq!(before_json["waived_diagnostics"][0]["rule_id"], "RP-001");

    // Before expiry + `--strict-waivers` + `--fail-on warning`: unused DFM-011 waiver triggers Exit Code 1!
    let strict = boardproof_bin()
        .args([
            "check",
            board.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "--as-of",
            "2026-12-06",
            "--strict-waivers",
            "--fail-on",
            "warning",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(strict.status.code(), Some(1));
    let strict_json: serde_json::Value = serde_json::from_slice(&strict.stdout).unwrap();
    assert_eq!(strict_json["summary"]["warnings"], 1);
    assert_eq!(strict_json["diagnostics"][0]["rule_id"], "WAIVER-UNUSED");

    // After expiry (`--as-of 2027-01-01`): RP-001 is NOT waived (error) AND WAIVER-EXPIRED warning emitted -> Exit Code 1!
    let after = boardproof_bin()
        .args([
            "check",
            board.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "--as-of",
            "2027-01-01",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(after.status.code(), Some(1));
    let after_json: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(after_json["summary"]["errors"], 1);
    assert_eq!(after_json["summary"]["warnings"], 1);
    assert_eq!(after_json["summary"]["waived"], 0);
    assert_eq!(after_json["diagnostics"][0]["rule_id"], "RP-001");
    assert_eq!(after_json["diagnostics"][1]["rule_id"], "WAIVER-EXPIRED");
    let expired: boardproof_rules::Diagnostic =
        serde_json::from_value(after_json["diagnostics"][1].clone()).unwrap();
    assert!(matches!(
        expired.metrics["waiver_index"],
        boardproof_rules::MetricValue::Int(_)
    ));
}

#[test]
fn project_entry_resolves_multi_project_dir_and_explicit_file_overrides_entry() {
    let tmp = TempDir::new("entry_override");
    let clean_src = fixture_path("rp/rp001_usb_crosses_bcu_split/clean.kicad_pcb");
    let split_src = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");

    let clean_dst = tmp.path().join("clean.kicad_pcb");
    let split_dst = tmp.path().join("split.kicad_pcb");
    fs::copy(&clean_src, &clean_dst).unwrap();
    fs::copy(&split_src, &split_dst).unwrap();

    // Without config, directory with 2 .kicad_pcb files is ambiguous -> Exit Code 2!
    let ambig = boardproof_bin()
        .args(["check", tmp.path().to_str().unwrap(), "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(ambig.status.code(), Some(2));

    // With `[project].entry = "clean.kicad_pcb"`, directory check succeeds with Exit Code 0!
    fs::write(
        tmp.path().join("boardproof.toml"),
        "schema_version = 1\n[project]\nentry = \"clean.kicad_pcb\"\n",
    )
    .unwrap();

    let via_entry = boardproof_bin()
        .args(["check", tmp.path().to_str().unwrap(), "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(via_entry.status.code(), Some(0));

    // Explicit CLI file target (`split.kicad_pcb`) overrides `[project].entry` -> Exit Code 1!
    let explicit = boardproof_bin()
        .args([
            "check",
            split_dst.to_str().unwrap(),
            "--format",
            "json",
            "--verbose",
        ])
        .output()
        .unwrap();
    assert_eq!(explicit.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&explicit.stderr).contains("overrides [project].entry"));
}

#[test]
fn explicit_directory_keeps_ancestor_settings_and_selects_its_own_board() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    for dir in [&a, &b] {
        fs::create_dir(dir).unwrap();
    }
    fs::copy(
        fixture_path("rp/rp001_usb_crosses_bcu_split/clean.kicad_pcb"),
        a.join("clean.kicad_pcb"),
    )
    .unwrap();
    fs::copy(
        fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb"),
        b.join("split.kicad_pcb"),
    )
    .unwrap();
    fs::write(
        root.path().join(".boardproof.toml"),
        "[project]\nentry='a/clean.kicad_pcb'\n[dfm]\nfab_profile='pcbway-2l-1oz'\n",
    )
    .unwrap();
    for (cwd, target, code, entry) in [
        (root.path(), None, 0, "a/clean.kicad_pcb"),
        (root.path(), Some("a"), 0, "a/clean.kicad_pcb"),
        (root.path(), Some("b"), 1, "b/split.kicad_pcb"),
        (b.as_path(), Some("."), 1, "b/split.kicad_pcb"),
        (
            root.path(),
            Some("b/split.kicad_pcb"),
            1,
            "b/split.kicad_pcb",
        ),
    ] {
        let run = boardproof_bin()
            .current_dir(cwd)
            .args(["check", "--engines", "rp", "--format", "json"])
            .args(target)
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(code), "{target:?}");
        let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(report["project"]["entry"], entry);
        assert_eq!(report["project"]["fab_profiles"][0], "pcbway-2l-1oz");
        assert_eq!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["rule_id"] == "RP-001"),
            code == 1
        );
    }
    fs::copy(a.join("clean.kicad_pcb"), b.join("second.kicad_pcb")).unwrap();
    assert_eq!(
        boardproof_bin()
            .current_dir(root.path())
            .args(["check", "b"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn bare_target_protects_differently_named_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let schematic = dir.path().join("sibling.kicad_sch");
    fs::copy(
        fixture_path("compat/kicad10_usb_breakout/board.kicad_pcb"),
        &board,
    )
    .unwrap();
    fs::copy(
        fixture_path("compat/kicad10_power_stage/main.kicad_sch"),
        &schematic,
    )
    .unwrap();
    let expected = fs::read(&schematic).unwrap();
    fs::create_dir(dir.path().join("reports")).unwrap();
    let alias = dir.path().join("reports/schematic.html");
    fs::hard_link(&schematic, &alias).unwrap();
    for target in ["board.kicad_pcb", "./board.kicad_pcb"] {
        let result = boardproof_bin()
            .current_dir(dir.path())
            .args([
                "check",
                target,
                "--json-out",
                "first.json",
                "--html-out",
                "reports/schematic.html",
            ])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{target}");
        assert!(!dir.path().join("first.json").exists());
        assert!(same_file::is_same_file(&alias, &schematic).unwrap());
        assert_eq!(fs::read(&schematic).unwrap(), expected);
    }
}

#[cfg(unix)]
#[test]
fn output_preflight_resolves_linked_and_uncreated_destinations() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("nested/inside")).unwrap();
    symlink("nested/inside", root.join("link")).unwrap();
    symlink("missing.kicad_sch", root.join("future.txt")).unwrap();
    symlink("loop-b", root.join("loop-a")).unwrap();
    symlink("loop-a", root.join("loop-b")).unwrap();
    let board = fixture_path("compat/kicad10_usb_breakout/board.kicad_pcb");
    let check = |first: &str, second: &str| {
        boardproof_bin()
            .current_dir(root)
            .arg("check")
            .arg(&board)
            .args([
                "--json-out",
                first,
                "--html-out",
                second,
                "--fail-on",
                "none",
            ])
            .output()
            .unwrap()
    };
    for (a, b) in [
        ("nested/new", "link/../new"),
        ("first", "future.txt"),
        ("first", "loop-a"),
    ] {
        assert_eq!(check(a, b).status.code(), Some(2), "{a}, {b}");
        assert!(!root.join(a).exists());
    }
    assert!(root.join("future.txt").is_symlink());
    assert!(!root.join("missing.kicad_sch").exists());
    assert_eq!(check("nested/new", "other").status.code(), Some(0));
}

#[cfg(unix)]
#[test]
fn safe_report_link_preserves_its_referent_and_null_accepts_reports() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let board = fixture_path("compat/kicad10_usb_breakout/board.kicad_pcb");
    let check = |out: &str| {
        boardproof_bin()
            .current_dir(root)
            .arg("check")
            .arg(&board)
            .args(["--format", "json", "--json-out", out, "--fail-on", "none"])
            .output()
            .unwrap()
    };
    let data = root.join("current.json");
    fs::write(&data, "previous").unwrap();
    symlink("current.json", root.join("latest")).unwrap();
    let result = check("latest");
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(
        fs::read_link(root.join("latest")).unwrap(),
        Path::new("current.json")
    );
    assert_eq!(fs::read(&data).unwrap(), result.stdout);
    let mut perms = fs::metadata(&data).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&data, perms).unwrap();
    assert_eq!(check("latest").status.code(), Some(3));
    assert_eq!(fs::read(&data).unwrap(), result.stdout);
    symlink(&board, root.join("protected")).unwrap();
    assert_eq!(check("protected").status.code(), Some(2));
    let _socket = std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
    assert_eq!(check("socket").status.code(), Some(3));
    assert!(
        fs::metadata(root.join("socket"))
            .unwrap()
            .file_type()
            .is_socket()
    );
    let sink = check("/dev/null");
    assert_eq!(sink.status.code(), Some(0));
    assert_eq!(sink.stdout, result.stdout);
    use std::os::unix::fs::FileTypeExt;
    assert!(
        fs::metadata("/dev/null")
            .unwrap()
            .file_type()
            .is_char_device()
    );
}

#[test]
fn init_uses_schematic_and_board_nets_in_stable_order() {
    let root = tempfile::tempdir().unwrap();
    let board = fs::read(fixture_path("compat/kicad10_usb_breakout/board.kicad_pcb")).unwrap();
    let sch = fs::read(fixture_path("compat/kicad10_power_stage/main.kicad_sch")).unwrap();
    let init = |entry: &str| {
        let result = boardproof_bin()
            .current_dir(root.path())
            .args(["init", entry, "--force"])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let src = fs::read_to_string(root.path().join("boardproof.toml")).unwrap();
        boardproof_config::load_config_from_str("boardproof.toml", &src).unwrap();
        src
    };
    fs::write(root.path().join("main.kicad_sch"), &sch).unwrap();
    let from_sch = init("main.kicad_sch");
    assert!(
        from_sch.contains("GNDA")
            && from_sch.contains("+3V3_ANA")
            && from_sch.contains("12V_MOTOR")
    );
    fs::write(root.path().join("usb.kicad_pcb"), &board).unwrap();
    assert!(init("usb.kicad_pcb").contains("USB_VBUS"));
    fs::copy(
        fixture_path("compat/v01_same_board_kicad9_vs_10/kicad10/board.kicad_pcb"),
        root.path().join("data.kicad_pcb"),
    )
    .unwrap();
    let from_board = init("data.kicad_pcb");
    let parsed = boardproof_config::load_config_from_str("boardproof.toml", &from_board).unwrap();
    assert!(
        parsed
            .return_path
            .high_speed_nets
            .iter()
            .any(|n| n == "USB_DP")
    );
    fs::write(root.path().join("main.kicad_pcb"), &board).unwrap();
    let both = init("main.kicad_pcb");
    assert!(both.contains("GNDA") && both.contains("GND") && both.contains("+3V3_ANA"));
    assert_eq!(both.matches("# [nets.\"USB_VBUS\"]").count(), 1);
    assert_eq!(fs::read(root.path().join("main.kicad_sch")).unwrap(), sch);
    assert_eq!(fs::read(root.path().join("main.kicad_pcb")).unwrap(), board);
    // Reorder complete native schematic declarations in a fresh temporary project.
    let reordered = tempfile::tempdir().unwrap();
    let source = std::str::from_utf8(&sch).unwrap();
    let doc = boardproof_sexpr::parse(source).unwrap();
    let labels: Vec<_> = doc
        .roots()
        .next()
        .unwrap()
        .children()
        .filter(|n| n.is_list("global_label"))
        .collect();
    assert!(labels.len() > 2);
    let mut reversed = source.to_owned();
    for (old, new) in labels.iter().zip(labels.iter().rev()).rev() {
        let offset = old.span().offset;
        reversed.replace_range(offset..offset + old.raw().len(), new.raw());
    }
    fs::write(reordered.path().join("main.kicad_sch"), reversed).unwrap();
    fs::write(reordered.path().join("main.kicad_pcb"), board).unwrap();
    let output = boardproof_bin()
        .current_dir(reordered.path())
        .args(["init", "main.kicad_pcb"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        fs::read(reordered.path().join("boardproof.toml")).unwrap(),
        both.as_bytes()
    );
}

#[test]
fn bad_config_and_rule_filters_enforce_strict_exit_codes() {
    let tmp = TempDir::new("bad_cfg");
    let board = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let bad_cfg = tmp.path().join("boardproof.toml");
    fs::write(&bad_cfg, "[thermal]\nmax_temp_rise_cc = 20.0\n").unwrap();

    let out = boardproof_bin()
        .args([
            "check",
            board.to_str().unwrap(),
            "--config",
            bad_cfg.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Did you mean \"max_temp_rise_c\"?"));

    // `--disable-rule RP-001` silences the finding -> Exit Code 0!
    let disabled = boardproof_bin()
        .args([
            "check",
            board.to_str().unwrap(),
            "--disable-rule",
            "RP-001",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(disabled.status.code(), Some(0));

    // Conflicting `--pcb-only --sch-only` -> Exit Code 2!
    let conflict = boardproof_bin()
        .args(["check", board.to_str().unwrap(), "--pcb-only", "--sch-only"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2));

    // Invalid `--as-of` -> Exit Code 2!
    let bad_date = boardproof_bin()
        .args(["check", board.to_str().unwrap(), "--as-of", "2026-02-30"])
        .output()
        .unwrap();
    assert_eq!(bad_date.status.code(), Some(2));
}

#[test]
fn output_path_safety_blocks_design_files_configs_duplicates_and_hardlinks() {
    let tmp = TempDir::new("safety");
    let src_board = fixture_path("rp/rp001_usb_crosses_bcu_split/clean.kicad_pcb");
    let board_copy = tmp.path().join("board.kicad_pcb");
    fs::copy(&src_board, &board_copy).unwrap();
    let original_bytes = fs::read(&board_copy).unwrap();

    // 1. Unconditional KiCad design-file extension guard (even on non-existent other file and in --pcb-only mode).
    for ext in [
        "kicad_pro",
        "kicad_pcb",
        "kicad_sch",
        "kicad_dru",
        "kicad_sym",
        "kicad_mod",
        "kicad_prl",
        "KICAD_PCB",
    ] {
        let bad_out = tmp.path().join(format!("other.{ext}"));
        let res = boardproof_bin()
            .args([
                "check",
                board_copy.to_str().unwrap(),
                "--pcb-only",
                "--json-out",
                bad_out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(res.status.code(), Some(2), "ext={ext} must be rejected");
        assert!(!bad_out.exists(), "ext={ext} must not be created");
    }

    // 2. BoardProof config filename guard (`boardproof.toml` and `.boardproof.toml`).
    for name in ["boardproof.toml", ".boardproof.toml", "BoardProof.TOML"] {
        let bad_out = tmp.path().join(name);
        let res = boardproof_bin()
            .args([
                "check",
                board_copy.to_str().unwrap(),
                "--markdown-out",
                bad_out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(res.status.code(), Some(2), "name={name} must be rejected");
        assert!(!bad_out.exists(), "name={name} must not be created");
    }

    // 3. Duplicate `--*-out` destination guard (lexical/relative equivalence).
    let out_a = tmp.path().join("dup.json");
    let out_b = tmp.path().join(".").join("dup.json");
    let dup = boardproof_bin()
        .args([
            "check",
            board_copy.to_str().unwrap(),
            "--json-out",
            out_a.to_str().unwrap(),
            "--sarif-out",
            out_b.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(dup.status.code(), Some(2));
    assert!(!out_a.exists());

    // 4. Hard-link alias collision guard (`same-file`): hard link a `.json` file to `board.kicad_pcb`.
    let hardlink_alias = tmp.path().join("disguised_report.json");
    if fs::hard_link(&board_copy, &hardlink_alias).is_ok() {
        let hl_res = boardproof_bin()
            .args([
                "check",
                board_copy.to_str().unwrap(),
                "--json-out",
                hardlink_alias.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(hl_res.status.code(), Some(2));
        // Original board file MUST remain completely untouched!
        assert_eq!(fs::read(&board_copy).unwrap(), original_bytes);
    }

    // 5. Symlink collision guard (when OS permissions allow symlink creation).
    let symlink_alias = tmp.path().join("symlink_report.json");
    #[cfg(unix)]
    let symlink_created = std::os::unix::fs::symlink(&board_copy, &symlink_alias).is_ok();
    #[cfg(windows)]
    let symlink_created = std::os::windows::fs::symlink_file(&board_copy, &symlink_alias).is_ok();
    if symlink_created {
        let sl_res = boardproof_bin()
            .args([
                "check",
                board_copy.to_str().unwrap(),
                "--json-out",
                symlink_alias.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(sl_res.status.code(), Some(2));
        assert_eq!(fs::read(&board_copy).unwrap(), original_bytes);
    }
}

#[test]
fn schematic_cycles_and_legacy_files_report_input_errors() {
    let dir = TempDir::new("schematic_errors");
    let path = dir.path().join("main.kicad_sch");
    let cycle = r#"(kicad_sch (version 20250114) (uuid root)
        (sheet (uuid child) (property "Sheetname" "Recursive") (property "Sheetfile" "main.kicad_sch")))"#;
    for (file, source, expected) in [
        (path.clone(), cycle, "circular sheet reference"),
        (
            path.clone(),
            "(kicad_sch (version 20211123))",
            "unsupported legacy",
        ),
        (
            path.with_extension("sch"),
            "EESchema Schematic File Version 4",
            "unsupported legacy",
        ),
        (path, "(kicad_sch (", "line"),
    ] {
        fs::write(&file, source).unwrap();
        let output = boardproof_bin()
            .args(["check", "--sch-only"])
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{:?}",
            output.stderr
        );
        assert_eq!(fs::read_to_string(file).unwrap(), source);
    }
}

#[test]
fn forced_init_replaces_link_entries_without_writing_through_them() {
    let tmp = TempDir::new("init_link");
    let board = tmp.path().join("board.kicad_pcb");
    fs::copy(
        fixture_path("rp/rp001_usb_crosses_bcu_split/clean.kicad_pcb"),
        &board,
    )
    .unwrap();
    let original = fs::read(&board).unwrap();
    let config = tmp.path().join("boardproof.toml");
    fs::hard_link(&board, &config).unwrap();
    let run = || {
        boardproof_bin()
            .args(["init", "--force"])
            .arg(&board)
            .output()
            .unwrap()
    };
    assert!(run().status.success());
    assert_eq!(fs::read(&board).unwrap(), original);
    assert!(!same_file::is_same_file(&board, &config).unwrap());
    assert!(run().status.success());
    fs::remove_file(&config).unwrap();
    #[cfg(windows)]
    let link = std::os::windows::fs::symlink_file(&board, &config);
    #[cfg(unix)]
    let link = std::os::unix::fs::symlink(&board, &config);
    if link.is_ok() {
        assert!(run().status.success());
        assert_eq!(fs::read(&board).unwrap(), original);
        assert!(!config.is_symlink());
    }
}

#[test]
fn variant_selection_validates_and_uses_declared_spelling() {
    let project = fixture_path("compat/kicad10_variants_dnp_board/main.kicad_pro");
    let tmp = TempDir::new("variant");
    let config = tmp.path().join("boardproof.toml");
    fs::write(&config, "[project]\nvariant='Prototpye'").unwrap();
    let check = |args: &[&str]| {
        boardproof_bin()
            .arg("check")
            .arg(&project)
            .arg("--config")
            .arg(&config)
            .args(["--format", "json", "--engines", "rp"])
            .args(args)
            .output()
            .unwrap()
    };
    for args in [&[][..], &["--variant", "Prototpye"]] {
        let result = check(args);
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("Prototype"));
    }
    for (input, expected) in [("prototype", "Prototype"), ("DEFAULT", "default")] {
        let result = check(&["--variant", input]);
        assert!(result.status.success());
        let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["project"]["variant"], expected);
    }
}

#[test]
fn ancestor_project_reports_are_checkout_independent() {
    let report = |root: &Path, format: &str| {
        let hw = root.join("hardware");
        fs::create_dir_all(&hw).unwrap();
        let board = hw.join("split.kicad_pcb");
        if !board.exists() {
            fs::copy(
                fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb"),
                board,
            )
            .unwrap();
            fs::write(root.join(".boardproof.toml"),
                "[project]\nentry='hardware/split.kicad_pcb'\n[[waivers]]\nrule='RP-001'\nreason='Old waiver example'\nexpires='2020-01-01'").unwrap();
        }
        let output = boardproof_bin()
            .current_dir(hw)
            .args(["check", ".", "--format", format, "--as-of", "2025-01-02"])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let a = TempDir::new("checkout_a");
    let b = TempDir::new("checkout_b");
    for format in ["json", "sarif", "terminal", "markdown"] {
        let result = report(a.path(), format);
        assert_eq!(result, report(b.path(), format));
        if format == "json" {
            let json: serde_json::Value = serde_json::from_slice(&result).unwrap();
            assert_eq!(json["project"]["entry"], "hardware/split.kicad_pcb");
            assert!(
                json["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["location"]["file"] == ".boardproof.toml")
            );
        }
    }
}

#[test]
fn init_saves_manufacturer_and_check_can_preview_another_process() {
    let temp = TempDir::new("fab");
    let board = temp.path().join("board.kicad_pcb");
    fs::copy(fixture_path("dfm/jlcpcb_4l/board.kicad_pcb"), &board).unwrap();
    let init = boardproof_bin()
        .args(["init", "--fab", "jlcpcb", "--silkscreen", "high-precision"])
        .arg(&board)
        .output()
        .unwrap();
    assert!(init.status.success());
    let saved = fs::read_to_string(temp.path().join("boardproof.toml")).unwrap();
    for (args, expected) in [
        (&[][..], "high-precision"),
        (&["--silkscreen", "standard"][..], "standard"),
    ] {
        let run = boardproof_bin()
            .args(["check", "--format", "json", "--html-out"])
            .arg(temp.path().join("report.html"))
            .args(args)
            .arg(&board)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(report["project"]["silkscreen"], expected);
        assert_eq!(report["project"]["fab_profiles"][0], "jlcpcb-4l-1oz");
        let html = fs::read_to_string(temp.path().join("report.html")).unwrap();
        assert!(html.contains(&format!("jlcpcb-4l-1oz · {expected} silkscreen")));
    }
    assert_eq!(
        fs::read_to_string(temp.path().join("boardproof.toml")).unwrap(),
        saved
    );
}
