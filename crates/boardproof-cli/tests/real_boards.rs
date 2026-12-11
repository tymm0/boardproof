//! Real-world open-source KiCad 8/9/10 smoke, determinism, baseline, and seeded
//! defect mutation tests.
//!
//! Every board under `tests/corpus/smoke/` is a real, permissively licensed
//! (`MIT`) public KiCad project with its upstream license and pinned commit SHA
//! recorded in `tests/corpus/smoke/MANIFEST.json`.

mod common;

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn boardproof_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_boardproof"))
}

fn smoke_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("tests/corpus/smoke")
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create temp board dir");
    for entry in fs::read_dir(src).expect("read smoke board dir") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file type");
        let dest = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), &dest).expect("copy board file");
        }
    }
}

fn rule_counts(report: &Value) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for diag in report["diagnostics"].as_array().expect("diagnostics array") {
        let id = diag["rule_id"].as_str().expect("rule_id").to_owned();
        *counts.entry(id).or_insert(0) += 1;
    }
    counts
}

fn run_json(target: &Path, extra_args: &[&str]) -> (i32, Value, Vec<u8>) {
    let out = boardproof_bin()
        .env("RAYON_NUM_THREADS", "1")
        .args(["check", "--fab", "jlcpcb"])
        .arg(target)
        .args(["--format", "json", "--as-of", "2026-12-01"])
        .args(extra_args)
        .output()
        .expect("execute boardproof check");
    let code = out.status.code().expect("process exit code");
    assert!(
        matches!(code, 0 | 1),
        "real board {} failed with exit code {code}:\n{}",
        target.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let report = common::checked_report(&out.stdout);
    (code, report, out.stdout)
}

#[test]
fn real_boards_manifest_and_upstream_licenses_are_complete() {
    let root = smoke_root();
    let manifest_raw = fs::read_to_string(root.join("MANIFEST.json")).expect("read MANIFEST.json");
    let entries: Vec<Value> = serde_json::from_str(&manifest_raw).expect("parse MANIFEST.json");
    assert!(
        entries.len() >= 6,
        "expected at least 6 vendored real boards, found {}",
        entries.len()
    );

    let mut saw_2l = false;
    let mut saw_4l = false;
    let mut saw_kicad_9 = false;
    let mut saw_kicad_10 = false;

    for item in &entries {
        let id = item["id"].as_str().expect("id");
        let license = item["license"].as_str().expect("license");
        assert!(
            matches!(
                license,
                "MIT" | "Apache-2.0" | "BSD-2-Clause" | "BSD-3-Clause" | "CERN-OHL-P-2.0"
            ),
            "board {id} must use a permissive license, got {license}"
        );
        let entry_path = root.join(item["entry"].as_str().expect("entry"));
        assert!(
            entry_path.is_file(),
            "missing vendored entry file for {id}: {}",
            entry_path.display()
        );
        let lic_path = root.join(id).join("LICENSE.upstream");
        assert!(
            lic_path.is_file() && fs::metadata(&lic_path).unwrap().len() > 20,
            "missing upstream license file for {id}: {}",
            lic_path.display()
        );
        let layers = item["copper_layers"].as_u64().expect("copper_layers");
        if layers == 2 {
            saw_2l = true;
        }
        if layers >= 4 {
            saw_4l = true;
        }
        for v in item["pcb_versions"].as_array().expect("pcb_versions") {
            let s = v.as_str().unwrap();
            if s.starts_with("2024") || s.starts_with("2025") {
                saw_kicad_9 = true;
            }
            if s.starts_with("2026") {
                saw_kicad_10 = true;
            }
        }
    }

    assert!(saw_2l, "smoke corpus must cover 2-layer real boards");
    assert!(saw_4l, "smoke corpus must cover 4+ layer real boards");
    assert!(saw_kicad_9, "smoke corpus must cover KiCad 9 real boards");
    assert!(saw_kicad_10, "smoke corpus must cover KiCad 10 real boards");
}

#[test]
fn real_boards_parse_cleanly_deterministically_and_match_rule_baselines() {
    let root = smoke_root();
    let manifest_raw = fs::read_to_string(root.join("MANIFEST.json")).expect("read MANIFEST.json");
    let entries: Vec<Value> = serde_json::from_str(&manifest_raw).expect("parse MANIFEST.json");

    // Exact per-rule hit-count baselines on real hardware so accidental heuristic
    // regressions (false-positive storms or silent recall drops) fail CI immediately.
    let expected_baselines: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::from([
        (
            "asynchronous_spdif_mixer",
            BTreeMap::from([
                ("DFM-001", 2),
                ("DFM-004", 16),
                ("DFM-008", 1255),
                ("DFM-009", 103),
                ("EE-002", 11),
                ("EE-004", 2),
                ("EE-008", 2),
                ("EE-012", 2),
                ("RP-001", 57),
                ("RP-002", 29),
                ("RP-003", 15),
                ("RP-004", 1),
                ("THM-005", 1),
            ]),
        ),
        (
            "pcb_dev_fpga_ice40",
            BTreeMap::from([
                ("DFM-004", 28),
                ("DFM-008", 203),
                ("DFM-012", 1),
                ("EE-002", 6),
                ("EE-008", 2),
                ("EE-012", 158),
                ("THM-005", 1),
            ]),
        ),
        (
            "plant133",
            BTreeMap::from([
                ("DFM-005", 17),
                ("DFM-008", 312),
                ("DFM-009", 30),
                ("DFM-011", 7),
                ("EE-004", 2),
                ("THM-005", 1),
            ]),
        ),
        (
            "bldc_motor",
            BTreeMap::from([
                ("DFM-002", 4),
                ("DFM-004", 12),
                ("DFM-006", 1),
                ("DFM-007", 13),
                ("DFM-008", 315),
                ("DFM-009", 20),
                ("DFM-010", 27),
                ("DFM-011", 9),
                ("EE-002", 2),
                ("EE-003", 1),
                ("THM-005", 1),
            ]),
        ),
        (
            "ultrasound_imaging_system",
            BTreeMap::from([
                ("DFM-008", 594),
                ("DFM-009", 18),
                ("DFM-011", 6),
                ("EE-002", 1),
                ("EE-010", 1),
            ]),
        ),
        (
            "reflow",
            BTreeMap::from([
                ("DFM-005", 4),
                ("DFM-007", 12),
                ("DFM-008", 220),
                ("DFM-009", 15),
                ("EE-002", 2),
                ("EE-005", 2),
                ("EE-008", 2),
                ("EE-010", 1),
                ("EE-012", 95),
                ("RP-001", 21),
                ("RP-002", 3),
                ("RP-003", 10),
                ("THM-003", 1),
                ("THM-005", 1),
            ]),
        ),
    ]);

    for item in &entries {
        let id = item["id"].as_str().expect("id");
        let entry = root.join(item["entry"].as_str().expect("entry"));

        // On representative 2L and 4L real boards, run multi-format output at
        // RAYON_NUM_THREADS=1 vs 8 directly and reuse the 1-thread JSON report
        // for the baseline check (avoiding a redundant third execution).
        let report = if matches!(id, "plant133" | "asynchronous_spdif_mixer") {
            let tmp = tempfile::tempdir().expect("tempdir");
            let out_dir_1 = tmp.path().join("t1");
            let out_dir_8 = tmp.path().join("t8");
            fs::create_dir_all(&out_dir_1).unwrap();
            fs::create_dir_all(&out_dir_8).unwrap();

            let mut outputs = Vec::new();
            for (threads, dir) in [("1", &out_dir_1), ("8", &out_dir_8)] {
                let run = boardproof_bin()
                    .env("RAYON_NUM_THREADS", threads)
                    .args(["check", "--fab", "jlcpcb", entry.to_str().unwrap()])
                    .args(["--format", "terminal", "--color", "never"])
                    .args(["--as-of", "2026-12-01"])
                    .args(["--json-out", dir.join("report.json").to_str().unwrap()])
                    .args(["--sarif-out", dir.join("report.sarif").to_str().unwrap()])
                    .args(["--html-out", dir.join("report.html").to_str().unwrap()])
                    .args(["--markdown-out", dir.join("report.md").to_str().unwrap()])
                    .output()
                    .expect("run multi-format real-board check");
                assert!(
                    matches!(run.status.code(), Some(0 | 1)),
                    "real board {id} failed: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                outputs.push((
                    run.stdout,
                    fs::read(dir.join("report.json")).unwrap(),
                    fs::read(dir.join("report.sarif")).unwrap(),
                    fs::read(dir.join("report.html")).unwrap(),
                    fs::read(dir.join("report.md")).unwrap(),
                ));
            }
            assert_eq!(outputs[0].0, outputs[1].0, "terminal determinism on {id}");
            assert_eq!(outputs[0].1, outputs[1].1, "json determinism on {id}");
            assert_eq!(outputs[0].2, outputs[1].2, "sarif determinism on {id}");
            assert_eq!(outputs[0].3, outputs[1].3, "html determinism on {id}");
            assert_eq!(outputs[0].4, outputs[1].4, "markdown determinism on {id}");

            // Validate offline interactive HTML/SVG viewer output on real boards.
            let html_text = std::str::from_utf8(&outputs[0].3).expect("utf-8 html");
            for token in [
                "<svg id=\"bp-svg\"",
                "id=\"layer-f-cu\"",
                "id=\"layer-b-cu\"",
                "id=\"layer-edge-cuts\"",
                "id=\"layer-overlays\"",
                "Rule Pass/Fail Matrix (33 Core Rules)",
                "Waived Findings Audit Drawer",
            ] {
                assert!(
                    html_text.contains(token),
                    "real-board HTML report for {id} missing `{token}`"
                );
            }
            let without_svg_ns = html_text.replace("xmlns=\"http://www.w3.org/2000/svg\"", "");
            assert!(
                !without_svg_ns.contains("http://"),
                "external http link in {id} HTML"
            );
            assert!(
                !without_svg_ns.contains("https://"),
                "external https link in {id} HTML"
            );
            assert!(
                !html_text.contains("viewBox=\"NaN"),
                "NaN viewBox in {id} HTML"
            );

            // Validate SARIF 2.1.0 structural invariants on real hardware output.
            let sarif: Value = serde_json::from_slice(&outputs[0].2).expect("parse SARIF");
            assert_eq!(sarif["version"], "2.1.0");
            let run = &sarif["runs"][0];
            let driver_rules = run["tool"]["driver"]["rules"]
                .as_array()
                .expect("driver.rules");
            for res in run["results"].as_array().expect("results") {
                let rule_id = res["ruleId"].as_str().expect("result.ruleId");
                let rule_index = res["ruleIndex"].as_u64().expect("result.ruleIndex") as usize;
                assert_eq!(
                    driver_rules[rule_index]["id"].as_str(),
                    Some(rule_id),
                    "SARIF ruleIndex mismatch on {id}"
                );
                for loc in res["locations"].as_array().into_iter().flatten() {
                    let phys = &loc["physicalLocation"];
                    let uri = phys["artifactLocation"]["uri"].as_str().unwrap();
                    assert!(!uri.contains('\\'), "Windows backslash in SARIF URI: {uri}");
                    if let Some(line) = phys["region"]["startLine"].as_u64() {
                        assert!(line >= 1, "SARIF startLine must be >= 1 on {id}");
                    }
                }
            }
            common::checked_report(&outputs[0].1)
        } else {
            let (_code, report, _bytes) = run_json(&entry, &[]);
            report
        };

        let expected_layers = item["copper_layers"].as_u64().expect("copper_layers");
        assert_eq!(
            report["project"]["copper_layers"].as_u64(),
            Some(expected_layers),
            "copper layer count mismatch on real board {id}"
        );

        let actual: BTreeMap<String, usize> = rule_counts(&report);
        let expected: BTreeMap<String, usize> = expected_baselines[id]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect();
        assert_eq!(
            actual, expected,
            "rule count baseline changed on real board {id}"
        );
    }
}

