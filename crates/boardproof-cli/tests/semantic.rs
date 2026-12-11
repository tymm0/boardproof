mod common;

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
        (
            5,
            "b7_pack_common",
            None,
            &["missing_pullup", "missing_pullup"],
        ),
        (3, "b7_pack_split", None, &[]),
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
        (2, "ee002_detailed_notch", None, &[]),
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
        let report: Value = common::checked_report(&bytes);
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
            let w: Value = common::checked_report(&waived);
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
        let report: Value = common::checked_report(&bytes);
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
        let report: Value = common::checked_report(&bytes);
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
        let actual: Value = common::checked_report(&bytes);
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

fn design_case(
    folder: &str,
    rule: u8,
    cfg: &str,
    transform: impl FnOnce(&mut String, &mut String),
) -> Value {
    let base = root().join(folder);
    let mut sch = fs::read_to_string(base.join("main.kicad_sch")).unwrap();
    let mut pcb = fs::read_to_string(base.join("main.kicad_pcb")).unwrap_or_default();
    transform(&mut sch, &mut pcb);
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("main.kicad_sch"), sch).unwrap();
    if !pcb.is_empty() {
        fs::write(tmp.path().join("main.kicad_pcb"), pcb).unwrap();
    }
    fs::write(tmp.path().join("boardproof.toml"), cfg).unwrap();
    let check = |threads| run(tmp.path().to_str().unwrap(), rule, None, threads, &[]);
    let serial = check("1");
    assert_eq!(serial, check("8"));
    common::checked_report(&serial.1)
}

