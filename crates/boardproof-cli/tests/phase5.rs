mod common;

use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, process::Command};

fn check(case: &str, args: &[&str], expected_code: i32) -> Value {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(case);
    let run = |threads| {
        Command::new(env!("CARGO_BIN_EXE_boardproof"))
            .current_dir(&dir)
            .env("RAYON_NUM_THREADS", threads)
            .args(["check", "--format", "json", "--engines", "rp"])
            .args(args)
            .output()
            .unwrap()
    };
    let serial = run("1");
    let parallel = run("8");
    assert_eq!(
        serial.status.code(),
        Some(expected_code),
        "{case}: {}",
        String::from_utf8_lossy(&serial.stderr)
    );
    assert_eq!(parallel.status, serial.status);
    assert_eq!(parallel.stdout, serial.stdout, "{case}");
    common::checked_report(&serial.stdout)
}
fn summaries(report: &Value, key: &str) -> Vec<Value> {
    report[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            json!([
                d["rule_id"],
                d["subtype"],
                d["severity"],
                d["metrics"],
                d["location"]["line"],
                d["waiver"]
            ])
        })
        .collect()
}
#[test]
fn detour_geometry_global_connectivity_and_coverage() {
    let mut cases = BTreeMap::new();
    for (case, status) in [
        ("rp002_long_slot_detour", "exact"),
        ("rp002_exceeds_search_bound", "exceeds_search_bound"),
        ("rp002_track_pth_nettie_bridge", "exact"),
        ("rp002_nettie_without_copper_fail", "disconnected"),
    ] {
        let r = check(
            &format!("rp/{case}"),
            &["board.kicad_pcb", "--disable-rule", "RP-001"],
            i32::from(status == "disconnected"),
        );
        let ret = r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["rule_id"] == "RP-002")
            .unwrap();
        let metrics = &ret["metrics"];
        assert_eq!(metrics["detour_status"], status);
        assert_eq!(metrics["islands_disconnected"], status == "disconnected");
        assert!(ret["location"]["line"].is_number());
        if status == "exact" {
            assert!(metrics["return_detour_mm"].as_f64().unwrap() < 40.);
            assert_eq!(ret["overlay_geometry"][0]["kind"], "polyline");
            assert_eq!(ret["overlay_geometry"][1]["kind"], "polygon");
        } else {
            assert!(metrics.get("return_detour_mm").is_none());
        }
        if case == "rp002_long_slot_detour" {
            assert_eq!(metrics["return_detour_mm"], 14.);
            assert_eq!(metrics["loop_area_mm2"], 12.);
        }
        if status == "exceeds_search_bound" {
            assert_eq!(metrics["return_detour_min_mm"], 40.);
        }
        cases.insert(case, summaries(&r, "diagnostics"));
    }
    insta::assert_json_snapshot!(cases);
}
#[test]
fn standalone_pair_with_a_layer_change() {
    let mut cases = BTreeMap::new();
    for (file, count) in [("via_mismatch", 1), ("via_equal", 0), ("via_branch", 0)] {
        let name = format!("{file}.kicad_pcb");
        let r = check(
            "rp/rp004_pair_asymmetry",
            &[&name, "--disable-rule", "RP-001,RP-002,RP-003"],
            0,
        );
        let rows = summaries(&r, "diagnostics");
        assert_eq!(rows.len(), count, "{file}");
        cases.insert(file, rows);
    }
    insta::assert_json_snapshot!(cases);
}

