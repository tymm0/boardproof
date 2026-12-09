mod common;

use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, process::Command};

fn check(
    folder: &str,
    file: &str,
    rule: &str,
    config: Option<&str>,
    threads: &str,
) -> (i32, Vec<u8>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/thm")
        .join(folder);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_boardproof"));
    let disabled = (1..=5)
        .map(|n| format!("THM-{n:03}"))
        .filter(|id| id != rule)
        .collect::<Vec<_>>()
        .join(",");
    cmd.current_dir(dir)
        .env("RAYON_NUM_THREADS", threads)
        .args([
            "check",
            "--format",
            "json",
            "--engines",
            "thm",
            "--disable-rule",
            &disabled,
        ]);
    if let Some(cfg) = config {
        cmd.args(["--config", cfg]);
    }
    let output = cmd.arg(format!("{file}.kicad_pcb")).output().unwrap();
    let code = output.status.code().unwrap();
    assert!(
        code <= 1,
        "{folder}/{file}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    (code, output.stdout)
}
#[test]
fn thermal_fixtures() {
    type Case = (
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static [&'static str],
    );
    let cases: &[Case] = &[
        (
            "thm001_2a_thin_trace",
            "board",
            None,
            &["series_established"],
        ),
        ("thm001_2a_thin_trace", "wide", None, &[]),
        ("thm001_2a_thin_trace", "unfitted", None, &[]),
        ("thm002_coincident_pour", "bare", None, &["nodal_effective"]),
        (
            "thm002_coincident_pour",
            "coincident",
            None,
            &["nodal_effective"],
        ),
        (
            "thm002_coincident_pour",
            "wider",
            None,
            &["unmodeled_sheet_resistance"],
        ),
        (
            "thm001_2a_thin_trace",
            "board",
            Some("disabled_suffix.toml"),
            &[],
        ),
        ("thm001_sense_branch_exempt", "board", None, &[]),
        ("thm001_sense_branch_exempt", "sense_pin", None, &[]),
        ("thm001_multibranch_bound", "board", None, &["upper_bound"]),
        (
            "thm001_pour_seg_invariance",
            "single",
            None,
            &["series_established"],
        ),
        (
            "thm001_pour_seg_invariance",
            "split",
            None,
            &["series_established"],
        ),
        ("thm001_pour_seg_invariance", "covered", None, &[]),
        (
            "thm001_pour_seg_invariance",
            "narrow_pour",
            None,
            &["upper_bound"],
        ),
        ("thm001_pour_seg_invariance", "short_entry", None, &[]),
        (
            "thm001_pour_seg_invariance",
            "short_interior",
            None,
            &["series_established"],
        ),
        ("thm002_parallel_nodal_drop", "parallel", None, &[]),
        (
            "thm002_parallel_nodal_drop",
            "connectors",
            None,
            &["exact_diameter_upper_bound"],
        ),
        (
            "thm002_parallel_nodal_drop",
            "connectors",
            Some("source.toml"),
            &["nodal_effective"],
        ),
        (
            "thm002_parallel_nodal_drop",
            "single",
            None,
            &["nodal_effective"],
        ),
        (
            "thm002_parallel_nodal_drop",
            "parallel",
            Some("measure.toml"),
            &["nodal_effective"],
        ),
        (
            "thm002_parallel_nodal_drop",
            "multiple_loads",
            Some("measure.toml"),
            &["single_path_upper_bound"],
        ),
        (
            "thm002_parallel_nodal_drop",
            "unknown_source",
            Some("measure.toml"),
            &["exact_diameter_upper_bound"],
        ),
        (
            "thm002_landmark_straddle_refine",
            "board",
            Some("straddle.toml"),
            &["indeterminate_diameter_estimate"],
        ),
        (
            "thm002_landmark_straddle_refine",
            "board",
            Some("refined.toml"),
            &[],
        ),
        (
            "thm002_landmark_straddle_refine",
            "board",
            Some("exceeds.toml"),
            &["sampled_diameter_lower_bound"],
        ),
        (
            "thm002_landmark_straddle_refine",
            "board",
            Some("bounded_pass.toml"),
            &[],
        ),
        (
            "thm003_unknown_curr_split_neck",
            "board",
            None,
            &["geometry_only_neckdown"],
        ),
        (
            "thm003_unknown_curr_split_neck",
            "single",
            None,
            &["geometry_only_neckdown"],
        ),
        ("thm003_unknown_curr_split_neck", "clean", None, &[]),
        (
            "thm003_unknown_curr_split_neck",
            "board",
            Some("class.toml"),
            &["series_established"],
        ),
        (
            "thm003_unknown_curr_split_neck",
            "board",
            Some("adequate.toml"),
            &[],
        ),
        (
            "thm004_single_via_3a",
            "board",
            None,
            &["series_established"],
        ),
        ("thm004_single_via_3a", "parallel", None, &[]),
        (
            "thm004_single_via_3a",
            "parallel",
            Some("heavy.toml"),
            &["series_established"],
        ),
        ("thm004_single_via_3a", "sense_via", None, &[]),
        (
            "thm004_series_down_and_back_vias",
            "board",
            None,
            &["series_established", "series_established"],
        ),
        (
            "thm005_unannotated_power",
            "board",
            None,
            &["unannotated_power_rails"],
        ),
        (
            "thm005_unannotated_power",
            "board",
            Some("declared.toml"),
            &[],
        ),
    ];
    let mut results = BTreeMap::new();
    let mut waivers = BTreeMap::new();
    for &(folder, file, config, expected) in cases {
        let rule = format!("THM-{}", &folder[3..6]);
        let serial = check(folder, file, &rule, config, "1");
        assert_eq!(
            serial,
            check(folder, file, &rule, config, "8"),
            "{folder}/{file}"
        );
        let report: Value = common::checked_report(&serial.1);
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(
            ds.iter()
                .map(|d| d["subtype"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected,
            "{folder}/{file}"
        );
        assert_eq!(
            serial.0,
            i32::from(ds.iter().any(|d| d["severity"] == "error"))
        );
        for d in ds {
            assert_ne!(d["confidence"], "exact");
        }
        if config.is_none() && !ds.is_empty() && !waivers.contains_key(&rule) {
            let (code, bytes) = check(folder, file, &rule, Some("../waivers.toml"), "1");
            let waived: Value = common::checked_report(&bytes);
            assert_eq!(code, 0);
            assert_eq!(waived["diagnostics"], json!([]));
            let ws = waived["waived_diagnostics"].as_array().unwrap();
            assert_eq!(ws.len(), ds.len());
            assert_eq!(ws[0]["fingerprint"], ds[0]["fingerprint"]);
            waivers.insert(rule.clone(), ws[0]["waiver"].clone());
        }
        if folder == "thm002_coincident_pour" && matches!(file, "bare" | "coincident") {
            assert_eq!(ds[0]["metrics"]["voltage_drop_mv"], 1061.316);
        }
        if folder == "thm001_pour_seg_invariance" && matches!(file, "single" | "split") {
            assert_eq!(ds[0]["metrics"]["exposed_length_mm"], 1.0)
        }
        results.insert(
            format!("{folder}/{file}/{}", config.unwrap_or("default")),
            ds.iter()
                .map(|d| {
                    json!([
                        d["subtype"],
                        d["severity"],
                        d["confidence"],
                        d["nets"],
                        d["metrics"]
                    ])
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(waivers.len(), 5);
    insta::assert_json_snapshot!(results);
    insta::assert_json_snapshot!("thermal_waivers", waivers);
}

const USB_BOARD: &str =
    include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");

fn native_board(items: &str) -> String {
    format!(
        "{}\n{items})",
        USB_BOARD.trim_end().strip_suffix(')').unwrap()
    )
}

fn board_report(board: &str, rule: &str, config: &str) -> Value {
    design_report(board, None, rule, config)
}

fn design_report(board: &str, schematic: Option<&str>, rule: &str, config: &str) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    if let Some(sch) = schematic {
        std::fs::write(tmp.path().join("case.kicad_sch"), sch).unwrap();
    }
    std::fs::write(tmp.path().join("case.kicad_pcb"), board).unwrap();
    std::fs::write(tmp.path().join("boardproof.toml"), config).unwrap();
    let run = |threads| check(tmp.path().to_str().unwrap(), "case", rule, None, threads);
    let serial = run("1");
    assert_eq!(serial, run("8"));
    common::checked_report(&serial.1)
}

#[test]
fn battery_source_evidence_and_source_overrides() {
    let layout = r#"(footprint "Connector:Header" (layer "B.Cu") (at 4 17) (property "Reference" "J7")
        (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.6) (layers "*.Cu") (net "12V_MOTOR_2A")))
      (footprint "Package_SO:SOIC" (layer "B.Cu") (at 20 17) (property "Reference" "U7")
        (pad "1" smd rect (at 0 0) (size 0.6 0.6) (layers "B.Cu") (net "12V_MOTOR_2A")))
      (footprint "Switch:Push" (layer "B.Cu") (at 20 14) (property "Reference" "BTN1")
        (pad "1" smd rect (at 0 0) (size 0.6 0.6) (layers "B.Cu") (net "12V_MOTOR_2A")))
      (segment (start 4 17) (end 20 17) (width 0.15) (layer "B.Cu") (net "12V_MOTOR_2A"))
      (segment (start 20 17) (end 20 14) (width 1) (layer "B.Cu") (net "12V_MOTOR_2A"))"#;
    for (name, lib, attr, explicit, source) in [
        ("BTN1", "Switch:Push", "", false, "J7"),
        ("BTN_RST", "Switch:Push", "", false, "J7"),
        ("BT1", "Test:Holder", "", false, "BT1"),
        ("X7", "Battery:Holder", "", false, "X7"),
        ("BT1", "Battery:Holder", "(attr dnp)", false, "J7"),
        ("BT1", "Battery:Holder", "", true, "J7"),
    ] {
        let board = native_board(
            &layout
                .replace("BTN1", name)
                .replace("Switch:Push\"", &format!("{lib}\" {attr}")),
        );
        let cfg = if explicit {
            "[thermal]\nmax_ir_drop_mv=1\n[nets.'12V_MOTOR_2A']\nsource_refs=['J7']"
        } else {
            "[thermal]\nmax_ir_drop_mv=1"
        };
        let r = board_report(&board, "THM-002", cfg);
        assert_eq!(
            r["diagnostics"][0]["metrics"]["start_ref"], source,
            "{name}"
        );
        if source == "J7" {
            let r = board_report(&board, "THM-001", cfg);
            assert_eq!(r["diagnostics"][0]["subtype"], "series_established");
        }
    }
}

const NECK: &str =
    include_str!("../../../tests/fixtures/thm/thm003_unknown_curr_split_neck/single.kicad_pcb");

const COINCIDENT: &str =
    include_str!("../../../tests/fixtures/thm/thm002_coincident_pour/coincident.kicad_pcb");

#[test]
fn via_clusters_keep_physical_members_waivers_and_precise_source_lines() {
    let base = include_str!("../../../tests/fixtures/thm/thm004_single_via_3a/parallel.kicad_pcb");
    let prefix = base
        .split("  (via")
        .next()
        .unwrap()
        .replace("(end 2 0)", "(end 5 0)");
    let cfg = "[nets.RAIL_3A]\ncurrent_a=9";
    let pcb = |xs: [&str; 3], order: [usize; 3], sep: &str| {
        let vias=order.map(|i|format!(r#"(via (at {} 0) (size 0.8) (drill {}) (layers "F.Cu" "B.Cu") (net "RAIL_3A") (uuid "12345678-1234-4234-8234-12345678900{i}"))"#,xs[i],["0.2","0.3","0.4"][i]));
        format!("{prefix}{})", vias.join(sep))
    };
    let xs = ["0", "2", "4"];
    let original = pcb(xs, [0, 1, 2], " ");
    let expected = board_report(&original, "THM-004", cfg);
    let ds = expected["diagnostics"].as_array().unwrap();
    assert_eq!(ds.len(), 2);
    let pair = ds.iter().find(|d| d["metrics"]["via_count"] == 2).unwrap();
    assert_eq!(pair["location"]["x_mm"], 0.0);
    assert_eq!(pair["metrics"]["via_drill_mm"], 0.2);
    assert_eq!(
        pair["kicad_uuids"],
        json!([
            "12345678-1234-4234-8234-123456789000",
            "12345678-1234-4234-8234-123456789001"
        ])
    );
    let waiver = format!(
        "{cfg}\n[[waivers]]\nrule='THM-004'\nfingerprint='{}'\nreason='Characterized via pair'",
        pair["fingerprint"].as_str().unwrap()
    );
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        assert_eq!(board_report(&pcb(xs, order, " "), "THM-004", cfg), expected);
        let multiline = pcb(xs, order, "\n");
        let mut moved = board_report(&multiline, "THM-004", cfg);
        for d in moved["diagnostics"].as_array_mut().unwrap() {
            let uuid = d["kicad_uuids"][0].as_str().unwrap();
            let line = multiline.lines().position(|s| s.contains(uuid)).unwrap() + 1;
            assert_eq!(d["location"]["line"], line);
            d["location"]["line"] = pair["location"]["line"].clone();
        }
        assert_eq!(moved, expected);
        let w = board_report(&multiline, "THM-004", &waiver);
        assert_eq!(w["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(
            w["waived_diagnostics"][0]["fingerprint"],
            pair["fingerprint"]
        );
    }
    for (x, size) in [("3", 2), ("3.000001", 1)] {
        let d = board_report(&pcb(["0", x, "5"], [2, 1, 0], " "), "THM-004", cfg)["diagnostics"]
            .clone();
        let seed = d
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["location"]["x_mm"] == 0.0)
            .unwrap();
        assert_eq!(seed["metrics"]["via_count"], size);
    }
}

#[test]
fn via_demand_distinguishes_stitching_from_branch_and_series_transitions() {
    let board = include_str!(
        "../../../tests/fixtures/thm/thm004_series_down_and_back_vias/board.kicad_pcb"
    );
    let cfg = "[nets.RAIL_3A]\ncurrent_a=8";
    let run = |pcb: &str| board_report(pcb, "THM-004", cfg)["diagnostics"].clone();
    let series = run(board);
    assert_eq!(series.as_array().unwrap().len(), 2);
    assert!(
        series
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["severity"] == "error")
    );
    let bridge = r#"(segment (start 0 0) (end 2 0) (width 1) (layer "F.Cu") (net "RAIL_3A"))"#;
    let plane = r#"(zone (net "RAIL_3A") (layer "B.Cu") (fill yes)
       (polygon (pts (xy -1 -1) (xy 3 -1) (xy 3 1) (xy -1 1)))
       (filled_polygon (layer "B.Cu") (pts (xy -1 -1) (xy 3 -1) (xy 3 1) (xy -1 1))))"#;
    let load = r#"(footprint "Package_SO:SOIC" (layer "B.Cu") (at 1 0) (property "Reference" "U8")
       (pad "1" smd rect (at 0 0) (size 0.6 0.6) (layers "B.Cu") (net "RAIL_3A") (pinfunction "VDD")))"#;
    let auxiliary = format!(
        "{} {bridge} {plane}",
        board.trim_end().strip_suffix(')').unwrap()
    );
    assert_eq!(run(&format!("{auxiliary})")), json!([]));
    assert_eq!(
        run(&format!("{auxiliary} {})", load.replace("VDD", "VSENSE"))),
        json!([])
    );
    let active = format!("{auxiliary} {load})");
    let side = run(&active);
    assert_eq!(side.as_array().unwrap().len(), 1);
    assert_eq!(side[0]["subtype"], "upper_bound");
    assert_eq!(side[0]["metrics"]["via_count"], 2);
    let required = run(&active.replace(
        r#"(property "Reference" "U1")"#,
        r#"(property "Reference" "U1") (attr dnp)"#,
    ));
    assert_eq!(required[0]["subtype"], "series_established");
}

#[test]
fn a_local_pour_preserves_proven_drop_and_only_unresolved_budgets_get_an_advisory() {
    let wide = include_str!("../../../tests/fixtures/thm/thm002_coincident_pour/wider.kicad_pcb");
    let local = |from: usize| wide.replace("(xy 0 ", &format!("(xy {from} "));
    let cfg = "[thermal]\nmax_ir_drop_mv=100";
    let findings =
        |board: &str, cfg: &str| board_report(board, "THM-002", cfg)["diagnostics"].clone();
    let report = findings(&local(18), cfg);
    let d = &report[0];
    assert_eq!(d["subtype"], "sheet_resistance_lower_bound");
    assert_eq!(d["severity"], "warning");
    assert_eq!(d["confidence"], "high");
    assert_eq!(d["metrics"]["current_a"], 2.0);
    let lower = d["metrics"]["resistance_lower_bound_mohm"]
        .as_f64()
        .unwrap();
    assert!((58.0..62.0).contains(&lower));
    assert_eq!(d["refs"], json!(["J1", "U1"]));
    assert_eq!(
        findings(&local(12), cfg)[0]["subtype"],
        "unmodeled_sheet_resistance"
    );
    let second = r#"(footprint "Motor:Motor" (at 90 0) (layer "F.Cu") (property "Reference" "M2")
        (pad "1" smd rect (at 0 0) (size 0.6 0.6) (layers "F.Cu") (net "PWR_2A")))"#;
    let branched = format!(
        "{} {second})",
        local(18).trim_end().strip_suffix(')').unwrap()
    );
    assert_eq!(
        findings(&branched, cfg)[0]["subtype"],
        "sheet_resistance_lower_bound"
    );
    let volts = "[thermal]\nmax_ir_drop_mv=2000\nmax_ir_drop_percent=3\n[nets.PWR_2A]\nvoltage_v=1";
    assert_eq!(
        findings(&local(12), volts)[0]["subtype"],
        "sheet_resistance_lower_bound"
    );
    assert_eq!(findings(wide, "[thermal]\nmax_ir_drop_mv=1500"), json!([]));
    let alone = wide
        .replace("\r\n", "\n")
        .replace(
            r#"(net "PWR_2A")))
  (footprint "Test:U1" (layer "F.Cu") (at 100 0) (property "Reference" "U1")
    (pad "1" smd rect (at 0 0)"#,
            r#"(net "PWR_2A"))
    (pad "2" smd rect (at 100 0)"#,
        )
        .replace("Test:J1", "Package_SO:IC")
        .replace(r#""J1""#, r#""U1""#);
    assert!(!alone.contains("Test:U1"));
    assert_eq!(findings(&alone, cfg), json!([]));
}

#[test]
fn coincident_fill_is_redundant_across_straight_and_curved_track_surfaces() {
    let route = r#"(segment (start 0 0) (end 100 0) (width 0.15) (layer "F.Cu") (net "PWR_2A"))"#;
    let part = |a: usize, b: usize| {
        route
            .replace("start 0", &format!("start {a}"))
            .replace("end 100", &format!("end {b}"))
    };
    let via = r#"(via (at 50 0) (size 0.5) (drill 0.2) (layers "F.Cu" "B.Cu") (net "PWR_2A"))"#;
    let split = format!("{} {} {via}", part(50, 0), part(100, 50));
    let pcb = COINCIDENT.replace(route, &split);
    let test = |pcb: &str| board_report(pcb, "THM-002", "")["diagnostics"][0].clone();
    assert_eq!(test(&pcb)["subtype"], "nodal_effective");
    assert_eq!(test(&pcb)["metrics"], test(COINCIDENT)["metrics"]);
    let curved = COINCIDENT.replace(
        route,
        &route
            .replace("segment", "arc")
            .replace("(end 100", "(mid 50 -50) (end 100"),
    );
    let fill = curved.replace(
        "0 -0.075) (xy 100 -0.075) (xy 100 0.075) (xy 0 0.075",
        "49.8 -50.02) (xy 50.2 -50.02) (xy 50.2 -49.98) (xy 49.8 -49.98",
    );
    let bare = format!("{})", curved.split("  (zone").next().unwrap());
    assert_eq!(test(&fill)["subtype"], "nodal_effective");
    assert_eq!(test(&fill)["metrics"], test(&bare)["metrics"]);
}

#[test]
fn multi_pin_power_banks_split_the_solved_current_between_four_branches() {
    let board = |count: usize, load_pin: &str| {
        let mut layout = String::new();
        for (x, reference, library, function) in [
            (30, "J9", "Connector_USB:USB_C", "VBUS"),
            (90, "Q9", "Package_SO:PowerPAK", "D"),
        ] {
            layout.push_str(&format!(r#"(footprint "{library}" (layer "B.Cu") (at {x} 30) (property "Reference" "{reference}")"#));
            for (i, number) in ["A4", "A9", "B4", "B9"].iter().enumerate().take(count) {
                let function = if reference == "Q9" && i == 1 {
                    load_pin
                } else {
                    function
                };
                let number = if reference == "Q9" {
                    (i + 1).to_string()
                } else {
                    number.to_string()
                };
                layout.push_str(&format!(r#"(pad "{number}" smd rect (at 0 {}) (size 1.1 1.3) (layers "B.Cu") (net "USB_VBUS") (pinfunction "{function}"))"#,i*2));
            }
            layout.push(')');
            if count > 1 {
                layout.push_str(&format!(r#"(segment (start {x} 30) (end {x} {}) (width 1.2) (layer "B.Cu") (net "USB_VBUS"))"#,30+(count-1)*2));
            }
        }
        for i in 0..count {
            let y = 30 + i * 2;
            layout.push_str(&format!(r#"(segment (start 30 {y}) (end 90 {y}) (width 0.25) (layer "B.Cu") (net "USB_VBUS"))"#));
        }
        let native = USB_BOARD.replace("USB_VBUS", "USB_VBUS_AUX");
        format!("{} {layout})", native.trim_end().strip_suffix(')').unwrap())
    };
    let measure = |pcb: &str, amps: f64| {
        let r = board_report(
            pcb,
            "THM-002",
            &format!(
                "[thermal]\nmax_ir_drop_mv=1\n[nets.USB_VBUS]\ncurrent_a={amps}\nsource_refs=['J9']"
            ),
        );
        r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["nets"] == json!(["USB_VBUS"]))
            .unwrap()
            .clone()
    };
    let single = measure(&board(1, "D"), 0.75);
    let four = measure(&board(4, "D"), 3.0);
    for d in [&single, &four] {
        assert_eq!(d["subtype"], "nodal_effective");
        assert_eq!(d["metrics"]["start_ref"], "J9");
        assert_eq!(d["metrics"]["end_ref"], "Q9");
    }
    let mv = |d: &Value| d["metrics"]["voltage_drop_mv"].as_f64().unwrap();
    assert!((mv(&single) - mv(&four)).abs() < 0.003);
    assert_eq!(
        measure(&board(4, "G"), 3.0)["subtype"],
        "single_path_upper_bound"
    );
}

#[test]
fn long_sense_tap_does_not_set_nominal_trunk_width() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("case.kicad_pro"),
        include_str!("../../../tests/fixtures/thm/thm003_unknown_curr_split_neck/single.kicad_pro"),
    )
    .unwrap();
    let tap = r#"(footprint "Package_SO:ADC" (layer "F.Cu") (at 8.75 40) (property "Reference" "U7")
      (pad "1" smd rect (at 0 0) (size 0.6 0.6) (layers "F.Cu") (net "MOTORBUS") (pinfunction "ADC1")))
      (segment (start 8.75 0) (end 8.75 40) (width 0.1) (layer "F.Cu") (net "MOTORBUS"))"#;
    let board = format!("{} {tap})", NECK.trim_end().strip_suffix(')').unwrap());
    std::fs::write(tmp.path().join("case.kicad_pcb"), board).unwrap();
    for (cfg, subtype) in [
        ("", "geometry_only_neckdown"),
        ("[net_classes.Motor]\ncurrent_a=3", "series_established"),
    ] {
        std::fs::write(tmp.path().join("boardproof.toml"), cfg).unwrap();
        let run = |threads| {
            check(
                tmp.path().to_str().unwrap(),
                "case",
                "THM-003",
                None,
                threads,
            )
        };
        let r = run("1");
        assert_eq!(r, run("8"));
        let ds = common::checked_report(&r.1)["diagnostics"].clone();
        assert_eq!(ds.as_array().unwrap().len(), 1);
        assert_eq!(ds[0]["subtype"], subtype);
        assert_eq!(ds[0]["metrics"]["nominal_width_mm"], 1.0);
        assert_eq!(ds[0]["metrics"]["exposed_length_mm"], 1.5);
    }
}

#[test]
fn physical_neck_chain_survives_subdivision_overlap_and_midpoint_tap() {
    let base = NECK.lines().map(str::trim).collect::<Vec<_>>().join(" ");
    let seg = |a: &str, b: &str| {
        format!(
            r#"(segment (start {a} 0) (end {b} 0) (width 0.2) (layer "F.Cu") (net "MOTORBUS"))"#
        )
    };
    let original = seg("8", "9.5");
    assert!(base.contains(&original));
    let cfg = "[nets.MOTORBUS]\ncurrent_a=3";
    let diagnostic = |pcb: &str| board_report(pcb, "THM-003", cfg)["diagnostics"].clone();
    let expected = diagnostic(&base);
    assert_eq!(expected[0]["metrics"]["exposed_length_mm"], 1.5);
    let tap =
        r#"(footprint "TestPoint:Sense" (at 8.75 2) (layer "F.Cu") (property "Reference" "TP9")
        (pad "1" smd circle (at 0 0) (size 0.5 0.5) (layers "F.Cu") (net "MOTORBUS")))
        (segment (start 8.75 0) (end 8.75 2) (width 0.15) (layer "F.Cu") (net "MOTORBUS"))"#
            .replace('\n', " ");
    for (a, b) in [("8.75", "8.75"), ("8.752", "8.75"), ("8.25", "8.25")] {
        let split = format!("{} {} {tap}", seg(a, "8"), seg(b, "9.5"));
        assert_eq!(
            diagnostic(&base.replace(&original, &split)),
            expected,
            "{a} {b}"
        );
    }
    // Two sub-threshold necks meet a third active, wide branch at a Y.
    let branch = r#"(footprint "Motor:Motor" (layer "F.Cu") (at 8.75 3) (property "Reference" "M2")
        (pad "1" smd circle (at 0 0) (size 0.5 0.5) (layers "F.Cu") (net "MOTORBUS")))
        (segment (start 8.75 0) (end 8.75 3) (width 1) (layer "F.Cu") (net "MOTORBUS"))"#;
    let y = base
        .replace(
            &original,
            &format!(
                "{} {} {branch}",
                seg("8", "8.75"),
                seg("8.75", "9.5").replace("(end 9.5 0)", "(end 9.5 0.2)")
            ),
        )
        .replace("(start 9.5 0)", "(start 9.5 0.2)");
    assert!(diagnostic(&y).as_array().unwrap().is_empty());
    for (end, count) in [("9", 0), ("9.000001", 1)] {
        let pcb = base.replace("9.5 0", &format!("{end} 0"));
        assert_eq!(diagnostic(&pcb).as_array().unwrap().len(), count);
    }
}

#[test]
fn a_short_track_in_a_drill_bore_needs_contact_to_claim_pad_entry() {
    let base = include_str!("../../../tests/fixtures/thm/thm001_2a_thin_trace/board.kicad_pcb");
    let routes = r#"(segment (start 0 0) (end 5 0) (width 1) (layer "F.Cu") (net "PWR_2A"))
        (segment (start 5 0) (end 5.3 0) (width 0.15) (layer "F.Cu") (net "PWR_2A"))
        (segment (start 5.3 0) (end 10 0) (width 1) (layer "F.Cu") (net "PWR_2A"))"#;
    let pcb = base.replace(
        r#"(segment (start 0 0) (end 10 0) (width 0.15) (layer "F.Cu") (net "PWR_2A"))"#,
        routes,
    );
    for (drill, count) in [("1.0", 1), ("0.2", 0)] {
        let board = format!(
            r#"{} (footprint "TestPoint:PTH" (layer "F.Cu") (at 5 0) (property "Reference" "TP7")
            (pad "1" thru_hole circle (at 0 0) (size 1.4 1.4) (drill {drill}) (layers "*.Cu") (net "PWR_2A"))))"#,
            pcb.trim_end().strip_suffix(')').unwrap()
        );
        let report = board_report(&board, "THM-001", "");
        assert_eq!(
            report["diagnostics"].as_array().unwrap().len(),
            count,
            "{drill}"
        );
    }
}

#[test]
fn flush_wider_pour_covers_the_actual_trace_width() {
    let base = include_str!("../../../tests/fixtures/thm/thm001_2a_thin_trace/board.kicad_pcb");
    let route = base.replace("(width 0.15)", "(width 0.20)");
    let body = route.trim_end().strip_suffix(')').unwrap();
    for (bottom, top, expected) in [
        ("-0.1", "1", None),
        ("-1", "0.1", None),
        ("-0.099999", "1", Some(2.0)),
        ("-0.1", "0.1", Some(10.0)),
        ("-0.05", "0.05", Some(10.0)),
    ] {
        let notch = if expected == Some(2.0) {
            format!(
                "(xy 0 -0.1) (xy 4 -0.1) (xy 4 {bottom}) (xy 6 {bottom}) (xy 6 -0.1) (xy 10 -0.1)"
            )
        } else {
            format!("(xy 0 {bottom}) (xy 10 {bottom})")
        };
        let pts = format!("(pts {notch} (xy 10 {top}) (xy 0 {top}))");
        let board = format!(
            r#"{body} (zone (net "PWR_2A") (layer "F.Cu") (fill yes) (polygon {pts}) (filled_polygon (layer "F.Cu") {pts})))"#
        );
        let report = board_report(&board, "THM-001", "");
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), usize::from(expected.is_some()), "{bottom} {top}");
        if let Some(len) = expected {
            assert_eq!(ds[0]["metrics"]["exposed_length_mm"], len);
        }
    }
}

#[test]
fn a_terminal_free_loop_at_a_trunk_station_draws_no_rail_current() {
    let original = include_str!("../../../tests/fixtures/thm/thm001_2a_thin_trace/board.kicad_pcb");
    let extra = r#"(segment (start 5 0) (end 5 2) (width 0.10) (layer "F.Cu") (net "PWR_2A"))
        (segment (start 5 2) (end 6 2) (width 0.10) (layer "F.Cu") (net "PWR_2A"))
        (segment (start 6 2) (end 5 0) (width 0.10) (layer "F.Cu") (net "PWR_2A"))"#;
    let board = format!("{}{extra})", original.trim_end().strip_suffix(')').unwrap());
    let ds = board_report(&board, "THM-001", "")["diagnostics"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0]["subtype"], "series_established");
    assert_eq!(ds[0]["metrics"]["exposed_length_mm"], 10.0);
}

#[test]
fn linked_shunt_value_precedes_the_land_pattern_value() {
    let native = include_str!(
        "../../../tests/fixtures/dfm/dfm010_0402_tombstone/native_connections.kicad_pcb"
    );
    let sch = include_str!("../../../tests/fixtures/ee/ee003_usbc_independent_cc/main.kicad_sch");
    let connector = r#"(footprint "Connector:Power" (layer "F.Cu") (at 8.32 5) (property "Reference" "J7")
        (pad "1" smd rect (at 0 0) (size 0.5 0.5) (layers "F.Cu") (net "SIG1")))"#;
    for (pcb, schematic, count) in [
        ("10k", Some("0.05"), 1),
        ("0.05", Some("10k"), 0),
        ("0.05", None, 1),
        ("10k", None, 0),
        ("0.05", Some("unspecified"), 1),
    ] {
        let board = format!(
            "{}{connector})",
            native.trim_end().strip_suffix(')').unwrap()
        )
        .replace(
            r#"(property "Value" "22""#,
            &format!(r#"(property "Value" "{pcb}""#),
        );
        let linked = schematic.map(|v| sch.replace("5.1k", v));
        let report = design_report(
            &board,
            linked.as_deref(),
            "THM-001",
            "[nets.SIG1]\ncurrent_a=2\nsource_refs=['J7']",
        );
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), count, "{pcb} {schematic:?}");
        if count == 1 {
            assert_eq!(ds[0]["subtype"], "series_established");
        }
    }
}