#[test]
fn bypass_routes_touch_native_spokes_and_drilled_lands() {
    for source in ["pth", "via", "broken"] {
        let r = design_case("ee002_solid_pour", 2, "", |_, pcb| {
            let mcu = pcb.split("  (footprint").nth(1).unwrap();
            let mcu = format!("(footprint{mcu}").replace("(at 1 1)", "(at 17.68 2.5)");
            let mut native = include_str!(
                "../../../tests/fixtures/dfm/dfm010_0402_tombstone/native_connections.kicad_pcb"
            )
            .replace("GNDA2", "VDD")
            .replace("SIG2", "GND")
            .replace(r#""Reference" "R2""#, r#""Reference" "C1""#);
            native.truncate(native.trim_end().len() - 1);
            if source == "pth" {
                native.push_str(&mcu.replace(
                    r#"smd rect (at 17.68 2.5) (size 0.2 0.2) (layers "F.Cu")"#,
                    r#"thru_hole circle (at 17.68 2.5) (size 0.8 0.8) (drill 0.4) (layers "*.Cu")"#,
                ));
            } else {
                native.push_str(&mcu.replace(r#"(layers "F.Cu")"#, r#"(layers "B.Cu")"#));
                native.push_str(r#"(segment (start 17.68 2.5) (end 17.68 3) (width 0.25) (layer "B.Cu") (net "VDD"))"#);
                if source == "via" {
                    native.push_str(r#"(via (at 17.68 3) (size 0.8) (drill 0.4) (layers "F.Cu" "B.Cu") (net "VDD"))"#);
                }
            }
            *pcb = format!("{native})");
        });
        assert_eq!(
            r["diagnostics"].as_array().unwrap().len(),
            usize::from(source == "broken"),
            "{source}: {r}"
        );
    }
}

#[test]
fn reference_mismatch_preserves_both_identities_lines_and_waiver() {
    let folder = "b7_stale_reference";
    let sch = fs::read_to_string(root().join(folder).join("main.kicad_sch")).unwrap();
    let line = sch
        .lines()
        .position(|l| l.contains("(symbol (lib_id"))
        .unwrap()
        + 1;
    let check = |mode, cfg: &str| {
        design_case(folder, 12, cfg, |_, b| {
            let first = b.find("  (footprint").unwrap();
            let second = b[first + 1..].find("  (footprint").unwrap() + first + 1;
            let stale = b[first..second].to_owned();
            if mode != 0 {
                b.replace_range(first..second, "");
            }
            if mode == 1 {
                let end = b.rfind(')').unwrap();
                b.insert_str(end, &stale);
            }
        })
    };
    let baseline = check(0, "");
    let ds = baseline["diagnostics"].as_array().unwrap();
    assert_eq!(ds.len(), 1);
    let d = &ds[0];
    assert_eq!(d["subtype"], "reference_mismatch");
    assert_eq!(d["refs"], json!(["R1", "R99"]));
    assert_eq!(d["location"]["file"], "main.kicad_pcb");
    assert_eq!(d["location"]["line"], 3);
    let related = &d["related_locations"][0]["location"];
    assert_eq!(related["file"], "main.kicad_sch");
    assert_eq!(related["line"], line);
    let mut reordered = check(1, "")["diagnostics"][0].clone();
    assert_eq!(reordered["location"]["line"], 13);
    reordered["location"]["line"] = json!(3);
    assert_eq!(&reordered, d);
    assert_eq!(check(2, "")["diagnostics"], json!([]));
    let cfg = format!(
        "[[waivers]]\nrule='EE-012'\nfingerprint='{}'\nreason='Verified annotation mismatch'\n",
        d["fingerprint"].as_str().unwrap()
    );
    let reversed = design_case(folder, 12, &cfg, |s, b| {
        for data in [s, b] {
            *data = data
                .replace("\"R99\"", "\"TMP\"")
                .replace("\"R1\"", "\"R99\"")
                .replace("\"TMP\"", "\"R1\"");
        }
    });
    assert_eq!(reversed["waived_diagnostics"], json!([]));
    let opposite = reversed["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["subtype"] == "reference_mismatch")
        .unwrap();
    assert_eq!(opposite["refs"], d["refs"]);
    assert_ne!(opposite["fingerprint"], d["fingerprint"]);
    let waived = check(1, &cfg);
    assert_eq!(waived["diagnostics"], json!([]));
    assert_eq!(
        waived["waived_diagnostics"][0]["fingerprint"],
        d["fingerprint"]
    );
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("report.sarif");
    run(
        folder,
        12,
        None,
        "1",
        &["--sarif-out", path.to_str().unwrap()],
    );
    let sarif: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let result = &sarif["runs"][0]["results"][0];
    for (key, file, n) in [
        ("locations", "main.kicad_pcb", 3),
        ("relatedLocations", "main.kicad_sch", line),
    ] {
        let phys = &result[key][0]["physicalLocation"];
        assert_eq!(phys["artifactLocation"]["uri"], file);
        assert_eq!(phys["region"]["startLine"], n);
    }
}

#[test]
fn capacitor_decimal_derating_threshold_is_inclusive() {
    for (rated, factor, expected) in [
        ("6.3", 1.5, ""),
        ("6.299999999", 1.5, "warning"),
        ("6.300000001", 1.5, ""),
        ("4.2", 1.5, "error"),
        ("4.199999", 1.5, "error"),
        ("8.4", 2.0, ""),
        ("8.3999", 2.0, "warning"),
    ] {
        let cfg = format!(
            "[nets.VCC_AUX]\nvoltage_v=4.2\n[rules.EE-011]\nmin_derating_factor={factor:?}\n"
        );
        let r = design_case("ee011_fixed_margin", 11, &cfg, |s, _| {
            *s = s
                .replace("+5V", "VCC_AUX")
                .replace("6.3V", &format!("{rated}V"))
        });
        if expected.is_empty() {
            assert_eq!(r["diagnostics"], json!([]));
        } else {
            let d = &r["diagnostics"][0];
            assert_eq!(d["severity"], expected);
            if expected == "warning" {
                assert!(d["metrics"]["margin_ratio"].as_f64().unwrap() < factor);
            }
        }
    }
}

#[test]
fn derating_uses_resolved_fixed_rails_and_negotiated_maxima() {
    for (name, cfg, sub, max) in [
        ("VCC_AUX", "voltage_v=5.0", "low_voltage_margin", 5.0),
        ("AUX", "voltage_v=3.3", "", 0.),
        (
            "VCC_AUX",
            "voltage_v=3.3\nmax_voltage_v=8.0",
            "voltage_rating_exceeded",
            8.,
        ),
        ("USB_VBUS", "voltage_v=5.0", "missing_max_voltage", 0.),
        (
            "USB_VBUS",
            "voltage_v=5.0\nmax_voltage_v=20.0",
            "voltage_rating_exceeded",
            20.,
        ),
        ("-5V", "", "low_voltage_margin", 5.),
    ] {
        let config = format!("[nets.\"{name}\"]\n{cfg}\n");
        let ds = design_case("ee011_fixed_margin", 11, &config, |s, _| {
            *s = s.replace("+5V", name)
        })["diagnostics"]
            .clone();
        if sub.is_empty() {
            assert_eq!(ds, json!([]));
            continue;
        }
        assert_eq!(ds[0]["subtype"], sub);
        assert_eq!(ds[0]["nets"], json!([name]));
        if max > 0. {
            assert_eq!(ds[0]["metrics"]["rail_max_voltage_v"], max);
            assert_eq!(
                ds[0]["metrics"]["voltage_source"],
                if cfg.is_empty() {
                    "inferred_from_name"
                } else {
                    "explicit_config"
                }
            );
        }
    }
}

#[test]
fn fitted_dc_reset_bias_traverses_resistor_pack_and_terminates_on_cycles() {
    for mode in 0..6 {
        let ds = design_case("b7_bias_chain", 10, "", |s, _| match mode {
            1 | 2 => {
                let pos = s.match_indices("(dnp no)").nth(mode).unwrap().0;
                s.replace_range(pos..pos + 8, "(dnp yes)");
            }
            3 => *s = s.replace("+3V3_ANA", "INPUT"),
            4 => *s = s.replace("10k", "OPEN"),
            5 => *s = s.replace("+3V3_ANA", "GNDA"),
            _ => {}
        })["diagnostics"]
            .clone();
        assert_eq!(
            ds.as_array().unwrap().len(),
            usize::from((1..=4).contains(&mode)),
            "mode {mode}"
        );
    }
}

#[test]
fn active_low_reset_names_and_external_gpio_drivers() {
    for (name, driver, ty, warn) in [
        ("/RESET", "PA7/SPI_MOSI", "bidirectional", false),
        ("!EN", "P0.17", "bidirectional", false),
        ("RESET_N", "GPIO23", "bidirectional", false),
        ("RESET_B", "DATA", "input", true),
        ("~{RESET}", "PA7", "passive", true),
        ("/RESET", "DATA", "bidirectional", true),
        ("!EN", "PGOOD", "output", false),
        ("RESET_NC", "DATA", "input", false),
    ] {
        let ds = design_case("b7_gpio_reset", 10, "", |s, _| {
            *s = s
                .replace("name \"/RESET\"", &format!("name \"{name}\""))
                .replace("PA7/SPI_MOSI", driver)
                .replace("pin bidirectional", &format!("pin {ty}"))
        })["diagnostics"]
            .clone();
        assert_eq!(
            ds.as_array().unwrap().len(),
            usize::from(warn),
            "{name} {driver}"
        );
        if warn {
            assert_eq!(ds[0]["refs"], json!(["U1"]));
        }
    }
}

#[test]
fn boost_checks_rectified_output_and_buck_checks_inductor_output() {
    let run = |mode| {
        design_case("b7_boost", 9, "", |s, _| {
            if mode == 1 || mode == 2 {
                let index = if mode == 1 { 4 } else { 2 };
                let pos = s.match_indices("(dnp no)").nth(index).unwrap().0;
                s.replace_range(pos..pos + 8, "(dnp yes)");
            }
            if mode == 3 {
                *s = s
                    .replace("name \"K\"", "name \"TMP\"")
                    .replace("name \"A\"", "name \"K\"")
                    .replace("name \"TMP\"", "name \"A\"");
            }
        })["diagnostics"]
            .clone()
    };
    assert_eq!(run(0), json!([]));
    for (mode, rail) in [(1, "12V_MOTOR"), (2, "LX"), (3, "LX")] {
        let ds = run(mode);
        assert_eq!(ds.as_array().unwrap().len(), 1);
        assert_eq!(ds[0]["subtype"], "missing_output_bypass");
        assert_eq!(ds[0]["nets"], json!([rail]));
    }
    let buck = design_case("ee009_buck_output", 9, "", |_, _| {});
    assert_eq!(buck["diagnostics"][0]["nets"], json!(["+3V3"]));
}

#[test]
fn ldo_vi_vo_inputs_and_outputs_checked_per_rail() {
    let run = |mode| {
        design_case("b7_ldos", 9, "", |s, _| {
            if mode == 1 {
                *s = s.replace("100nF", "99nF");
            }
            if mode == 2 {
                for idx in (0..4).rev() {
                    let pos = s.match_indices("(dnp no)").nth(idx * 3 + 2).unwrap().0;
                    s.replace_range(pos..pos + 8, "(dnp yes)");
                }
            }
            if mode == 3 {
                *s = s.replace("name \"ADJ\"", "name \"OUT\"");
            }
        })["diagnostics"]
            .clone()
    };
    assert_eq!(run(0), json!([]));
    for (mode, sub, base) in [
        (1, "missing_input_bypass", "VIN_"),
        (2, "missing_output_bypass", "VOUT_"),
    ] {
        let ds = run(mode);
        assert_eq!(ds.as_array().unwrap().len(), 4);
        for i in 0..4 {
            assert!(
                ds.as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["subtype"] == sub && d["nets"] == json!([format!("{base}{i}")]))
            );
        }
    }
    assert_eq!(run(3)[0]["nets"], json!(["ADJUST"]));
}

#[test]
fn crystal_route_sums_copper_across_fitted_series_damping() {
    for (pin1, pin2) in [("XC1", "XC2"), ("XL1", "XL2")] {
        for (end, open, count) in [
            ("16", false, 0),
            ("16.000001", false, 1),
            ("16.000001", true, 0),
        ] {
            let r = design_case("b7_crystal_series", 8, "", |s, b| {
                *s = s.replace("XC1", pin1).replace("XC2", pin2);
                if open {
                    let pos = s.match_indices("(dnp no)").nth(2).unwrap().0;
                    s.replace_range(pos..pos + 8, "(dnp yes)");
                }
                *b = b
                    .replace("(at 16 0)", &format!("(at {end} 0)"))
                    .replace("(end 16 2)", &format!("(end {end} 2)"));
            });
            let ds = r["diagnostics"].as_array().unwrap();
            assert_eq!(ds.len(), count, "{r}");
            if count > 0 {
                assert_eq!(ds[0]["subtype"], "long_crystal_trace");
                assert_eq!(ds[0]["metrics"]["trace_distance_mm"], 15.000001);
                assert_eq!(ds[0]["overlay_geometry"].as_array().unwrap().len(), 2);
            }
        }
    }
}

#[test]
fn passive_crystal_legs_and_powered_oscillators() {
    for folder in ["b7_crystal", "b7_crystal_gnd24"] {
        for (value, count) in [("4pF", 0), ("3.99pF", 1)] {
            let r = design_case(folder, 8, "", |s, _| *s = s.replace("4pF", value));
            let ds = r["diagnostics"].as_array().unwrap();
            assert_eq!(ds.len(), count, "{r}");
            if count == 1 {
                assert_eq!(ds[0]["nets"], json!(["X_IN"]));
            }
        }
    }
    for pin in ["VS", "V_DD", "PWR"] {
        let r = design_case("ee008_active_oscillator", 8, "", |s, _| {
            *s = s
                .replacen("pin passive", "pin power_in", 1)
                .replace("name \"VDD\"", &format!("name \"{pin}\""))
        });
        assert_eq!(r["diagnostics"], json!([]));
    }
}

#[test]
fn discrete_bridge_requires_each_directed_clamp_on_its_switch_rail() {
    let run = |index: usize, mode: u8| {
        design_case("b7_discrete_bridge", 7, "", |s, _| {
            if mode == 0 {
                return;
            }
            let pos = s.match_indices("(dnp no)").nth(index + 5).unwrap().0;
            if mode == 1 {
                s.replace_range(pos..pos + 8, "(dnp yes)");
                return;
            }
            let end = s[..pos].rfind("  (symbol (lib_id").unwrap();
            let start = s[..end].rfind("(instances").unwrap();
            let mut labels = s[start..end].to_string();
            let terminal = if index < 2 { "OUT_A" } else { "OUT_B" };
            let (rail, other_rail) = if index % 2 == 0 {
                ("12V_MOTOR", "+5V")
            } else {
                ("GNDA", "VSSA")
            };
            labels = if mode == 2 {
                labels
                    .replace(terminal, "TEMP")
                    .replace(rail, terminal)
                    .replace("TEMP", rail)
            } else {
                labels.replace(rail, other_rail)
            };
            s.replace_range(start..end, &labels);
        })["diagnostics"]
            .clone()
    };
    assert_eq!(run(0, 0), json!([]));
    for i in 0..4 {
        for mode in 1..=3 {
            assert_eq!(
                run(i, mode)[0]["subtype"],
                "missing_flyback_path",
                "diode {i} mode {mode}"
            );
        }
    }
}

#[test]
fn relay_coil_maps_and_numbered_transistor_channels() {
    for relay in ["g5le_1", "relay_spdt", "relay_dpdt"] {
        let folder = format!("b7_relay_{relay}");
        let run = |mode| {
            design_case(&folder, 7, "", |s, _| {
                if mode != 0 {
                    let pos = s.rfind("(dnp no)").unwrap();
                    s.replace_range(pos..pos + 8, "(dnp yes)");
                }
                if mode == 2 {
                    *s = s.replacen(r#"global_label "GND""#, r#"global_label "FLOAT""#, 1);
                }
                if mode == 3 {
                    *s = s.replace(r#"name "D1""#, r#"name "G3""#);
                }
            })["diagnostics"]
                .clone()
        };
        assert_eq!(run(0), json!([]));
        assert_eq!(run(1)[0]["subtype"], "missing_flyback_path");
        assert_eq!(run(2), json!([]));
        assert_eq!(run(3), json!([]));
    }
}

#[test]
fn independent_pullup_domains_and_parallel_resistance() {
    let conflict = |s: &mut String, _: &mut String| {
        *s = s
            .replace(
                r#""+3V3" (shape input) (at 58"#,
                r#""FLOAT" (shape input) (at 58"#,
            )
            .replace(
                r#""+5V" (shape input) (at 46"#,
                r#""+3V3_ANA" (shape input) (at 46"#,
            )
            .replace("SCL0", "TEMP")
            .replace("SDA0", "SCL0")
            .replace("TEMP", "SDA0");
    };
    for (rule, net, sub) in [
        (5, "SCL0", "missing_pullup"),
        (6, "SDA0", "voltage_domain_mismatch"),
    ] {
        let r = design_case("ee006_parallel_domain", rule, "", conflict);
        assert_eq!(r["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(r["diagnostics"][0]["nets"], json!([net]));
        assert_eq!(r["diagnostics"][0]["subtype"], sub);
    }
    for (v, cfg, expected) in [
        ("2k", "", None),
        ("20k", "", None),
        ("4k7", "[rules.EE-006]\nmin_ohms=2500", Some(2350.0)),
    ] {
        let r = design_case("ee006_parallel_domain", 6, cfg, |s, _| {
            *s = s.replace("1k5", v).replace("+3V3", "+5V")
        });
        let ds = r["diagnostics"].as_array().unwrap();
        assert_eq!(ds.len(), usize::from(expected.is_some()));
        if let Some(ohms) = expected {
            assert_eq!(ds[0]["metrics"]["effective_pullup_ohms"], ohms);
        }
    }
}

#[test]
fn i2c_ports_combine_active_functions_and_honor_net_roles() {
    let check =
        |cfg: &str| design_case("b7_i2c_alternates", 5, cfg, |_, _| {})["diagnostics"].clone();
    assert_eq!(check("").as_array().unwrap().len(), 2);
    let one = check("[nets.CLK_A]\nrole='signal'");
    assert_eq!(one.as_array().unwrap().len(), 1);
    assert_eq!(one[0]["nets"], json!(["DATA_A"]));
    let r = design_case(
        "b7_i2c_alternates",
        5,
        "[nets.CLK_A]\nrole='i2c'\n[nets.DATA_A]\noffboard_pullups=true",
        |s, _| {
            *s = s
                .replace("PB6/I2C1_SCL/TIM4_CH1", "PB6")
                .replace(r#"name "SCL""#, r#"name "P0""#)
        },
    );
    assert_eq!(r["diagnostics"][0]["nets"], json!(["CLK_A"]));
}

#[test]
fn esd_distance_across_termination_counts_both_copper_legs() {
    let run = |end: &str| {
        design_case("b7_usb_flow",4,"",|sch,pcb|{
        // Put the existing fitted R1 before the clamp on D+.
        let label=|s:&mut String,from:&str,to:&str|{
            *s=s.replacen(&format!(r#"global_label "{from}""#),&format!(r#"global_label "{to}""#),1);
        };
        // Leave J1 on USB_DP. Swap the clamp input and resistor source nets.
        let start=sch.find(r#"(lib_id "Fixture:USB_C")"#).unwrap();
        let mut rest=sch[start..].to_owned();
        label(&mut rest,"USB_DP","BEFORE_SWAP");
        let pos=rest.find(r#"(lib_id "Power_Protection:USBLC6-2SC6")"#).unwrap();
        let mut after=rest[pos..].to_owned();
        label(&mut after,"DP_TERM","USB_DP");
        rest.replace_range(pos..,&after);
        *sch=format!("{}{}",&sch[..start],rest.replace("BEFORE_SWAP","MCU_DP"));
        let pad=|n:&str,x:&str,net:&str|format!(r#"(pad "{n}" smd rect (at {x} 0) (size 0.3 0.4) (layers "F.Cu") (net "{net}"))"#);
        let fp=|r:&str,pads:String|format!(r#"(footprint "Fixture:{r}" (layer "F.Cu") (at 0 0) (property "Reference" "{r}") {pads})"#);
        let seg=|a:&str,b:&str,n:&str|format!(r#"(segment (start {a} 0) (end {b} 0) (width 0.12) (layer "F.Cu") (net "{n}"))"#);
        *pcb=format!(r#"(kicad_pcb (version 20260101) (generator "pcbnew") (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) {} {} {} {} {} {})"#,
            fp("J1",pad("1","0","USB_DP")),fp("R1",pad("1","2","USB_DP")+&pad("2","3","MCU_DP")),
            fp("U3",pad("1",end,"MCU_DP")+&pad("6","30","DP_TERM")),fp("U1",pad("1","20","MCU_DP")),seg("0","2","USB_DP"),seg("3","20","MCU_DP"));
    })["diagnostics"].clone()
    };
    assert_eq!(run("13"), json!([]));
    let d = run("13.000001");
    assert_eq!(d[0]["subtype"], "distant_esd_clamp");
    assert_eq!(d[0]["metrics"]["trace_distance_mm"], 12.000001);
    assert_eq!(d[0]["overlay_geometry"].as_array().unwrap().len(), 2);
}

#[test]
fn esd_distance_is_inclusive_and_exhaustion_is_visible() {
    for (end, count) in [("12", 0), ("12.000001", 2)] {
        let r = design_case("ee004_clamp_at_port", 4, "", |_, pcb| {
            *pcb = pcb
                .replace("(at 1 ", &format!("(at {end} "))
                .replace("(at 8 ", "(at 20 ")
                .replace("(end 8 ", "(end 20 ");
        });
        assert_eq!(r["diagnostics"].as_array().unwrap().len(), count);
        for d in r["diagnostics"].as_array().unwrap() {
            assert_eq!(d["subtype"], "distant_esd_clamp");
            assert_eq!(d["metrics"]["trace_distance_mm"], 12.000001);
        }
    }
    let r = design_case("ee004_clamp_at_port", 4, "", |_, pcb| {
        let teeth = (0..300)
            .map(|i| {
                format!(
                    "(xy {:.6} {})",
                    0.3 + i as f64 * 0.001,
                    if i % 2 == 0 { "0.24" } else { "0.25" }
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let pts =
            format!("(xy -1 -1) (xy 0.3 -1) {teeth} (xy 0.6 -1) (xy 2 -1) (xy 2 1) (xy -1 1)");
        *pcb=pcb.replace(r#"(segment (start 0 0) (end 8 0) (width 0.1) (layer "F.Cu") (net "DP"))"#,
            &format!(r#"(zone (net "DP") (layer "F.Cu") (fill yes) (polygon (pts {pts})) (filled_polygon (layer "F.Cu") (pts {pts})))"#));
    });
    assert_eq!(r["diagnostics"][0]["subtype"], "unresolved_esd_placement");
    assert_eq!(r["diagnostics"][0]["severity"], "info");
    assert!(
        r["diagnostics"][0]["metrics"]
            .get("trace_distance_mm")
            .is_none()
    );
}

#[test]
fn cc_power_detect_overrides_and_bounds_are_per_line() {
    let run = |value: &str, option: &str, chip: &str| {
        design_case("b7_pack_discrete", 3, option, |s, _| {
            *s = s
                .replace("5.1k", value)
                .replacen(r#"global_label "SDA""#, r#"global_label "CC1""#, 1)
                .replace(r#"Value" "MCU""#, &format!(r#"Value" "{chip}""#));
        })["diagnostics"]
            .clone()
    };
    let no = "[components.J1]\nusb_c_power_detect=false";
    let yes = "[components.J1]\nusb_c_power_detect=true";
    for value in ["4.08k", "4.3k", "6.12k"] {
        assert_eq!(run(value, no, "MCU"), json!([]));
    }
    for value in ["4.59k", "5.61k"] {
        assert_eq!(run(value, yes, "MCU"), json!([]));
    }
    let d = run("4.3k", "", "MCU");
    assert_eq!(d[0]["metrics"]["cc1_tolerance_pct"], 10);
    assert_eq!(d[0]["metrics"]["cc2_tolerance_pct"], 20);
    assert_eq!(run("4.3k", "", "TPD4E05U06"), json!([]));
    assert_eq!(
        run("4.3k", yes, "TPD4E05U06")[0]["metrics"]["cc2_tolerance_pct"],
        10
    );
}

#[test]
fn usb_flow_through_channels_and_series_terminations_preserve_receivers() {
    let run = |change: fn(&str) -> String| {
        design_case("b7_usb_flow", 4, "", |s, _| *s = change(s))["diagnostics"].clone()
    };
    assert_eq!(run(str::to_owned), json!([]));
    let broken = run(|s| s.replace("GNDA", "SHIELD_FLOAT"));
    assert_eq!(broken.as_array().unwrap().len(), 2);
    assert!(
        broken
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["subtype"] == "missing_esd_clamp")
    );
    let open = run(|s| {
        s.replace("GNDA", "SHIELD_FLOAT").replacen(
            r#"global_label "DM_TERM""#,
            r#"global_label "OPEN""#,
            1,
        )
    });
    assert_eq!(open.as_array().unwrap().len(), 1);
    assert_eq!(open[0]["nets"], json!(["USB_DP"]));
    assert_eq!(
        run(|s| s
            .replace("GNDA", "SHIELD_FLOAT")
            .replace("USB_DM", "USB_DP"))
        .as_array()
        .unwrap()
        .len(),
        1
    );
    for family in [
        "TPD4E05U06",
        "TPD3E001",
        "SRV05-4",
        "SP0503",
        "NUP2105",
        "Logic_Buffer",
    ] {
        let report = design_case("b7_usb_flow", 4, "", |s, _| {
            *s = s
                .replace("USBLC6-2SC6", family)
                .replace("DP_TERM", "USB_DP")
                .replace("DM_TERM", "USB_DM");
        });
        assert_eq!(
            report["diagnostics"].as_array().unwrap().len(),
            if family == "Logic_Buffer" { 2 } else { 0 }
        );
    }
}

#[test]
fn fitted_resistor_elements_are_independent_in_split_and_single_unit_packs() {
    for kind in ["split", "single", "discrete", "common"] {
        let folder = format!("b7_pack_{kind}");
        for id in [3, 5, 6, 10] {
            let r = design_case(&folder, id, "", |_, _| {});
            if kind != "common" || id == 3 {
                assert_eq!(r["diagnostics"], json!([]), "{kind} {id}");
            }
        }
        let r = design_case(&folder, 3, "", |sch, _| {
            let at = sch.rfind(r#"global_label "CC2""#).unwrap();
            sch.replace_range(at..at + 18, r#"global_label "ZZZ""#);
        });
        assert_eq!(r["diagnostics"][0]["subtype"], "invalid_cc_termination");
    }
    let r = design_case("b7_pack_single", 5, "", |sch, _| {
        let pos = sch.rfind("(dnp no)").unwrap();
        sch.replace_range(pos..pos + 8, "(dnp yes)");
    });
    assert_eq!(r["diagnostics"].as_array().unwrap().len(), 2);
}

#[test]
fn placement_limits_are_inclusive_and_exposure_survives_subdivision() {
    for (x, bend, expected) in [
        ("6", "1", false),
        ("6.000001", "1", true),
        ("4", "3.5", false),
        ("4.000001", "3.5", true),
    ] {
        let case = |split: bool| {
            design_case("ee002_solid_pour", 2, "", |_, pcb| {
                let prefix = pcb
                    .split("  (zone")
                    .next()
                    .unwrap()
                    .replace("(at 4 1)", &format!("(at {x} 1)"));
                let track = |a: &str, b: &str| {
                    format!(
                        r#"(segment (start {a}) (end {b}) (width 0.12) (layer "F.Cu") (net "VDD"))"#
                    )
                };
                let (a, b) = (format!("1 {bend}"), format!("{x} {bend}"));
                let mut paths = Vec::new();
                if bend != "1" {
                    paths.push(track("1 1", &a));
                }
                if split {
                    let mid = format!("2 {bend}");
                    paths.extend([track(&a, &mid), track(&mid, &b)]);
                } else {
                    paths.push(track(&a, &b));
                }
                if bend != "1" {
                    paths.push(track(&b, &format!("{x} 1")));
                }
                *pcb = format!("{prefix}{})", paths.join(" "));
            })
        };
        let ds = case(false)["diagnostics"].clone();
        assert_eq!(ds, case(true)["diagnostics"]);
        assert_eq!(ds.as_array().unwrap().len(), usize::from(expected));
        if expected {
            assert_eq!(ds[0]["subtype"], "decoupling_placement");
        }
    }
}

#[test]
fn supply_pins_exclude_ground_sense_and_no_connect_on_opaque_nets() {
    for pin in ["AVDD", "GNDA", "VSSA", "EP", "FB", "VSENSE"] {
        let change = |sch: &mut String, pcb: &mut String| {
            *sch = sch
                .replace("(name \"VDD\"", &format!(r#"(name "{pin}""#))
                .replace(r#"global_label "VDD""#, r#"global_label "+3V3_ANA""#);
            *pcb = pcb.replace(r#"(net "VDD")"#, r#"(net "+3V3_ANA")"#);
        };
        let d = design_case("ee002_two_via_failure", 2, "", change);
        assert_eq!(
            d["diagnostics"].as_array().unwrap().len(),
            usize::from(pin == "AVDD")
        );
        let d = design_case("ee002_two_via_failure", 1, "", |s, p| {
            change(s, p);
            *s = s.replace(
                r#"global_label "+3V3_ANA" (shape input) (at 32 20"#,
                r#"global_label "AUX" (shape input) (at 32 20"#,
            );
        });
        assert_eq!(
            d["diagnostics"].as_array().unwrap().len(),
            usize::from(pin == "AVDD")
        );
    }
    let d = design_case("ee002_two_via_failure", 1, "", |s, _| {
        *s = s.replace(
            r#"global_label "VDD" (shape input) (at 20 20 0) (effects (font (size 1 1)))"#,
            r#"no_connect (at 20 20)"#,
        );
    });
    assert_eq!(d["diagnostics"], json!([]));
}

#[test]
fn a_notch_proves_excess_and_an_exhausted_search_preserves_uncertainty() {
    let shaped = |pts: &str| {
        design_case("ee002_solid_pour", 2, "", |_, pcb| {
            *pcb = pcb.replace("(xy 0 0) (xy 5 0) (xy 5 2) (xy 0 2)", pts);
        })
    };
    let pts = "(xy 0 -5) (xy 2 -5) (xy 2 5) (xy 3 5) (xy 3 -5) (xy 5 -5) (xy 5 6) (xy 0 6)";
    let r = shaped(pts);
    let d = &r["diagnostics"][0];
    assert_eq!(d["subtype"], "decoupling_placement");
    assert_eq!(d["metrics"]["trace_distance_mm"], 9.246212);
    let teeth = (0..300)
        .map(|i| {
            format!(
                "(xy {:.3} {})",
                2.0 + i as f64 * 0.003,
                if i % 2 == 0 { "1.5" } else { "1.501" }
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let r = shaped(&pts.replace("(xy 2 5) (xy 3 5)", &teeth));
    assert_eq!(r["diagnostics"][0]["subtype"], "unresolved_pour_path");
    assert!(
        r["diagnostics"][0]["metrics"]
            .get("trace_distance_mm")
            .is_none()
    );
    let circle = design_case("ee002_solid_pour", 2, "", |_, pcb| {
        *pcb = format!(
            "{} {} )",
            pcb.trim_end().strip_suffix(')').unwrap(),
            r#"(footprint "MountingHole:NPTH" (layer "F.Cu") (at 2.5 1) (property "Reference" "H1") (pad "" np_thru_hole circle (at 0 0) (size 0.8 0.8) (drill 0.8) (layers "*.Cu")))"#
        );
    });
    assert_eq!(circle["diagnostics"], json!([]));
}

#[test]
fn pour_routes_require_a_continuous_seam_and_at_least_one_spoke() {
    for (seam, tip, net, valid) in [
        ("2.5", "3.95", "VDD", true),
        ("2.500001", "3.95", "VDD", false),
        ("2.5", "3.899999", "VDD", false),
        ("2.5", "3.95", "OTHER", false),
    ] {
        let r = design_case("ee002_solid_pour", 2, "", |_, pcb| {
            let zone = |net: &str, pts: &str| {
                format!(
                    r#"(zone (net "{net}") (layer "F.Cu") (fill yes) (polygon (pts {pts})) (filled_polygon (layer "F.Cu") (pts {pts})))"#
                )
            };
            let a = zone("VDD", "(xy 0 0) (xy 2.5 0) (xy 2.5 2) (xy 0 2)");
            let b = zone(
                net,
                &format!(
                    "(xy {seam} 0) (xy 3.5 0) (xy 3.5 0.95) (xy {tip} 0.95) (xy {tip} 1.05) (xy 3.5 1.05) (xy 3.5 2) (xy {seam} 2)"
                ),
            );
            *pcb = format!("{} {a} {b})", pcb.split("  (zone").next().unwrap());
        });
        assert_eq!(
            r["diagnostics"].as_array().unwrap().is_empty(),
            valid,
            "{seam} {tip} {net}"
        );
    }
}

#[test]
fn cc_termination_uses_nominal_value_with_attached_tolerance() {
    for (value, expected) in [("5.1K(1%)", 0), ("1K(1%)", 1)] {
        let report = design_case("ee003_usbc_independent_cc", 3, "", |sch, _| {
            *sch = sch.replace("5.1k", value);
        });
        assert_eq!(report["diagnostics"].as_array().unwrap().len(), expected);
    }
}
