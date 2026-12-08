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
        let report: Value = serde_json::from_slice(&serial.1).unwrap();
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
            let waived: Value = serde_json::from_slice(&bytes).unwrap();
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