#[test]
fn pair_symmetry_variants_and_audited_waivers() {
    let fail = check("rp/rp004_pair_asymmetry", &["board.kicad_pcb"], 1);
    let clean = check("rp/rp004_pair_asymmetry", &["clean.kicad_pcb"], 0);
    assert_eq!(clean["diagnostics"], json!([]));
    let scoped = |v| {
        check(
            "waivers/variant_scoped_waiver",
            &["--variant", v],
            i32::from(v == "Production"),
        )
    };
    let waived = scoped("Prototype");
    let production = scoped("Production");
    let findings = summaries(&fail, "diagnostics");
    assert_eq!(findings.len(), 5);
    assert_eq!(summaries(&production, "diagnostics"), findings);
    assert_eq!(waived["summary"]["waived"], 5);
    assert_eq!(waived["diagnostics"], json!([]));
    let inline = check(
        "waivers/pair_inline",
        &["board.kicad_pcb", "--fail-on", "warning"],
        0,
    );
    assert_eq!(inline["summary"]["waived"], 1);
    let d = &inline["waived_diagnostics"][0];
    assert_eq!(d["waiver"]["source"], "inline_property");
    assert_eq!(d["refs"], json!(["J1", "U1"]));
    // The bent leg consists of two centerline segments, each sqrt(9² + 5²) mm.
    assert_eq!(d["metrics"]["neg_length_mm"], 20.59126);
    let nearby = check(
        "waivers/nearby_clearance_no_collision",
        &["board.kicad_pcb", "--strict-waivers"],
        1,
    );
    assert_eq!(nearby["summary"]["waived"], 1);
    assert_eq!(nearby["summary"]["errors"], 1);
    assert_ne!(
        nearby["diagnostics"][0]["fingerprint"],
        nearby["waived_diagnostics"][0]["fingerprint"]
    );
    insta::assert_json_snapshot!(json!({
        "active":findings, "clean":clean["diagnostics"],
        "scoped":summaries(&waived,"waived_diagnostics"), "inline":summaries(&inline,"waived_diagnostics"),
        "nearby":[nearby["diagnostics"][0]["fingerprint"],nearby["waived_diagnostics"][0]["fingerprint"]]
    }));
}

#[test]
fn explicit_pair_coverage_and_length_thresholds_work_independently() {
    use boardproof_config::{DiffPairConfig, EffectiveConfig, NetConfig};
    use boardproof_rules::{
        AnalysisContext, MetricValue, ReturnPathEngine, RunMetadata, SpatialIndex,
        run_engines_with_config,
    };
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rp/rp004_pair_asymmetry");
    let mut graph = boardproof_kicad::load_target(&dir.join("board.kicad_pcb")).unwrap();
    // Rename the tracks so only the explicit pair can select them.
    graph.tracks[0].net = Some("A".into());
    graph.tracks[1].net = Some("B".into());
    let spatial = SpatialIndex::build(&graph).unwrap();
    let run = RunMetadata::default();
    let mut config = EffectiveConfig::default_v1();
    config.return_path.auto_detect_nets = false;
    config.return_path.diff_pairs.push(DiffPairConfig {
        pos: "A".into(),
        neg: "B".into(),
        max_length_mismatch_mm: 4.0,
    });
    config.nets.insert(
        "B".into(),
        NetConfig {
            primary_ref_net: Some("AGND".into()),
            ..NetConfig::default()
        },
    );
    let check = |cfg: &EffectiveConfig| {
        run_engines_with_config(
            &[&ReturnPathEngine],
            &AnalysisContext {
                graph: &graph,
                spatial: &spatial,
                config: cfg,
                run: &run,
            },
        )
    };
    let ds = check(&config);
    assert!(ds.iter().any(|d| d.subtype == "asymmetric_split"));
    assert!(!ds.iter().any(|d| d.subtype == "length_mismatch"));
    let cov = ds
        .iter()
        .find(|d| d.subtype == "insufficient_coverage")
        .unwrap();
    assert_eq!(cov.metrics["coverage_pct"], MetricValue::Float(0.));
    assert_eq!(
        cov.metrics["primary_ref_net"],
        MetricValue::Text("AGND".into())
    );
    config
        .rules
        .entry("RP-003".into())
        .or_default()
        .min_net_length_mm = Some(22.0);
    assert!(!check(&config).iter().any(|d| d.rule_id == "RP-003"));
    config.return_path.ignore_nets = vec!["B".into()];
    assert!(check(&config).is_empty());
}
