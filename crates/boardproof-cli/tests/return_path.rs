mod common;

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    process::{Command, Output},
};

fn check(folder: &str, file: &str, threads: &str) -> Output {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(folder);
    Command::new(env!("CARGO_BIN_EXE_boardproof"))
        .current_dir(dir)
        .env("RAYON_NUM_THREADS", threads)
        .args(["check", file, "--format", "json", "--engines", "rp"])
        .output()
        .unwrap()
}
fn report(folder: &str, file: &str, code: i32) -> Value {
    let first = check(folder, file, "1");
    let second = check(folder, file, "8");
    assert_eq!(
        first.status.code(),
        Some(code),
        "{folder}/{file}: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.status.code(), second.status.code());
    assert_eq!(first.stdout, second.stdout, "{folder}/{file}");
    common::checked_report(&first.stdout)
}

#[test]
fn kicad_9_and_10_save_the_same_crossing() {
    let folder = "compat/v01_same_board_kicad9_vs_10";
    let mut a = report(&format!("{folder}/kicad9"), "board.kicad_pcb", 1);
    let mut b = report(&format!("{folder}/kicad10"), "board.kicad_pcb", 1);
    assert_eq!(a["project"]["kicad_version_detected"], "9");
    assert_eq!(b["project"]["kicad_version_detected"], "10");
    for r in [&mut a, &mut b] {
        r["project"]
            .as_object_mut()
            .unwrap()
            .remove("kicad_version_detected");
    }
    // Each file has different saved header lengths. All other fields must agree.
    assert_eq!(a["diagnostics"][0]["location"]["line"], 137);
    assert_eq!(b["diagnostics"][0]["location"]["line"], 143);
    b["diagnostics"][0]["location"]["line"] = a["diagnostics"][0]["location"]["line"].clone();
    assert_eq!(a, b);
    assert_eq!(a["diagnostics"][0]["metrics"]["gap_length_mm"], 2.0);
    insta::assert_json_snapshot!("kicad_crossing", a["diagnostics"]);
}

#[test]
fn uncached_teardrop_preserves_reference_checks_and_ordinary_fill_warnings() {
    let split =
        include_str!("../../../tests/fixtures/rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let clean =
        include_str!("../../../tests/fixtures/rp/rp001_usb_crosses_bcu_split/clean.kicad_pcb");
    let temp = tempfile::tempdir().unwrap();
    let id = "923074c2-68e8-43ce-9e8a-b082bababd69";
    for (board, attr, state, exit, expected) in [
        (
            split,
            "(attr (teardrop (type padvia)))",
            "uncached_teardrop",
            1,
            vec!["RP-001"],
        ),
        (
            clean,
            "(attr (teardrop (type track_end)))",
            "uncached_teardrop",
            0,
            vec![],
        ),
        (clean, "", "unfilled", 0, vec!["RP-003"]),
    ] {
        let zone = format!(
            r#"(zone (net "GND") (layer "B.Cu") (uuid "{id}") {attr} (polygon (pts (xy 1 -1) (xy 2 -1.1) (xy 2 -0.9))))"#
        );
        let prefix = board.trim_end().strip_suffix(')').unwrap();
        std::fs::write(
            temp.path().join("board.kicad_pcb"),
            format!("{prefix}{zone}\n)"),
        )
        .unwrap();
        let r = report(temp.path().to_str().unwrap(), "board.kicad_pcb", exit);
        assert_eq!(r["project"]["zone_fill_states"][id]["B.Cu"], state);
        assert_eq!(
            r["project"]["unfilled_zones"].as_array().unwrap().len(),
            usize::from(attr.is_empty())
        );
        assert_eq!(
            r["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["rule_id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn a_split_or_reversed_track_keeps_the_complete_lateral_margin_warning() {
    let native =
        include_str!("../../../tests/fixtures/rp/rp001_boundary_interior_end_unref/edge.kicad_pcb");
    let native = native.replace("(start 1 2.95)", "(start 1 2.75)");
    let config = "[return_path]\nedge_proximity_margin_mm = 0.1";
    let baseline = board_report(&native, config, 0);
    assert_eq!(baseline["diagnostics"].as_array().unwrap().len(), 1);
    let prefix =
        r#"(segment (start 5 2.85) (end 1 2.75) (width 0.2) (layer "F.Cu") (net "USB_DP")) "#;
    let split = native.replace(
        "(segment (start 1 2.75) (end 9 2.95)",
        &format!("{prefix}(segment (start 9 2.95) (end 5 2.85)"),
    );
    assert_eq!(
        board_report(&split, config, 0)["diagnostics"],
        baseline["diagnostics"]
    );
}

#[test]
fn two_nearby_pair_gaps_separated_by_ground_remain_asymmetric() {
    let native = include_str!("../../../tests/fixtures/rp/rp004_pair_asymmetry/board.kicad_pcb");
    let board = native
        .replace("(start 4 7) (end 22 7)", "(start 4 2) (end 26 2)")
        .replace("(xy 14 6) (xy 16 6)", "(xy 14 0.5) (xy 16 0.5)")
        .replace(
            "(xy 30 60)",
            "(xy 30 60) (xy 16 60) (xy 16 1.5) (xy 14 1.5) (xy 14 60)",
        );
    let r = board_report(&board, "", 1);
    let ds = r["diagnostics"].as_array().unwrap();
    assert_eq!(ds.iter().filter(|d| d["rule_id"] == "RP-001").count(), 2);
    assert_eq!(
        ds.iter()
            .filter(|d| d["subtype"] == "asymmetric_split")
            .count(),
        1
    );
}

#[test]
fn differential_legs_crossing_one_diagonal_void_remain_symmetric() {
    let template = include_str!("../../../tests/fixtures/rp/rp004_pair_asymmetry/board.kicad_pcb");
    let cfg = "[rules.\"RP-001\"]\nenabled=false\n[rules.\"RP-002\"]\nenabled=false\n[rules.\"RP-003\"]\nenabled=false";
    for sign in [-1, 1] {
        let board = template
            .replace("(start 4 7) (end 22 7)", "(start 4 2) (end 26 2)")
            .replace(
                "(xy 14 -2) (xy 14 6) (xy 16 6) (xy 16 -2)",
                &format!(
                    "(xy {} -2) (xy {} 6) (xy {} 6) (xy {} -2)",
                    14 - 2 * sign,
                    14 + 6 * sign,
                    15 + 6 * sign,
                    15 - 2 * sign
                ),
            );
        for split in [false, true] {
            let source = if split {
                board.replacen("(start 4 0) (end 26 0)", "(start 4 0) (end 14.5 0)",1)
                .replacen("(footprint",r#"(segment (start 14.5 0) (end 26 0) (width 0.15) (layer "F.Cu") (net "DATA_P")) (footprint"#,1)
            } else {
                board.clone()
            };
            let r = board_report(&source, cfg, 0);
            assert_eq!(r["diagnostics"], json!([]));
        }
        let clean_leg = board.replace("(start 4 2) (end 26 2)", "(start 4 7) (end 26 7)");
        let r = board_report(&clean_leg, cfg, 0);
        let ds = r["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0]["subtype"], "asymmetric_split");
        assert_eq!(ds[0]["metrics"]["delta_length_mm"], 0.);
    }
}

#[test]
fn unmatched_series_resistors_and_ambiguous_bidirectional_branches_do_not_define_endpoints() {
    let native = include_str!("../../../tests/fixtures/ee/ee004_clamp_at_port/main.kicad_pcb");
    let routed = native
        .replace("(at 8 2)", "(at 12 2)")
        .replace("(end 8 2)", "(end 12 2)");
    let cfg = "[rules.\"RP-001\"]\nenabled=false\n[rules.\"RP-002\"]\nenabled=false\n[rules.\"RP-003\"]\nenabled=false";
    let tee = r#"(segment (start 4 0) (end 4 -2) (width 0.1) (layer "F.Cu") (net "DP"))
        (segment (start 4 2) (end 4 5) (width 0.1) (layer "F.Cu") (net "DM"))
        (footprint "CAN:Transceiver" (at 4 0) (layer "F.Cu") (property "Reference" "U2")
        (pad "1" smd rect (at 0 -2) (size 0.2 0.2) (layers "F.Cu") (net "DP"))
        (pad "2" smd rect (at 0 5) (size 0.2 0.2) (layers "F.Cu") (net "DM")))"#;
    let branched = format!("{}{tee})", routed.trim_end().strip_suffix(')').unwrap());
    assert_eq!(board_report(&branched, cfg, 0)["diagnostics"], json!([]));
    let mut terminated = routed.trim_end().strip_suffix(')').unwrap().to_owned();
    for (name, reference, y, end) in [("DP", "R1", 0, 8), ("DM", "R2", 2, 12)] {
        terminated = terminated
            .replace(&format!("(end {end} {y})"), &format!("(end 4 {y})"))
            .replace(
                &format!("(at {end} {y}) (size 0.2 0.2) (layers \"F.Cu\") (net \"{name}\")"),
                &format!("(at {end} {y}) (size 0.2 0.2) (layers \"F.Cu\") (net \"MCU_{name}\")"),
            );
        terminated.push_str(&format!(r#"(footprint "Resistor:R_0402" (at 4 {y}) (layer "F.Cu") (property "Reference" "{reference}") (property "Value" "22")
            (pad "1" smd rect (at 0 0) (size 0.2 0.2) (layers "F.Cu") (net "{name}"))
            (pad "2" smd rect (at 1 0) (size 0.2 0.2) (layers "F.Cu") (net "MCU_{name}")))
            (segment (start 5 {y}) (end {end} {y}) (width 0.1) (layer "F.Cu") (net "MCU_{name}"))"#));
    }
    terminated.push(')');
    assert_eq!(board_report(&terminated, cfg, 0)["diagnostics"], json!([]));
}

#[test]
fn bidirectional_usb_pair_measures_connector_to_mcu_through_the_protection_tap() {
    let native = include_str!("../../../tests/fixtures/ee/ee004_clamp_at_port/main.kicad_pcb");
    let sch = include_str!("../../../tests/fixtures/ee/ee004_clamp_at_port/main.kicad_sch")
        .replace("(pin input line", "(pin bidirectional line");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.kicad_sch"), sch).unwrap();
    std::fs::write(dir.path().join("main.kicad_pro"), "{}").unwrap();
    for (x, count) in [("10.5", 0), ("10.500001", 1)] {
        let moved = native
            .replace("(at 8 2)", &format!("(at {x} 2)"))
            .replace("(end 8 2)", &format!("(end {x} 2)"))
            .replace("(pintype \"input\")", "(pintype \"bidirectional\")");
        for stub in [false, true] {
            let board = if stub {
                moved.replacen("(segment",r#"(segment (start 1 2) (end 1 5) (width 0.1) (layer "F.Cu") (net "DM")) (segment"#,1)
            } else {
                moved.clone()
            };
            std::fs::write(dir.path().join("main.kicad_pcb"), board).unwrap();
            for pcb_only in [false, true] {
                let mut cmd = Command::new(env!("CARGO_BIN_EXE_boardproof"));
                cmd.current_dir(dir.path()).args([
                    "check",
                    "main.kicad_pro",
                    "--format",
                    "json",
                    "--engines",
                    "rp",
                    "--disable-rule",
                    "RP-001,RP-002,RP-003",
                ]);
                if pcb_only {
                    cmd.arg("--pcb-only");
                }
                let r = cmd.output().unwrap();
                assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
                let r = common::checked_report(&r.stdout);
                let ds = r["diagnostics"].as_array().unwrap();
                assert_eq!(ds.len(), count, "{pcb_only} {x} {stub}");
                if count > 0 {
                    assert_eq!(ds[0]["refs"], json!(["J1", "U1"]));
                    assert_eq!(ds[0]["metrics"]["delta_length_mm"], 2.500001);
                }
            }
        }
    }
}

#[test]
fn primary_reference_uses_length_then_ground_name_and_respects_configuration() {
    let native =
        include_str!("../../../tests/fixtures/rp/rp001_agnd_dgnd_domain_split/domains.kicad_pcb")
            .replace("DGND", "GND");
    let config = "[rules.\"RP-003\"]\nmin_net_length_mm = 1.0";
    for (end, extra, expected) in [
        ("9", "", "GND"),
        ("8", "", "AGND"),
        ("8", "\n[nets.USB_DP]\nprimary_ref_net = \"GND\"", "GND"),
    ] {
        let board = native.replace("(end 9 0)", &format!("(end {end} 0)"));
        let r = board_report(&board, &format!("{config}{extra}"), 1);
        let d = r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["subtype"] == "insufficient_coverage")
            .unwrap();
        assert_eq!(d["metrics"]["primary_ref_net"], expected);
    }
}

#[test]
fn reference_coverage_uses_exact_lengths_or_a_proven_upper_bound() {
    let template =
        include_str!("../../../tests/fixtures/rp/rp001_boundary_interior_end_unref/edge.kicad_pcb");
    let template = template.replace("(start 1 2.95) (end 9 2.95)", "(start 0 0) (end 20 0)");
    let config = "[rules.\"RP-001\"]\nenabled=false";
    for (end, count) in [("16", 0), ("15.999999", 1)] {
        let board = template.replace("(xy 10 ", &format!("(xy {end} "));
        let r = board_report(&board, config, 0);
        assert_eq!(r["diagnostics"].as_array().unwrap().len(), count);
        if count > 0 {
            assert_eq!(
                r["diagnostics"][0]["metrics"]["covered_length_mm"],
                15.999999
            );
        }
    }
    let change = r#"(via (at 18 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "USB_DP"))
    (segment (start 18 0) (end 20 0) (width 0.2) (layer "B.Cu") (net "USB_DP"))
    (zone (net "GND") (layer "F.Cu") (polygon (pts (xy 17 -1) (xy 21 -1) (xy 21 1) (xy 17 1)))))"#;
    let mixed = template.replace("(end 20 0)", "(end 18 0)");
    let mixed = format!("{}{change}", mixed.trim_end().strip_suffix(')').unwrap());
    for (end, expected) in [("10", Some(60.0)), ("14", None)] {
        let board = mixed.replace("(xy 10 ", &format!("(xy {end} "));
        let r = board_report(&board, config, 0);
        let d = r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["subtype"] == "insufficient_coverage");
        assert_eq!(
            d.map(|d| d["metrics"]["coverage_upper_bound_pct"].as_f64().unwrap()),
            expected
        );
        if let Some(d) = d {
            assert_eq!(d["metrics"]["total_length_mm"], 20.);
            assert_eq!(d["metrics"]["unknown_length_mm"], 2.);
            assert!(d["metrics"].get("coverage_pct").is_none());
        }
    }
}

#[test]
fn every_stale_zone_has_its_own_location_and_only_saved_uuids_are_selectable() {
    let native =
        include_str!("../../../tests/fixtures/rp/rp001_stale_zone_pre_post/before.kicad_pcb");
    let (prefix, tail) = native.split_once("(zone ").unwrap();
    let original = format!(
        "(zone {}",
        tail.trim_end().strip_suffix(')').unwrap().trim_end()
    );
    let uuid = "00000000-0000-4000-8000-000000000005";
    let named = original
        .replace("\"GND\"", "\"GNDA\"")
        .replace("(uuid ", "(name ");
    let anonymous = original
        .replace("\"GND\"", "\"DGND\"")
        .replace(&format!("(uuid \"{uuid}\")"), "(name \"\")");
    for zones in [
        [&original, &named, &anonymous],
        [&anonymous, &original, &named],
    ] {
        let board = format!("{prefix}{}\n)", zones.map(String::as_str).join("\n"));
        let r = board_report(&board, "", 0);
        let ds: Vec<_> = r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["subtype"] == "stale_fill_detected")
            .collect();
        assert_eq!(ds.len(), 3);
        assert_eq!(
            r["project"]["zone_fill_states"].as_object().unwrap().len(),
            3
        );
        let keys: std::collections::BTreeSet<_> = ds
            .iter()
            .map(|d| d["fingerprint"].as_str().unwrap())
            .collect();
        assert_eq!(keys.len(), 3);
        for d in ds {
            let net = d["nets"][0].as_str().unwrap();
            let line = d["location"]["line"].as_u64().unwrap() as usize;
            assert!(
                board
                    .lines()
                    .nth(line - 1)
                    .unwrap()
                    .contains(&format!("(zone (net \"{net}\")"))
            );
            assert_eq!(
                d["kicad_uuids"],
                if net == "GND" {
                    json!([uuid])
                } else {
                    json!([])
                }
            );
        }
    }
}

#[test]
fn detour_budget_boundaries_are_inclusive() {
    let board = include_str!("../../../tests/fixtures/rp/rp002_long_slot_detour/board.kicad_pcb");
    for (limit, count) in [("14.0", 0), ("13.999999", 1)] {
        let r = board_report(
            board,
            &format!("[return_path]\nmax_detour_length_mm = {limit}\nmax_loop_area_mm2 = 12.0"),
            1,
        );
        assert_eq!(
            r["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["rule_id"] == "RP-002")
                .count(),
            count
        );
    }
}

#[test]
fn unresolved_detour_retains_only_the_proven_length_bound() {
    let native =
        include_str!("../../../tests/fixtures/rp/rp002_exceeds_search_bound/board.kicad_pcb");
    // A grounded finger reaches into the search window. The midpoint cut alone
    // cannot certify the long route to the far bank.
    let board = native.replace(
        "(xy 14 25) (xy 16 25)",
        "(xy 14 25) (xy 14.9 25) (xy 14.9 1) (xy 15.1 1) (xy 15.1 25) (xy 16 25)",
    );
    for (limit, severity) in [(1, "warning"), (2, "info")] {
        let r = board_report(
            &board,
            &format!("[return_path]\nmax_detour_length_mm = {limit}.0"),
            1,
        );
        let d = r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["rule_id"] == "RP-002")
            .unwrap();
        assert_eq!(d["subtype"], "unresolved");
        assert_eq!(d["severity"], severity);
        assert_eq!(d["metrics"]["return_detour_min_mm"], 2.);
        assert!(d["metrics"].get("return_detour_mm").is_none());
        assert!(d["metrics"].get("loop_area_mm2").is_none());
        assert!(d["overlay_geometry"].as_array().unwrap().is_empty());
    }
}

#[test]
fn a_one_nanometer_gap_between_ground_islands_is_disconnected() {
    let native =
        include_str!("../../../tests/fixtures/rp/rp001_agnd_dgnd_domain_split/domains.kicad_pcb");
    let board = native
        .replace("DGND", "AGND")
        .replace("(xy 6 ", "(xy 4.000001 ");
    let r = board_report(&board, "", 1);
    assert!(
        r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["subtype"] == "disconnected"
                && (d["metrics"]["gap_length_mm"].as_f64().unwrap() * 1e6).round() == 1.0)
    );
}

#[test]
fn return_path_fixtures() {
    let cases = [
        (
            "rp001_net_class_selection",
            "selected",
            1,
            &["unpoured_void", "unpoured_void"][..],
        ),
        ("rp001_net_class_selection", "ignored", 0, &[][..]),
        (
            "rp001_agnd_dgnd_domain_split",
            "track_outside_tie",
            1,
            &["unpoured_void", "stale_fill_detected"][..],
        ),
        (
            "rp001_boundary_interior_end_unref",
            "branch",
            1,
            &["unpoured_void"][..],
        ),
        (
            "rp001_external_fillet_not_stale",
            "native_fillet",
            0,
            &[][..],
        ),
        ("rp001_stale_zone_pre_post", "refilled", 1, &["trace_cut"]),
        ("rp001_external_fillet_not_stale", "unknown", 0, &[][..]),
        (
            "rp001_external_fillet_not_stale",
            "disabled",
            0,
            &["stale_fill_detected"],
        ),
        (
            "rp001_external_fillet_not_stale",
            "outside",
            0,
            &["stale_fill_detected"],
        ),
        (
            "rp001_agnd_dgnd_domain_split",
            "physical_ties",
            1,
            &["unpoured_void"],
        ),
        (
            "rp001_agnd_dgnd_domain_split",
            "declared_only",
            1,
            &["disconnected_island", "disconnected"],
        ),
        ("rp001_floating_island_excluded", "pth_terminal", 0, &[]),
        (
            "rp001_usb_crosses_bcu_split",
            "split",
            1,
            &["trace_cut"][..],
        ),
        ("rp001_usb_crosses_bcu_split", "clean", 0, &[]),
        (
            "rp001_boundary_interior_end_unref",
            "boundaries",
            1,
            &["unpoured_void", "unpoured_void", "unpoured_void"],
        ),
        (
            "rp001_boundary_interior_end_unref",
            "threshold",
            1,
            &["unpoured_void"],
        ),
        (
            "rp001_filled_empty_vs_unfilled",
            "empty",
            1,
            &["unpoured_void"],
        ),
        (
            "rp001_filled_empty_vs_unfilled",
            "unfilled",
            0,
            &["unfilled"],
        ),
        (
            "rp001_floating_island_excluded",
            "marked9",
            1,
            &["floating_island"],
        ),
        (
            "rp001_floating_island_excluded",
            "marked10",
            1,
            &["floating_island"],
        ),
        (
            "rp001_floating_island_excluded",
            "via_only",
            1,
            &["floating_island"],
        ),
        ("rp001_floating_island_excluded", "via_to_terminal", 0, &[]),
        ("rp001_external_fillet_not_stale", "fillet", 0, &[]),
        ("rp001_bcu_fp_asymmetric_cutout", "back", 1, &["board_slot"]),
        (
            "rp001_stale_zone_pre_post",
            "before",
            0,
            &["stale_fill_detected"],
        ),
        ("rp001_stale_zone_pre_post", "after", 1, &["trace_cut"]),
        (
            "rp001_agnd_dgnd_domain_split",
            "domains",
            1,
            &["domain_split", "disconnected"],
        ),
        (
            "rp001_agnd_dgnd_domain_split",
            "disconnected",
            1,
            &["disconnected_island", "disconnected"],
        ),
    ];
    let mut summaries = BTreeMap::new();
    for (folder, file, exit, expected) in cases {
        let r = report(&format!("rp/{folder}"), &format!("{file}.kicad_pcb"), exit);
        let ds = r["diagnostics"].as_array().unwrap();
        assert_eq!(
            ds.iter()
                .map(|d| d["subtype"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected,
            "{file}"
        );
        if file == "via_only" {
            assert_eq!(ds[0]["metrics"]["gap_length_mm"], 1.2);
            assert_eq!(ds[0]["metrics"]["floating_overlap_mm"], 0.6);
        }
        summaries.insert(file,json!({
            "fill":r["project"]["zone_fill_states"],
            "diagnostics":ds.iter().map(|d|json!([d["rule_id"],d["subtype"],d["fingerprint"],d["metrics"]])).collect::<Vec<_>>()
        }));
    }
    insta::assert_json_snapshot!("return_path_cases", summaries);
}

#[test]
fn multilayer_board_without_stackup_explains_skip() {
    let r = report("compat/v01_4l_no_stackup_skips_rp", "board.kicad_pcb", 0);
    assert_eq!(r["diagnostics"], json!([]));
    let sch = report("compat/kicad10_stm32_pin_functions", "main.kicad_sch", 0);
    let two = report(
        "compat/v01_same_board_kicad9_vs_10/kicad10",
        "board.kicad_pcb",
        1,
    );
    for id in ["RP-001", "RP-002", "RP-003", "RP-004"] {
        assert_eq!(
            r["project"]["skipped_rules"][id],
            r["project"]["return_path_skip_reason"]
        );
        assert_eq!(sch["project"]["skipped_rules"][id], "missing pcb");
        assert!(two["project"]["skipped_rules"].get(id).is_none());
    }
    assert!(
        r["project"]["return_path_skip_reason"]
            .as_str()
            .unwrap()
            .contains("4-copper-layer")
    );
}

#[test]
fn lateral_margin_is_an_optional_warning_for_a_covered_centerline() {
    use boardproof_rules::{
        AnalysisContext, ReturnPathEngine, RunMetadata, Severity, SpatialIndex, VerificationEngine,
    };
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/rp/rp001_boundary_interior_end_unref/edge.kicad_pcb");
    let graph = boardproof_kicad::load_target(&file).unwrap();
    let spatial = SpatialIndex::build(&graph).unwrap();
    let run = RunMetadata::default();
    let mut config = boardproof_config::EffectiveConfig::default_v1();
    for margin in [0, 100_000] {
        config.return_path.edge_proximity_margin_nm = margin;
        let findings = ReturnPathEngine.run(&AnalysisContext {
            graph: &graph,
            spatial: &spatial,
            config: &config,
            run: &run,
        });
        if margin == 0 {
            assert!(findings.is_empty());
        } else {
            assert_eq!(findings.len(), 1);
            assert_eq!(findings[0].severity, Severity::Warning);
            assert_eq!(findings[0].subtype, "pour_edge_proximity");
        }
    }
}

fn board_report(board: &str, config: &str, exit: i32) -> Value {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("board.kicad_pcb"), board).unwrap();
    std::fs::write(
        dir.path().join("boardproof.toml"),
        format!("schema_version = 1\n{config}"),
    )
    .unwrap();
    report(dir.path().to_str().unwrap(), "board.kicad_pcb", exit)
}

#[test]
fn inferred_pairs_respect_sheet_spelling_and_signal_overrides() {
    let template = include_str!("../../../tests/fixtures/rp/rp004_pair_asymmetry/board.kicad_pcb");
    for (pos, neg, paired) in [
        ("/Bus/usb_dp", "/Bus/USB_dm", true),
        ("/Bus/canh", "/Bus/canl", true),
        ("/Bus/canh", "/bus/canl", false),
    ] {
        let board = template.replace("DATA_P", pos).replace("DATA_N", neg);
        let r = board_report(&board, "", 1);
        assert_eq!(
            r["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["subtype"] == "length_mismatch"),
            paired
        );
        let r = board_report(&board, &format!("[nets.\"{pos}\"]\nrole = \"signal\""), 0);
        assert!(
            r["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .all(|d| !d["nets"].as_array().unwrap().contains(&json!(pos)))
        );
    }
}

#[test]
fn multiplexed_pin_on_a_routed_board_selects_only_inferred_signal_nets() {
    let native =
        include_str!("../../../tests/fixtures/rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let source = native
        .replace("USB_DP", "GPIO_A")
        .trim_end()
        .strip_suffix(')')
        .unwrap()
        .to_owned()
        + r#"(footprint "MCU" (at 1 0) (layer "F.Cu") (property "Reference" "U1") (pad "5" smd rect (at 0 0) (size 0.5 0.5) (layers "F.Cu") (net "GPIO_A") (pinfunction "PA5/SPI1_SCK/TIM2_CH1"))))"#;
    for (name, config, count) in [
        ("GPIO_A", "", 1),
        ("GPIO_A", "[nets.GPIO_A]\nrole = \"signal\"", 0),
        ("GPIO_A", "[return_path]\nauto_detect_nets = false", 0),
        ("GPIO_A", "[return_path]\nignore_nets = [\"GPIO_A\"]", 0),
        ("USB_VBUS", "", 0),
        ("VSSA", "", 0),
    ] {
        let r = board_report(&source.replace("GPIO_A", name), config, count);
        assert_eq!(
            r["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["rule_id"] == "RP-001")
                .count(),
            count as usize
        );
    }
}

#[test]
fn pad_escape_uses_physical_taps_along_the_route() {
    let template = include_str!(
        "../../../tests/fixtures/rp/rp001_boundary_interior_end_unref/boundaries.kicad_pcb"
    );
    let board = template
        .replace("(start 1 4) (end 5 4)", "(start 0 4) (end 12 4)")
        .replace("(at 1 4)", "(at 0 4)");
    let extra = r#"(footprint "Header" (layer "F.Cu") (at 6 4) (property "Reference" "J2")
      (pad "1" thru_hole circle (at 0 0) (size 1 1) (drill 0.5) (layers "*.Cu" "*.Mask") (net "MOSI"))
      (pad "2" thru_hole circle (at 6 0) (size 1 1) (drill 0.5) (layers "*.Cu" "*.Mask") (net "MOSI")))"#;
    let board = format!("{}{extra})", board.trim_end().strip_suffix(')').unwrap());
    for (middle, lengths) in [(6, vec![4.0, 4.0]), (1, vec![9.0])] {
        let board = board
            .replace("(at 6 4)", &format!("(at {middle} 4)"))
            .replace("(at 6 0)", &format!("(at {} 0)", 12 - middle));
        for split in [false, true] {
            let board = if split {
                board.replace("(start 0 4) (end 12 4)", &format!("(start 0 4) (end {middle} 4)"))
                    .replacen("(footprint", &format!(r#"(segment (start {middle} 4) (end 12 4) (width 0.2) (layer "F.Cu") (net "MOSI"))
                    (segment (start {middle} 4) (end {middle} 4) (width 0.2) (layer "F.Cu") (net "MOSI")) (footprint"#),1)
            } else {
                board.clone()
            };
            let r = board_report(&board, "", 1);
            let mut actual: Vec<_> = r["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["rule_id"] == "RP-001" && d["nets"] == json!(["MOSI"]))
                .map(|d| d["metrics"]["gap_length_mm"].as_f64().unwrap())
                .collect();
            actual.sort_by(f64::total_cmp);
            assert_eq!(actual, lengths);
        }
    }
}

#[test]
fn zero_length_branch_preserves_the_through_route_and_full_circle() {
    let native = include_str!(
        "../../../tests/fixtures/rp/rp001_boundary_interior_end_unref/branch.kicad_pcb"
    );
    let zero = r#"(segment (start 0.6 0) (end 0.6 0) (width 0.2) (layer "F.Cu") (net "SCK"))"#;
    let circle =
        r#"(arc (start 10 0) (mid 12 0) (end 10 0) (width 0.2) (layer "F.Cu") (net "MOSI"))"#;
    let prefix = native.trim_end().strip_suffix(')').unwrap();
    let baseline = board_report(&format!("{prefix}{circle})"), "", 1);
    let variant = board_report(&format!("{prefix}{circle}{zero})"), "", 1);
    assert_eq!(baseline["diagnostics"], variant["diagnostics"]);
    assert!(
        baseline["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["metrics"]["gap_length_mm"] == (std::f64::consts::TAU * 1e6).round() / 1e6)
    );
}

#[test]
fn narrow_physical_cuts_keep_their_return_detours() {
    let native = include_str!("../../../tests/fixtures/rp/rp002_long_slot_detour/board.kicad_pcb");
    let notch = native
        .replace("14 -2", "14.675 -16")
        .replace("16 -2", "15.325 -16")
        .replace("14 6", "14.675 15.5")
        .replace("16 6", "15.325 15.5")
        .replace("0 -2", "0 -16");
    let board = notch.replacen(
        "(segment",
        r#"(segment (start 15 -15) (end 15 15) (width 0.25) (layer "B.Cu") (net "AUX"))
    (segment"#,
        1,
    );
    let r = board_report(&board, "", 1);
    let ds = r["diagnostics"].as_array().unwrap();
    let gap = ds.iter().find(|d| d["rule_id"] == "RP-001").unwrap();
    assert_eq!(gap["subtype"], "trace_cut");
    assert_eq!(gap["metrics"]["gap_length_mm"], 0.65);
    let r = board_report(&board, "[rules.\"RP-001\"]\nenabled = false", 0);
    assert!(
        r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["rule_id"] == "RP-002")
    );
    assert!(
        board_report(&notch, "", 0)["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let back =
        include_str!("../../../tests/fixtures/rp/rp001_bcu_fp_asymmetric_cutout/back.kicad_pcb");
    let slot = board_report(&back.replace("(end 3.5 2)", "(end 2.65 2)"), "", 1);
    assert!(
        slot["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["subtype"] == "board_slot" && d["metrics"]["gap_length_mm"] == 0.65)
    );
}

#[test]
fn lateral_margin_stops_at_the_endpoints_and_uses_each_covered_reference() {
    let edge =
        include_str!("../../../tests/fixtures/rp/rp001_boundary_interior_end_unref/edge.kicad_pcb");
    let config = "[return_path]\nedge_proximity_margin_mm = 0.1";
    let count = |s: &str| {
        board_report(s, config, 0)["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["subtype"] == "pour_edge_proximity")
            .count()
    };
    for (x, y, warn) in [
        ("9", "2.9", 0),
        ("9", "2.900001", 1),
        ("10", "0", 0),
        ("10.05", "0", 0),
    ] {
        let s = edge
            .replace("(end 9 2.95)", &format!("(end {x} {y})"))
            .replace("(start 1 2.95)", &format!("(start 1 {y})"));
        assert_eq!(count(&s), warn);
    }
    let hole = r#"(via (at 5 2.95) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "GND"))"#;
    let drilled = format!("{}{hole})", edge.trim_end().strip_suffix(')').unwrap());
    assert_eq!(count(&drilled), 1);
    let domains =
        include_str!("../../../tests/fixtures/rp/rp001_agnd_dgnd_domain_split/domains.kicad_pcb")
            .replace("(xy 4 ", "(xy 5 ")
            .replace("(xy 6 ", "(xy 5 ")
            .replace("(start 1 0) (end 9 0)", "(start 4.95 -1) (end 4.95 1)");
    assert_eq!(count(&domains), 1);
}

#[test]
fn oblique_ground_bridge_with_both_ends_outside_the_search_window() {
    let template =
        include_str!("../../../tests/fixtures/rp/rp001_agnd_dgnd_domain_split/domains.kicad_pcb")
            .replace("DGND", "AGND");
    let config = "[return_path]\nmax_detour_search_mm = 8.0\nmax_detour_length_mm = 0.1";
    for (a, b) in [
        ("-5", "7.5"),
        ("7.5", "-5"),
        ("-4.999999", "7.500001"),
        ("-5", "7.500003"),
        ("-5", "7.500019"),
    ] {
        let bridge = format!(
            r#"(segment (start -45 {a}) (end 55 {b}) (width 0.25) (layer "B.Cu") (net "AGND"))"#
        );
        let board = format!(
            "{}{bridge})",
            template.trim_end().strip_suffix(')').unwrap()
        );
        let r = board_report(&board, config, 1);
        let d = r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["rule_id"] == "RP-002")
            .unwrap();
        assert_eq!(d["subtype"], "exact");
        // The shortest route meets the lower bridge edge at each vertical bank.
        let mean = (a.parse::<f64>().unwrap() + b.parse::<f64>().unwrap()) / 2.;
        let slope = (b.parse::<f64>().unwrap() - a.parse::<f64>().unwrap()) / 100.;
        let expected = 2. * (mean - 0.125 * slope.hypot(1.)) + 2. * slope.hypot(1.);
        let length = d["metrics"]["return_detour_mm"].as_f64().unwrap();
        assert!(
            (length - expected).abs() < 0.000004,
            "{length} vs {expected}"
        );
    }
}
