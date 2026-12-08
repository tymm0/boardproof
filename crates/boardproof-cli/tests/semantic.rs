use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/ee")
}
fn run(
    folder: &str,
    id: u8,
    config: Option<&str>,
    threads: &str,
    flags: &[&str],
) -> (i32, Vec<u8>) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_boardproof"));
    let disabled = (1..=12)
        .filter(|n| *n != id)
        .map(|n| format!("EE-{n:03}"))
        .collect::<Vec<_>>()
        .join(",");
    cmd.current_dir(root().join(folder))
        .env("RAYON_NUM_THREADS", threads)
        .args([
            "check",
            "--format",
            "json",
            "--engines",
            "ee",
            "--disable-rule",
            &disabled,
        ])
        .args(flags);
    if let Some(cfg) = config {
        cmd.args(["--config", cfg]);
    }
    let output = cmd.arg("main.kicad_sch").output().unwrap();
    let code = output.status.code().unwrap();
    assert!(
        code <= 1,
        "{folder}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    (code, output.stdout)
}
#[test]
fn semantic_fixtures() {
    let cases: &[(u8, &str, Option<&str>, &[&str])] = &[
        (7, "ee007_unswitched", None, &[]),
        (
            3,
            "ee003_generic_sense_ic",
            None,
            &["invalid_cc_termination"],
        ),
        (2, "ee002_solid_pour", None, &[]),
        (4, "ee004_separate_branch", None, &[]),
        (5, "ee005_missing_pullup", Some("offboard.toml"), &[]),
        (7, "ee007_reverse_diode", None, &["missing_flyback_path"]),
        (7, "ee007_flyback", None, &[]),
        (8, "ee008_active_oscillator", None, &[]),
        (1, "ee001_dnp_bypass", None, &["missing_decoupling"]),
        (1, "ee001_ferrite_bypass", None, &[]),
        (2, "ee002_beyond_search", None, &["decoupling_placement"]),
        (2, "ee002_two_via_failure", None, &["decoupling_placement"]),
        (2, "ee002_closer_2via_vs_valid_0via", None, &[]),
        (2, "ee002_ineligible_6mm_vs_4mm_7mm", None, &[]),
        (3, "ee003_usbc_shared_cc", None, &["shared_cc"]),
        (3, "ee003_usbc_independent_cc", None, &[]),
        (3, "ee003_usbc_20pct_vs_10pct_network", None, &[]),
        (
            3,
            "ee003_usbc_20pct_vs_10pct_network",
            Some("detect.toml"),
            &["invalid_cc_termination"],
        ),
        (3, "ee003_usbc_pd_controller", None, &[]),
        (3, "ee003_pd_controller_cc_short", None, &["shared_cc"]),
        (
            4,
            "ee004_no_protection",
            None,
            &["missing_esd_clamp", "missing_esd_clamp"],
        ),
        (
            4,
            "ee004_clamp_behind_mcu",
            None,
            &["clamp_after_receiver", "clamp_after_receiver"],
        ),
        (4, "ee004_clamp_at_port", None, &[]),
        (5, "ee005_missing_pullup", None, &["missing_pullup"]),
        (5, "ee005_006_clean", None, &[]),
        (
            6,
            "ee006_parallel_domain",
            None,
            &["voltage_domain_mismatch", "pullup_resistance"],
        ),
        (6, "ee005_006_clean", None, &[]),
        (
            7,
            "ee007_l298_missing_diodes",
            None,
            &["missing_flyback_path"],
        ),
        (7, "ee007_hbridge_clamps", None, &[]),
        (7, "ee007_integrated_driver", None, &[]),
        (
            7,
            "ee007_uln2003_floating_com",
            None,
            &["clamp_common_disconnected"],
        ),
        (7, "ee007_uln2003_com_tied", None, &[]),
        (8, "ee008_long_trace", None, &["long_crystal_trace"]),
        (8, "ee008_short_trace", None, &[]),
        (8, "ee008_missing_load", None, &["missing_load_cap"]),
        (9, "ee009_buck_output", None, &["missing_output_bypass"]),
        (9, "ee009_buck_clean", None, &[]),
        (10, "ee010_floating_reset", None, &["floating_input"]),
        (10, "ee010_debug_reset", None, &["debug_header_bias"]),
        (10, "ee010_reset_bias", None, &[]),
        (
            11,
            "ee011_usbc_pd_vbus_20v_max_volt",
            None,
            &["voltage_rating_exceeded"],
        ),
        (11, "ee011_fixed_margin", None, &["low_voltage_margin"]),
        (11, "ee011_clean", None, &[]),
        (11, "ee011_variable_unrated", None, &["missing_max_voltage"]),
        (
            12,
            "ee012_drift",
            None,
            &[
                "missing_symbol",
                "missing_footprint",
                "pad_net_mismatch",
                "pad_net_mismatch",
            ],
        ),
        (12, "ee012_clean", None, &[]),
        (
            12,
            "ee012_identity_drift",
            None,
            &["reference_mismatch", "duplicate_footprint"],
        ),
        (2, "ee002_notched_pour", None, &[]),
        (2, "ee002_detailed_notch", None, &["unresolved_pour_path"]),
        (3, "ee003_tolerance", None, &[]),
        (
            4,
            "ee004_unrouted_clamp",
            None,
            &["disconnected_esd_clamp", "disconnected_esd_clamp"],
        ),
        (
            6,
            "ee006_sheet_name_sda",
            None,
            &["voltage_domain_mismatch", "pullup_resistance"],
        ),
        (
            11,
            "ee011_annotated_rating",
            None,
            &["voltage_rating_exceeded"],
        ),
    ];
    let mut results = BTreeMap::new();
    let mut waivers = BTreeMap::new();
    for &(id, folder, cfg, expected) in cases {
        let (code, bytes) = run(folder, id, cfg, "1", &[]);
        let (parallel_code, parallel) = run(folder, id, cfg, "8", &[]);
        assert_eq!(parallel_code, code);
        assert_eq!(parallel, bytes, "{folder}");
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        let ds = report["diagnostics"].as_array().unwrap();
        assert_eq!(
            ds.iter()
                .map(|d| d["subtype"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected,
            "{folder}"
        );
        assert_eq!(code, i32::from(ds.iter().any(|d| d["severity"] == "error")));
        let fingerprints: BTreeSet<_> = ds
            .iter()
            .map(|d| d["fingerprint"].as_str().unwrap())
            .collect();
        assert_eq!(ds.len(), fingerprints.len(), "{folder}");
        if !ds.is_empty() && !waivers.contains_key(&id) {
            // Keep any per-design electrical annotations when applying the waiver.
            let mut config =
                fs::read_to_string(root().join(folder).join(cfg.unwrap_or("boardproof.toml")))
                    .unwrap_or_default();
            config.push('\n');
            config.push_str(&fs::read_to_string(root().join("waivers.toml")).unwrap());
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("boardproof.toml");
            fs::write(&path, config).unwrap();
            let (code, waived) = run(folder, id, Some(path.to_str().unwrap()), "1", &[]);
            assert_eq!(code, 0);
            let w: Value = serde_json::from_slice(&waived).unwrap();
            assert_eq!(w["diagnostics"], json!([]));
            let rows = w["waived_diagnostics"].as_array().unwrap();
            assert_eq!(
                rows.iter()
                    .map(|r| r["fingerprint"].as_str().unwrap())
                    .collect::<BTreeSet<_>>(),
                fingerprints
            );
            waivers.insert(id, rows[0]["waiver"].clone());
        }
        results.insert(
            format!("{id:02}/{folder}/{}", cfg.unwrap_or("default")),
            ds.iter()
                .map(|d| {
                    json!([
                        d["subtype"],
                        d["severity"],
                        d["confidence"],
                        d["refs"],
                        d["nets"],
                        d["metrics"],
                        d["overlay_geometry"]
                    ])
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(waivers.len(), 12);
    insta::assert_json_snapshot!(results);
    insta::assert_json_snapshot!("semantic_waivers", waivers);
}
#[test]
fn variant_changes_assembly_but_preserves_parity() {
    let folder = "ee001_variant_population";
    for (rule, flags, expected) in [
        (1, &[][..], 0),
        (1, &["--variant", "Prototype"][..], 1),
        (12, &["--variant", "Prototype"][..], 0),
    ] {
        let (_, bytes) = run(folder, rule, None, "1", flags);
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["diagnostics"].as_array().unwrap().len(), expected);
    }
}
#[test]
fn partial_domains() {
    for (id, folder, mode) in [
        (2, "ee002_two_via_failure", "--sch-only"),
        (8, "ee008_long_trace", "--sch-only"),
        (12, "ee012_drift", "--sch-only"),
        (12, "ee012_drift", "--pcb-only"),
        (1, "ee002_two_via_failure", "--pcb-only"),
    ] {
        let (_, bytes) = run(folder, id, None, "1", &[mode]);
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["diagnostics"], json!([]));
    }
}
/// Run with KICAD_CLI pointing at an installed KiCad 9/10 CLI. The ordinary
/// fixture suite exercises the same cases on runners without a KiCad installation.
#[test]
#[ignore = "requires installed KiCad CLI with schematic parity support"]
fn native_schematic_parity() {
    let cli = std::env::var_os("KICAD_CLI").unwrap_or_else(|| "kicad-cli".into());
    for folder in ["ee012_clean", "ee012_drift"] {
        let tmp = tempfile::tempdir().unwrap();
        for file in ["main.kicad_sch", "main.kicad_pcb"] {
            fs::copy(root().join(folder).join(file), tmp.path().join(file)).unwrap();
        }
        fs::write(tmp.path().join("main.kicad_pro"), "{}").unwrap();
        let output = Command::new(&cli)
            .current_dir(tmp.path())
            .args([
                "pcb",
                "drc",
                "--schematic-parity",
                "--format",
                "json",
                "--output",
                "report.json",
                "main.kicad_pcb",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let native: Value =
            serde_json::from_slice(&fs::read(tmp.path().join("report.json")).unwrap()).unwrap();
        let (_, bytes) = run(folder, 12, None, "1", &[]);
        let actual: Value = serde_json::from_slice(&bytes).unwrap();
        let rows = actual["diagnostics"].as_array().unwrap();
        let native = native["schematic_parity"].as_array().unwrap();
        assert_eq!(native.is_empty(), folder == "ee012_clean");
        let mut matched = BTreeSet::new();
        for issue in native {
            let desc = issue.to_string();
            let subtype = match issue["type"].as_str().unwrap() {
                "missing_footprint" => "missing_footprint",
                "extra_footprint" => "missing_symbol",
                "net_conflict" => "pad_net_mismatch",
                other => panic!("{other}"),
            };
            let hit = rows.iter().find(|d| {
                d["subtype"] == subtype
                    && desc.contains(d["refs"][0].as_str().unwrap())
                    && d["metrics"]["pin"]
                        .as_str()
                        .is_none_or(|n| desc.contains(&format!("Pad {n} ")))
            });
            matched.insert((subtype, hit.unwrap()["refs"][0].as_str().unwrap()));
        }
        // BoardProof reports every member of a mismatched pad set. KiCad names
        // the individual pad whose assigned net changed.
        let actual: BTreeSet<_> = rows
            .iter()
            .map(|d| {
                (
                    d["subtype"].as_str().unwrap(),
                    d["refs"][0].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(matched, actual);
    }
}
