mod common;

use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, process::Command};
const JLC: &str = "jlcpcb-2l-1oz";
const MULTI: &str = "jlcpcb-2l-1oz,eurocircuits-2l-class6";

fn run(
    case: &str,
    file: &str,
    profiles: &str,
    rules: &[u8],
    threads: &str,
    args: &[&str],
) -> (i32, Vec<u8>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/dfm")
        .join(case);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_boardproof"));
    cmd.current_dir(dir)
        .env("RAYON_NUM_THREADS", threads)
        .args([
            "check",
            "--engines",
            "dfm",
            "--format",
            "json",
            "--fab-profile",
            profiles,
        ]);
    if !rules.is_empty() {
        let disabled = (1..=12)
            .filter(|n| !rules.contains(n))
            .map(|n| format!("DFM-{n:03}"))
            .collect::<Vec<_>>()
            .join(",");
        cmd.args(["--disable-rule", &disabled]);
    }
    let result = cmd
        .args(args)
        .arg(format!("{file}.kicad_pcb"))
        .output()
        .unwrap();
    let code = result.status.code().unwrap();
    assert!(
        code <= 1,
        "{case}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    (code, result.stdout)
}
#[test]
fn fabrication_and_assembly_fixtures() {
    let mut summaries = BTreeMap::new();
    let mut waivers = BTreeMap::new();
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        &'static [u8],
        usize,
    );
    let cases: &[Case] = &[
        (
            "dfm001_jlcpcb_2oz_0_155mm_fail",
            "board",
            "jlcpcb-2l-2oz",
            &[1],
            3,
        ),
        (
            "dfm002_pcbway_warn_and_nettie",
            "board",
            "pcbway-2l-1oz",
            &[2],
            1,
        ),
        ("dfm002_arc_within_5um_threshold", "board", JLC, &[2], 1),
        ("dfm002_arc_within_5um_threshold", "clean", JLC, &[2], 0),
        ("dfm002_zone_boundary", "board", JLC, &[2], 1),
        ("jlcpcb_4l", "smd_spacing", "jlcpcb-4l-1oz", &[2], 1),
        ("jlcpcb_4l", "spacing_clean", "jlcpcb-4l-1oz", &[2], 0),
        ("dfm003_round_and_slotted_drills", "board", JLC, &[3], 3),
        ("dfm004_jlcpcb_1oz_pth_0_16mm_fail", "board", JLC, &[4], 2),
        ("dfm004_padstack_fcu_ok_bcu_fail", "board", JLC, &[4], 1),
        ("dfm004_trapezoid_and_custom_anchor", "board", JLC, &[4], 2),
        ("dfm004_eurocircuits_toolsize", "board", MULTI, &[4], 2),
        ("dfm004_multifab_independent", "board", MULTI, &[4], 0),
        ("dfm004_copper_offset_invar", "board", JLC, &[4, 6], 3),
        ("dfm004_copper_offset_invar", "centered", JLC, &[4, 6], 1),
        ("dfm005_edge_and_cutout", "board", JLC, &[5], 2),
        ("dfm006_rotated_slot_vs_round", "board", JLC, &[6], 2),
        ("dfm002_artwork", "joined", JLC, &[2], 0),
        ("dfm002_artwork", "gap", JLC, &[2], 1),
        ("dfm007_mask_dams", "board", JLC, &[7], 2),
        ("dfm007_mask_dams", "same_terminal", JLC, &[2, 7], 0),
        ("dfm007_mask_dams", "distinct_terminals", JLC, &[2, 7], 2),
        ("dfm008_silkscreen", "board", JLC, &[8], 3),
        ("dfm009_acute_junctions", "board", JLC, &[9], 1),
        ("dfm010_0402_tombstone", "board", JLC, &[10], 1),
        ("dfm010_0402_tombstone", "balanced", JLC, &[10], 0),
        ("dfm011_via_in_pad", "board", JLC, &[11], 1),
        ("dfm012_fp_rect_slot_and_bezier", "board", JLC, &[12], 0),
        ("dfm012_fp_rect_slot_and_bezier", "broken", JLC, &[12], 3),
        ("dfm005_edge_and_cutout", "near_curve", JLC, &[5], 1),
        ("dfm005_edge_and_cutout", "clear_curve", JLC, &[5], 0),
        ("dfm009_acute_junctions", "teardrop", JLC, &[9], 0),
        ("dfm009_acute_junctions", "overlap", JLC, &[9], 0),
        ("dfm009_acute_junctions", "near_endpoint", JLC, &[9], 1),
        ("dfm009_acute_junctions", "pad_entry", JLC, &[9], 1),
        ("dfm010_0402_tombstone", "wide_trace", JLC, &[10], 1),
        ("dfm011_via_in_pad", "numbered_thermal", JLC, &[11], 0),
        ("clean", "board", JLC, &[], 0),
        (
            "../rp/rp001_agnd_dgnd_domain_split",
            "physical_ties",
            JLC,
            &[2],
            0,
        ),
        (
            "dfm002_pcbway_warn_and_nettie",
            "short_outside_bridge",
            JLC,
            &[2],
            1,
        ),
        ("dfm005_edge_and_cutout", "near_slot", JLC, &[5], 1),
        ("dfm005_edge_and_cutout", "clear_slot", JLC, &[5], 0),
        ("dfm008_silkscreen", "solid_logo", JLC, &[8], 0),
        ("dfm010_0402_tombstone", "unfitted", JLC, &[10], 0),
    ];
    for &(case, file, profiles, rules, count) in cases {
        let serial = run(case, file, profiles, rules, "1", &[]);
        assert_eq!(serial, run(case, file, profiles, rules, "8", &[]), "{case}");
        let report: Value = common::checked_report(&serial.1);
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), count, "{case}/{file}: {ds:?}");
        assert_eq!(
            serial.0,
            i32::from(ds.iter().any(|d| d["severity"] == "error"))
        );
        let mut rows = vec![];
        for d in ds {
            let m = &d["metrics"];
            if matches!(
                d["rule_id"].as_str(),
                Some("DFM-009" | "DFM-010" | "DFM-012")
            ) {
                assert!(m.get("fab_profile").is_none() && m.get("fab_spec_revision").is_none());
            } else {
                assert!(
                    m["fab_spec_revision"].is_string()
                        && profiles.split(',').any(|s| m["fab_profile"] == s)
                );
            }
            if d["rule_id"] == "DFM-002" {
                assert_eq!(d["overlay_geometry"][0]["kind"], "polyline")
            }
            rows.push(json!([
                d["rule_id"],
                d["subtype"],
                d["severity"],
                d["location"]["scope"],
                m["fab_profile"],
                m["measured_mm"],
                m["limit_mm"],
                d["refs"],
                d["nets"]
            ]));
        }
        if count > 0 {
            let (code, output) = run(
                case,
                file,
                profiles,
                rules,
                "1",
                &["--config", "../waived.toml"],
            );
            let waived: Value = common::checked_report(&output);
            assert_eq!(code, 0);
            assert_eq!(waived["diagnostics"], json!([]));
            let ws = waived["waived_diagnostics"].as_array().unwrap();
            assert_eq!(ws.len(), ds.len());
            for (w, d) in ws.iter().zip(ds) {
                assert_eq!(w["fingerprint"], d["fingerprint"]);
                assert_eq!(w["waiver"]["source"], "config_file");
                waivers
                    .entry(w["rule_id"].as_str().unwrap().to_owned())
                    .or_insert_with(|| w["waiver"].clone());
            }
        }
        summaries.insert(format!("{case}/{file}"), rows);
    }
    insta::assert_json_snapshot!(summaries);
    assert_eq!(waivers.len(), 12);
    insta::assert_json_snapshot!("rule_waivers", waivers);
}
#[test]
fn a_reported_fingerprint_waives_only_its_finding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("boardproof.toml");
    std::fs::write(&path, "").unwrap();
    let check = || {
        common::checked_report(
            &run(
                "profile_applicability",
                "board",
                JLC,
                &[],
                "1",
                &["--config", path.to_str().unwrap()],
            )
            .1,
        )
    };
    let before = check();
    let findings = before["diagnostics"].as_array().unwrap();
    let picked = findings
        .iter()
        .find(|d| d["subtype"] == "layer_count")
        .unwrap();
    let fp = picked["fingerprint"].as_str().unwrap();
    std::fs::write(
        &path,
        format!(
            "[[waivers]]\nrule='DFM-PROFILE'\nreason='Approved layer count'\nfingerprint='{fp}'"
        ),
    )
    .unwrap();
    let after = check();
    assert_eq!(after["waived_diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(after["waived_diagnostics"][0]["fingerprint"], fp);
    let rest: Vec<_> = findings
        .iter()
        .filter(|d| d["fingerprint"] != fp)
        .cloned()
        .collect();
    assert_eq!(after["diagnostics"], json!(rest));
}

#[test]
fn profile_meta_findings_support_exact_and_wildcard_waivers() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("boardproof.toml");
    for selector in ["DFM-PROFILE", "DFM-*"] {
        std::fs::write(
            &path,
            format!("[[waivers]]\nrule='{selector}'\nreason='Fixture profile mismatch'\n"),
        )
        .unwrap();
        let (_, bytes) = run(
            "profile_applicability",
            "board",
            JLC,
            &[],
            "1",
            &["--config", path.to_str().unwrap()],
        );
        let report: Value = common::checked_report(&bytes);
        let mut subtypes: Vec<_> = report["waived_diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["rule_id"] == "DFM-PROFILE")
            .map(|d| d["subtype"].as_str().unwrap())
            .collect();
        subtypes.sort();
        assert_eq!(subtypes, ["copper_weight", "layer_count"]);
    }
}

#[test]
fn applicability_and_force_switch() {
    let (_, data) = run(
        "dfm004_padstack_fcu_ok_bcu_fail",
        "stripped",
        JLC,
        &[4],
        "1",
        &["--force-fab-profile"],
    );
    let stripped: Value = common::checked_report(&data);
    assert_eq!(stripped["diagnostics"], json!([]));
    let findings = |args: &[&str], profiles: &str| {
        let (_, data) = run("profile_applicability", "board", profiles, &[], "2", args);
        let report: Value = common::checked_report(&data);
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["subtype"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        findings(&[], JLC),
        ["missing_outline", "copper_weight", "layer_count"]
    );
    assert_eq!(
        findings(&["--force-fab-profile"], JLC),
        ["trace_width", "missing_outline", "copper_weight"]
    );
    assert_eq!(
        findings(&["--config", "custom.toml"], "local-4l"),
        ["missing_outline"]
    );
}

fn board_diagnostics(board: &str, profiles: &str, rules: &[u8], config: &str) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("case.kicad_pcb"), board).unwrap();
    std::fs::write(tmp.path().join("boardproof.toml"), config).unwrap();
    let check = |threads| {
        run(
            tmp.path().to_str().unwrap(),
            "case",
            profiles,
            rules,
            threads,
            &[],
        )
    };
    let serial = check("1");
    assert_eq!(serial, check("8"));
    common::checked_report(&serial.1)
}

