use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use boardproof_sexpr::parse;
use serde_json::Value;

const BOARD: &str =
    include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");
const SCHEMATIC: &str =
    include_str!("../../../tests/fixtures/compat/kicad10_stm32_pin_functions/main.kicad_sch");

type Reports = BTreeMap<&'static str, Vec<u8>>;

fn run(dir: &Path, entry: &str, source: &str, threads: &str) -> Reports {
    fs::write(dir.join(entry), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_boardproof"));
    command
        .current_dir(dir)
        .env("RAYON_NUM_THREADS", threads)
        .args(["check", entry, "--color", "never", "--format", "terminal"]);
    let outputs = [
        ("--json-out", "report.json"),
        ("--sarif-out", "report.sarif"),
        ("--html-out", "report.html"),
        ("--markdown-out", "report.md"),
    ];
    for (option, name) in outputs {
        command.args([option, name]);
    }
    let output = command.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut reports = BTreeMap::from([("terminal", output.stdout)]);
    for (_, name) in outputs {
        let path = dir.join(name);
        reports.insert(name, fs::read(&path).unwrap());
        fs::remove_file(path).unwrap();
    }
    reports
}

fn diagnostics(reports: &Reports) -> Vec<Value> {
    let report: Value = serde_json::from_slice(&reports["report.json"]).unwrap();
    report["diagnostics"].as_array().unwrap().clone()
}

fn assert_same_reports(before: &Reports, after: &Reports) {
    for (name, bytes) in before {
        assert!(!bytes.is_empty());
        assert!(after[name] == *bytes, "{name} changed");
    }
}

#[test]
fn rich_board_and_schematic_reports_are_byte_identical_across_thread_counts() {
    for (entry, source) in [("board.kicad_pcb", BOARD), ("main.kicad_sch", SCHEMATIC)] {
        let dir = tempfile::tempdir().unwrap();
        let serial = run(dir.path(), entry, source, "1");
        let findings = diagnostics(&serial);
        let rules: BTreeSet<_> = findings
            .iter()
            .map(|d| d["rule_id"].as_str().unwrap())
            .collect();
        assert!(findings.len() >= 5 && rules.len() >= 2, "{entry}");
        assert_same_reports(&serial, &run(dir.path(), entry, source, "8"));
    }
}

// This fixture's routing declarations contain no multiline strings. Preserve each
// token, including quoted names, while holding diagnostic source lines fixed.
fn one_line(source: &str) -> String {
    source.lines().map(str::trim).collect::<Vec<_>>().join(" ")
}

#[test]
fn permuting_tracks_vias_and_zones_at_fixed_source_lines_preserves_every_report_byte() {
    let doc = parse(BOARD).unwrap();
    let root = doc.roots().next().unwrap();
    let routed: Vec<_> = root
        .children()
        .filter(|n| ["segment", "via", "zone"].iter().any(|tag| n.is_list(tag)))
        .collect();
    for tag in ["segment", "via", "zone"] {
        assert!(routed.iter().any(|n| n.is_list(tag)));
    }
    for pair in routed.windows(2) {
        let end = pair[0].span().offset + pair[0].raw().len();
        assert!(BOARD[end..pair[1].span().offset].trim().is_empty());
    }
    let last = routed.last().unwrap();
    let range = routed[0].span().offset..last.span().offset + last.raw().len();
    let mut declarations: Vec<_> = routed.iter().map(|n| one_line(n.raw())).collect();
    let dir = tempfile::tempdir().unwrap();
    let check = |items: &[String]| {
        let mut source = BOARD.to_owned();
        source.replace_range(range.clone(), &items.join(" "));
        run(dir.path(), "board.kicad_pcb", &source, "1")
    };
    let expected = check(&declarations);
    declarations.reverse();
    for _ in 0..declarations.len() {
        assert_same_reports(&expected, &check(&declarations));
        declarations.rotate_left(1);
    }
}