#[test]
fn real_boards_seeded_defect_mutations_are_detected() {
    let root = smoke_root();

    // 1. Seeded DFM-001 (narrow copper trace) on real 2-layer board `asynchronous_spdif_mixer`.
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("spdif");
        copy_dir_all(&root.join("asynchronous_spdif_mixer"), &dir);
        let entry = dir.join("MIxer_SPDIF_V1.0.kicad_pro");
        let (_, base_report, _) = run_json(&entry, &["--engines", "dfm"]);
        let base_dfm001 = rule_counts(&base_report)
            .get("DFM-001")
            .copied()
            .unwrap_or(0);

        let pcb_path = dir.join("MIxer_SPDIF_V1.0.kicad_pcb");
        let pcb = fs::read_to_string(&pcb_path).unwrap();
        let mutated = pcb.replacen("(width 0.25)", "(width 0.08)", 1);
        assert_ne!(pcb, mutated, "expected a 0.25 mm segment in spdif PCB");
        fs::write(&pcb_path, mutated).unwrap();

        let (_, mut_report, _) = run_json(&entry, &["--engines", "dfm"]);
        let mut_dfm001 = rule_counts(&mut_report)
            .get("DFM-001")
            .copied()
            .unwrap_or(0);
        assert_eq!(
            mut_dfm001,
            base_dfm001 + 1,
            "narrowing a real 0.25 mm trace to 0.08 mm must add 1 DFM-001 finding"
        );
    }

    // 2. Seeded DFM-012 (broken Edge.Cuts outline) on real 4-layer board `plant133`.
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plant_outline");
        copy_dir_all(&root.join("plant133"), &dir);
        let entry = dir.join("Plant1337.kicad_pro");
        let (_, base_report, _) = run_json(&entry, &["--engines", "dfm"]);
        assert_eq!(
            rule_counts(&base_report)
                .get("DFM-012")
                .copied()
                .unwrap_or(0),
            0,
            "unmutated plant133 must have a closed Edge.Cuts outline"
        );

        let pcb_path = dir.join("Plant1337.kicad_pcb");
        let pcb = fs::read_to_string(&pcb_path).unwrap();
        let mutated = pcb.replacen(r#"(layer "Edge.Cuts")"#, r#"(layer "Eco1.User")"#, 1);
        assert_ne!(pcb, mutated, "expected an Edge.Cuts graphic in plant133");
        fs::write(&pcb_path, mutated).unwrap();

        let (_, mut_report, _) = run_json(&entry, &["--engines", "dfm"]);
        assert!(
            rule_counts(&mut_report)
                .get("DFM-012")
                .copied()
                .unwrap_or(0)
                >= 1,
            "breaking one Edge.Cuts segment on plant133 must trigger DFM-012"
        );
    }

    // 3. Seeded EE-012 (schematic-to-PCB reference drift) on real 4-layer board `plant133`.
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plant_drift");
        copy_dir_all(&root.join("plant133"), &dir);
        let entry = dir.join("Plant1337.kicad_pro");
        let (_, base_report, _) = run_json(&entry, &["--engines", "ee"]);
        assert_eq!(
            rule_counts(&base_report)
                .get("EE-012")
                .copied()
                .unwrap_or(0),
            0,
            "unmutated plant133 must have zero EE-012 drift"
        );

        let pcb_path = dir.join("Plant1337.kicad_pcb");
        let pcb = fs::read_to_string(&pcb_path).unwrap();
        let mutated = pcb.replacen(
            r#"(property "Reference" "Ru1""#,
            r#"(property "Reference" "Ru999""#,
            1,
        );
        assert_ne!(pcb, mutated, "expected footprint Ru1 in plant133");
        fs::write(&pcb_path, mutated).unwrap();

        let (_, mut_report, _) = run_json(&entry, &["--engines", "ee"]);
        assert!(
            rule_counts(&mut_report).get("EE-012").copied().unwrap_or(0) >= 1,
            "renaming real PCB footprint Ru1 -> Ru999 must trigger EE-012"
        );
    }

    // 4. Seeded THM-001 (high-current thermal overload) on real 4-layer board `plant133`.
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plant_thm");
        copy_dir_all(&root.join("plant133"), &dir);
        let entry = dir.join("Plant1337.kicad_pro");
        fs::write(
            dir.join("boardproof.toml"),
            "schema_version = 1\n\n[nets.\"+3.3V\"]\nrole = \"power\"\ncurrent_a = 15.0\n",
        )
        .unwrap();

        let (_, report, _) = run_json(&entry, &["--engines", "thm"]);
        assert!(
            rule_counts(&report).get("THM-001").copied().unwrap_or(0) >= 1,
            "annotating real +3.3V rail with 15 A must trigger THM-001"
        );
    }

    // 5. Seeded EE-011 (MLCC voltage derating) on hierarchical subsheet of `plant133`.
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plant_ee011");
        copy_dir_all(&root.join("plant133"), &dir);
        let entry = dir.join("Plant1337.kicad_pro");
        let subsheet = dir.join("cl33mos.kicad_sch");
        let sch = fs::read_to_string(&subsheet).unwrap();
        let mutated = sch.replace(
            r#"(property "Value" "10uF""#,
            r#"(property "Value" "10uF 4V""#,
        );
        assert_ne!(
            sch, mutated,
            "expected 10uF capacitors in cl33mos.kicad_sch"
        );
        fs::write(&subsheet, mutated).unwrap();

        let (_, report, _) = run_json(&entry, &["--engines", "ee"]);
        assert!(
            rule_counts(&report).get("EE-011").copied().unwrap_or(0) >= 1,
            "underrated 4V capacitor on real +3.3V/+5V rail must trigger EE-011"
        );
    }
}