#[test]
fn pour_spacing_waivers_survive_spatial_index_rebuilds() {
    let native =
        include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");
    let before = board_diagnostics(native, JLC, &[2], "");
    let target = before["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| {
            d["kicad_uuids"].as_array().unwrap().iter().any(|id| {
                before["project"]["zone_fill_states"]
                    .get(id.as_str().unwrap())
                    .is_some()
            })
        })
        .unwrap();
    let pin = format!(
        "[[waivers]]\nrule='DFM-002'\nfingerprint='{}'\nreason='Reviewed USB pour clearance'",
        target["fingerprint"].as_str().unwrap()
    );
    let extra = r#"(segment (start 100 100) (end 101 100) (width 0.2) (layer "F.Cu") (net "AUX"))"#;
    let board = format!("{}{extra})", native.trim_end().strip_suffix(')').unwrap());
    let after = board_diagnostics(&board, JLC, &[2], &pin);
    assert_eq!(after["waived_diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(
        after["waived_diagnostics"][0]["fingerprint"],
        target["fingerprint"]
    );
    assert_eq!(
        after["diagnostics"].as_array().unwrap().len() + 1,
        before["diagnostics"].as_array().unwrap().len()
    );
}

fn add_to_clean_board(items: &str) -> String {
    let board = include_str!("../../../tests/fixtures/dfm/clean/board.kicad_pcb");
    format!(
        "{}\n{items}\n)",
        board.trim_end().strip_suffix(')').unwrap()
    )
}

const ABUTTING_TIE: &str = r#"(footprint "NetTie:Abutting" (layer "F.Cu") (at 10 10)
    (property "Reference" "NT1") (net_tie_pad_groups "1,2")
    (pad "1" smd rect (at 0 0) (size 0.5 0.5) (layers "F.Cu" "F.Mask") (net "GNDA"))
    (pad "2" smd rect (at 0.5 0) (size 0.5 0.5) (layers "F.Cu" "F.Mask") (net "DGND")))"#;

#[test]
fn abutting_net_tie_exempts_only_a_route_landing_on_its_own_pad() {
    for (end, expected) in [("8 10", 0), ("12 10", 1)] {
        let trace = format!(
            r#"(segment (start 10 10) (end {end}) (width 0.6) (layer "F.Cu") (net "GNDA"))"#
        );
        let board = add_to_clean_board(&format!("{ABUTTING_TIE}\n{trace}"));
        let ds = board_diagnostics(&board, JLC, &[2], "");
        assert_eq!(
            ds["diagnostics"].as_array().unwrap().len(),
            expected,
            "{ds}"
        );
        let undeclared = board.replace(r#"(net_tie_pad_groups "1,2")"#, "");
        assert_eq!(
            board_diagnostics(&undeclared, JLC, &[2], "")["diagnostics"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}

#[test]
fn native_0201_and_rotated_0402_fills_distinguish_solid_lands_from_spokes() {
    let native = include_str!(
        "../../../tests/fixtures/dfm/dfm010_0402_tombstone/native_connections.kicad_pcb"
    );
    let report = board_diagnostics(native, JLC, &[10], "");
    let states = report["project"]["zone_fill_states"].as_object().unwrap();
    assert_eq!(states.len(), 4);
    assert!(
        states
            .values()
            .all(|z| z["F.Cu"] == "unverified_cached_fill")
    );
    let ds = report["diagnostics"].as_array().unwrap();
    let mut refs: Vec<_> = ds
        .iter()
        .map(|d| {
            assert_eq!(d["subtype"], "thermal_asymmetry");
            assert_eq!(d["metrics"]["solid_pour"], true);
            assert_eq!(d["metrics"]["thin_trace_mm"], 0.15);
            d["refs"][0].as_str().unwrap()
        })
        .collect();
    refs.sort_unstable();
    // R1 and R2 each have two extra paste-only stencil apertures.
    assert_eq!(refs, ["R1", "R3"]);
}

#[test]
fn rectangular_pad_corners_only_have_inward_edge_rays() {
    for (end, warn) in [
        ("12 12", false),
        ("8 12", false),
        ("12 8", false),
        ("8 8", false),
        ("12 12.000002", true),
    ] {
        let layout = format!(
            r#"(footprint "Test:Square" (layer "F.Cu") (at 10 10) (property "Reference" "TP2")
            (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu" "F.Mask") (net "GNDA")))
            (segment (start 10 10) (end {end}) (width 0.2) (layer "F.Cu") (net "GNDA"))"#
        );
        let report = board_diagnostics(&add_to_clean_board(&layout), JLC, &[9], "");
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), usize::from(warn), "{end}");
        if warn {
            assert_eq!(ds[0]["subtype"], "acute_pad_entry");
        }
    }
}

#[test]
fn generated_teardrop_exemption_uses_the_layer_fill_state() {
    let native =
        include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");
    // The saved B.Cu track runs from the ground via at (2, 8) to (2, 12).
    let branch = r#"(segment (start 2 12) (end 3 10) (width 0.2) (layer "B.Cu") (net "GND"))"#;
    let id = "45ad21a3-fd36-4af5-875b-8727767b9a33";
    let pts = "(pts (xy 1.85 11.6) (xy 2.4 11.6) (xy 2.15 12.15) (xy 1.85 12.15))";
    let zone = |cache: &str| {
        format!(
            r#"(zone (net "GND") (layer "B.Cu") (uuid "{id}")
        (attr (teardrop (type track_end))) (fill yes) (polygon {pts}) {cache})"#
        )
    };
    let cached = zone(&format!(r#"(filled_polygon (layer "B.Cu") {pts})"#));
    let uncached = zone("");
    let intrusion =
        r#"(via (at 2.2 11.8) (size 0.25) (drill 0.1) (layers "F.Cu" "B.Cu") (net "USB_VBUS"))"#;
    let check = |teardrop: &str, extra: &str| {
        let pcb = format!(
            "{}\n{branch}\n{teardrop}\n{extra})",
            native.trim_end().strip_suffix(')').unwrap()
        );
        board_diagnostics(&pcb, JLC, &[9], "")
    };
    let original = board_diagnostics(native, JLC, &[9], "");
    let bare = check("", intrusion);
    assert_eq!(
        bare["diagnostics"].as_array().unwrap().len(),
        original["diagnostics"].as_array().unwrap().len() + 1
    );
    assert!(
        bare["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["subtype"] == "acute_junction"
                && d["location"]["scope"] == "B.Cu"
                && d["location"]["x_mm"] == 2.0
                && d["location"]["y_mm"] == 12.0
                && d["metrics"]["angle_deg"] == 26.565)
    );
    for (teardrop, extra, state, expected) in [
        (&cached, "", "unverified_cached_fill", &original),
        (&uncached, "", "uncached_teardrop", &original),
        (&cached, intrusion, "stale_fill_detected", &bare),
    ] {
        let report = check(teardrop, extra);
        assert_eq!(report["project"]["zone_fill_states"][id]["B.Cu"], state);
        assert_eq!(report["diagnostics"], expected["diagnostics"], "{state}");
    }
}

#[test]
fn teardrops_at_drilled_terminals_require_same_layer_copper_contact() {
    let routes = r#"(segment (start 10 10) (end 12 10) (width 0.1) (layer "F.Cu") (net "GNDA"))
        (segment (start 10 10) (end 12 11) (width 0.1) (layer "F.Cu") (net "GNDA"))"#;
    for terminal in [
        r#"(via (at 10 10) (size 0.8) (drill 0.4) (layers "F.Cu" "B.Cu") (net "GNDA") (teardrops (enabled yes)))"#,
        r#"(footprint "Test:J2" (at 10 10) (layer "F.Cu") (property "Reference" "J2")
            (pad "1" thru_hole circle (at 0 0) (size 0.8 0.8) (drill 0.4) (layers "*.Cu" "*.Mask") (net "GNDA") (teardrops (enabled yes))))"#,
    ] {
        for (land, routes, clean) in [
            (terminal.to_owned(), routes.to_owned(), true),
            (
                terminal.replace("enabled yes", "enabled no"),
                routes.to_owned(),
                false,
            ),
            (terminal.replace("GNDA", "DGND"), routes.to_owned(), false),
            (
                terminal.to_owned(),
                routes
                    .replace("12 10", "10.09 10")
                    .replace("12 11", "10.09 10.04"),
                false,
            ),
        ] {
            let report = board_diagnostics(
                &add_to_clean_board(&format!("{land}\n{routes}")),
                JLC,
                &[9],
                "",
            );
            let findings = report["diagnostics"].as_array().unwrap();
            assert_eq!(findings.is_empty(), clean, "{report}");
            if !clean {
                assert!(findings.iter().any(|d| d["subtype"] == "acute_junction"));
            }
        }
    }
}

#[test]
fn rectangular_plated_pad_entry_survives_drill_subtraction() {
    let layout = r#"(footprint "Connector:Header" (layer "F.Cu") (at 10 10) (property "Reference" "J7")
        (pad "1" thru_hole rect (at 0 0) (size 3 1) (drill 0.4) (layers "*.Cu" "*.Mask") (net "GNDA")))
        (segment (start 10 10) (end 13 11.5) (width 0.15) (layer "F.Cu") (net "GNDA"))"#;
    let report = board_diagnostics(&add_to_clean_board(layout), JLC, &[9], "");
    assert_eq!(report["diagnostics"][0]["subtype"], "acute_pad_entry");
    assert_eq!(report["diagnostics"][0]["metrics"]["angle_deg"], 26.565);
    let orthogonal = layout.replace("13 11.5", "10 12");
    assert_eq!(
        board_diagnostics(&add_to_clean_board(&orthogonal), JLC, &[9], "")["diagnostics"],
        json!([])
    );
}

#[test]
fn unnamed_footprints_do_not_create_blank_references() {
    let silk = r#"(footprint "Graphic:Marker" (layer "F.Cu") (at 0 0)
        (fp_line (start -0.1 0) (end 0.1 0) (stroke (width 0.04) (type solid)) (layer "F.SilkS")))"#;
    let board = add_to_clean_board(silk);
    for (design, refs) in [
        (board.clone(), json!(["R1"])),
        (
            board.replace(r#"(property "Reference" "R1")"#, ""),
            json!([]),
        ),
    ] {
        let report = board_diagnostics(&design, JLC, &[8], "");
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), 2);
        assert_eq!(
            ds.iter().find(|d| d["subtype"] == "stroke_width").unwrap()["refs"],
            json!([])
        );
        assert_eq!(
            ds.iter().find(|d| d["subtype"] == "silk_to_pad").unwrap()["refs"],
            refs
        );
    }
}

#[test]
fn fully_rounded_odd_nm_lands_have_the_same_clearance_as_capsules() {
    for (width, angle) in [("0.500001", 0), ("0.700001", 90)] {
        let items = format!(
            r#"(footprint "Test:Rounded" (layer "F.Cu") (at 10 10) (property "Reference" "TP1")
            (pad "1" smd roundrect (at 0 0 {angle}) (size {width} 0.500001) (roundrect_rratio 0.5)
                (layers "F.Cu" "F.Mask") (net "VSSA")))
            (segment (start 10.44 9) (end 10.44 11) (width 0.2) (layer "F.Cu") (net "USB_VBUS"))"#
        );
        let round = add_to_clean_board(&items);
        let oval = round
            .replace("smd roundrect", "smd oval")
            .replace("(roundrect_rratio 0.5)", "");
        let ds = &board_diagnostics(&round, JLC, &[2], "")["diagnostics"];
        assert_eq!(ds, &board_diagnostics(&oval, JLC, &[2], "")["diagnostics"]);
        assert_eq!(ds.as_array().unwrap().len(), 1);
        assert_eq!(ds[0]["metrics"]["measured_mm"], 0.089999);
    }
}

#[test]
fn empty_visible_labels_have_no_printed_ink() {
    for label in ["", "U"] {
        let graphic = format!(
            r#"(gr_text "{label}" (at 0 0) (layer "F.SilkS")
            (effects (font (size 0.6 0.4) (thickness 0.05))))"#
        );
        let report = board_diagnostics(&add_to_clean_board(&graphic), JLC, &[8], "");
        let mut kinds: Vec<_> = report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["subtype"].as_str().unwrap())
            .collect();
        kinds.sort_unstable();
        if label.is_empty() {
            assert!(kinds.is_empty());
        } else {
            assert_eq!(kinds, ["silk_to_pad", "stroke_width", "text_height"]);
        }
    }
}

#[test]
fn filled_silk_checks_ink_clearance_with_or_without_an_outline_stroke() {
    for fill in ["(fill solid)", "", "(fill none)"] {
        let graphic = format!(
            r#"(gr_poly (pts (xy -0.1 -0.1) (xy 0.1 -0.1) (xy 0 0.1))
            (stroke (width 0.02) (type solid)) {fill} (layer "F.SilkS"))"#
        );
        let board = add_to_clean_board(&graphic);
        let report = board_diagnostics(&board, JLC, &[8], "");
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(
            ds.iter().filter(|d| d["subtype"] == "silk_to_pad").count(),
            1
        );
        assert_eq!(
            ds.iter().filter(|d| d["subtype"] == "stroke_width").count(),
            usize::from(fill == "(fill none)")
        );
    }
}

#[test]
fn shared_mask_openings_only_exempt_declared_tie_partners() {
    for side in ["F", "B"] {
        let board = add_to_clean_board(
            &ABUTTING_TIE
                .replace("F.Cu", &format!("{side}.Cu"))
                .replace("F.Mask", &format!("{side}.Mask")),
        );
        assert_eq!(
            board_diagnostics(&board, JLC, &[7], "")["diagnostics"],
            json!([])
        );
        let control = board.replace(r#"(net_tie_pad_groups "1,2")"#, "");
        let report = board_diagnostics(&control, JLC, &[7], "");
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0]["metrics"]["measured_mm"], 0.0);
        assert_eq!(ds[0]["location"]["scope"], format!("{side}.Mask"));
    }
}

#[test]
fn missing_copper_on_retained_plated_layers_reports_total_breakout() {
    let via = r#"(via (at -10 10) (size 0.39) (drill 0.4) (layers "F.Cu" "B.Cu")
        (net "GNDA") (remove_unused_layers yes) (keep_end_layers yes))"#;
    let pth = r#"(footprint "Connector:Header" (layer "F.Cu") (at -15 10) (property "Reference" "J7")
        (pad "1" thru_hole circle (at 0 0) (size 0.6 0.6) (drill 0.6) (layers "*.Cu" "*.Mask")
          (remove_unused_layers yes) (keep_end_layers yes) (net "GNDA")))"#;
    let board = add_to_clean_board(&format!("{via}\n{pth}"));
    let report = board_diagnostics(&board, JLC, &[4], "");
    let ds = report["diagnostics"].as_array().unwrap();
    assert_eq!(ds.len(), 4, "{ds:?}");
    for side in ["F.Cu", "B.Cu"] {
        for (kind, mm) in [("via", -0.005), ("pth_pad", 0.0)] {
            assert!(ds.iter().any(|d| d["location"]["scope"] == side
                && d["subtype"] == kind
                && d["severity"] == "error"
                && d["metrics"]["measured_mm"] == mm));
        }
    }
    let restored = board
        .replace("(size 0.39)", "(size 1)")
        .replace("(size 0.6 0.6)", "(size 1.4 1.4)");
    assert_eq!(
        board_diagnostics(&restored, JLC, &[4], "")["diagnostics"],
        json!([])
    );
}

#[test]
fn castellation_follows_segmented_and_arced_cuts_but_preserves_slot_clearance() {
    let pad = r#"(footprint "Module:Castellation" (layer "F.Cu") (at -10 10) (property "Reference" "U9")
        (pad "1" thru_hole circle (at 0 0) (size 1.4 1.4) (drill 0.6) (layers "*.Cu" "*.Mask") (net "GNDA")))"#;
    for bend in [
        r#"(gr_line (start -10.1 10) (end -10 10) (layer "Edge.Cuts"))"#,
        r#"(gr_arc (start -10.1 10) (mid -10.05 10.045) (end -10 10) (layer "Edge.Cuts"))"#,
    ] {
        let cut = format!(
            r#"(gr_line (start -15 10) (end -10.1 10) (layer "Edge.Cuts"))
            {bend} (gr_line (start -10 10) (end -5 10) (layer "Edge.Cuts"))"#
        );
        let slot = r#"(gr_rect (start -10.5 9.1) (end -9.5 9.2) (layer "Edge.Cuts"))"#;
        let clean = add_to_clean_board(&format!("{pad}\n{cut}"));
        assert_eq!(
            board_diagnostics(&clean, JLC, &[5], "")["diagnostics"],
            json!([])
        );
        let board = add_to_clean_board(&format!("{pad}\n{cut}\n{slot}"));
        let report = board_diagnostics(&board, JLC, &[5], "");
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), 2);
        assert!(
            ds.iter()
                .all(|d| d["metrics"]["measured_mm"] == 0.1 && d["refs"] == json!(["U9"]))
        );
    }
}

#[test]
fn board_level_findings_and_pinned_waivers_survive_fab_changes() {
    let native = include_str!(
        "../../../tests/fixtures/dfm/dfm010_0402_tombstone/native_connections.kicad_pcb"
    );
    let routes = r#"(segment (start 25 5) (end 27 5) (width 0.15) (layer "F.Cu") (net "USB_VBUS"))
        (segment (start 25 5) (end 27 6) (width 0.15) (layer "F.Cu") (net "USB_VBUS"))"#;
    let board = format!(
        "{}\n{routes})",
        native.trim_end().strip_suffix(')').unwrap()
    )
    .replace(r#"(layer "Edge.Cuts")"#, r#"(layer "Dwgs.User")"#);
    let custom = include_str!("../../../tests/fixtures/dfm/profile_applicability/custom.toml");
    let ds = |r: &Value| {
        r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["rule_id"] != "DFM-PROFILE")
            .cloned()
            .collect::<Vec<_>>()
    };
    let expected = ds(&board_diagnostics(&board, JLC, &[9, 10, 12], custom));
    assert_eq!(expected.len(), 4);
    let pinned: Vec<_> = ["DFM-009", "DFM-010", "DFM-012"]
        .iter()
        .map(|id| {
            expected
                .iter()
                .find(|d| d["rule_id"] == *id)
                .unwrap()
                .clone()
        })
        .collect();
    let mut config = custom.to_owned();
    for d in &pinned {
        config.push_str(&format!(
            "\n[[waivers]]\nrule='{}'\nfingerprint='{}'\nreason='Reviewed geometry'\n",
            d["rule_id"].as_str().unwrap(),
            d["fingerprint"].as_str().unwrap()
        ));
    }
    for profiles in [MULTI, "eurocircuits-2l-class6,jlcpcb-2l-1oz", "local-4l"] {
        assert_eq!(
            ds(&board_diagnostics(&board, profiles, &[9, 10, 12], custom)),
            expected
        );
        let waived = board_diagnostics(&board, profiles, &[9, 10, 12], &config);
        assert_eq!(
            ds(&waived),
            expected
                .iter()
                .filter(|d| !pinned.contains(d))
                .cloned()
                .collect::<Vec<_>>()
        );
        let ws = waived["waived_diagnostics"].as_array().unwrap();
        assert_eq!(ws.len(), pinned.len());
        for p in &pinned {
            assert!(ws.iter().any(|w| w["fingerprint"] == p["fingerprint"]));
        }
    }
}

#[test]
fn manufacturer_selection_checks_the_detected_stackup_and_ordered_process() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/dfm/jlcpcb_4l");
    let report = |file: &str, args: &[&str], threads: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_boardproof"))
            .current_dir(&dir)
            .env("RAYON_NUM_THREADS", threads)
            .args([
                "check",
                file,
                "--engines",
                "dfm",
                "--format",
                "json",
                "--fail-on",
                "none",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let auto = ["--fab", "jlcpcb"];
    let standard = report("board.kicad_pcb", &auto, "1");
    assert_eq!(standard, report("board.kicad_pcb", &auto, "8"));
    let standard = common::checked_report(&standard);
    assert_eq!(
        standard["project"]["fab_profiles"],
        json!(["jlcpcb-4l-1oz"])
    );
    assert_eq!(standard["project"]["silkscreen"], "standard");
    let mut limits: Vec<_> = standard["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            assert_eq!(d["rule_id"], "DFM-008");
            assert_eq!(d["metrics"]["silkscreen"], "standard");
            (d["subtype"].as_str().unwrap(), &d["metrics"]["limit_mm"])
        })
        .collect();
    limits.sort_by_key(|row| row.0);
    insta::assert_json_snapshot!(limits, @r#"
    [
      [
        "stroke_width",
        0.15
      ],
      [
        "text_height",
        1.0
      ]
    ]
    "#);
    let high = common::checked_report(&report(
        "board.kicad_pcb",
        &["--fab", "jlcpcb", "--silkscreen", "high-precision"],
        "8",
    ));
    assert_eq!(high["project"]["silkscreen"], "high-precision");
    assert_eq!(high["diagnostics"], json!([]));
    for args in [&[][..], &["--fab", "pcbway"][..]] {
        let unmatched = common::checked_report(&report("board.kicad_pcb", args, "1"));
        assert_eq!(unmatched["project"]["fab_profiles"], json!([]));
        assert!(unmatched["project"]["fab_note"].is_string());
        let profile_findings: Vec<_> = unmatched["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["rule_id"] == "DFM-PROFILE")
            .map(|d| (&d["subtype"], &d["severity"]))
            .collect();
        if args.is_empty() {
            assert!(profile_findings.is_empty());
        } else {
            assert_eq!(
                json!(profile_findings),
                json!([["no_matching_profile", "info"]])
            );
        }
        assert!(unmatched["project"]["skipped_rules"]["DFM-008"].is_string());
        assert!(unmatched["project"]["skipped_rules"]["DFM-012"].is_null());
    }
    let holes = common::checked_report(&report("drill_spacing.kicad_pcb", &auto, "1"));
    let spacing: Vec<_> = holes["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["rule_id"] == "DFM-006")
        .collect();
    assert_eq!(spacing.len(), 1);
    assert_eq!(spacing[0]["metrics"]["limit_mm"], 0.45);
    assert_eq!(spacing[0]["metrics"]["measured_mm"], 0.44);
}
