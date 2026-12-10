//! Comprehensive unit & integration tests for `boardproof-config`.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use boardproof_config::{
    CliOverrides, ConfigError, DiscoveredConfig, EffectiveConfig, IsoDate, WaiverMatchInput,
    WaiverMatcher, WaiverRule, discover_and_load, discover_config_path, export_json_schema_string,
    load_config_from_str,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "boardproof_cfg_test_{prefix}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn discovery_precedence_respects_explicit_target_dir_dotfile_and_git_boundary() {
    let root = TempDir::new("discover");
    let outer = root.path();
    let repo = outer.join("repo");
    let sub = repo.join("hardware/rev1");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir_all(repo.join(".git")).unwrap();

    // Place a dotfile OUTSIDE the repo (above .git). Must NOT be picked up!
    fs::write(outer.join(".boardproof.toml"), "schema_version = 1\n").unwrap();
    let board = sub.join("board.kicad_pcb");
    fs::write(&board, "(kicad_pcb)").unwrap();

    assert_eq!(
        discover_config_path(None, &board),
        DiscoveredConfig::Defaults
    );

    // Place `.boardproof.toml` inside repo root (at .git boundary) -> MUST be found!
    let repo_dot = repo.join(".boardproof.toml");
    fs::write(&repo_dot, "schema_version = 1\n").unwrap();
    let found_dot = discover_config_path(None, &board);
    assert!(matches!(found_dot, DiscoveredConfig::AncestorDotfile(_)));
    assert_eq!(
        fs::canonicalize(found_dot.path().unwrap()).unwrap(),
        fs::canonicalize(&repo_dot).unwrap()
    );

    // Place `boardproof.toml` directly in `<SEARCH_DIR>` -> wins over ancestor `.boardproof.toml`!
    let local_cfg = sub.join("boardproof.toml");
    fs::write(&local_cfg, "schema_version = 1\n").unwrap();
    let found_local = discover_config_path(None, &board);
    assert_eq!(found_local, DiscoveredConfig::TargetDir(local_cfg.clone()));

    // Explicit `--config` wins over everything!
    let explicit_cfg = outer.join("custom.toml");
    fs::write(&explicit_cfg, "schema_version = 1\n").unwrap();
    let found_explicit = discover_config_path(Some(&explicit_cfg), &board);
    assert_eq!(found_explicit, DiscoveredConfig::Explicit(explicit_cfg));
}

#[test]
fn project_entry_resolves_relative_to_declaring_config_directory() {
    let root = TempDir::new("entry");
    let repo = root.path();
    let sub = repo.join("sub");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir_all(repo.join(".git")).unwrap();

    fs::write(
        repo.join(".boardproof.toml"),
        "schema_version = 1\n[project]\nentry = \"hw/main.kicad_pro\"\n",
    )
    .unwrap();

    let loaded = discover_and_load(None, &sub).expect("load ancestor dotfile");
    let resolved = loaded.resolved_project_entry().expect("entry present");
    assert_eq!(
        resolved,
        fs::canonicalize(repo).unwrap().join("hw/main.kicad_pro")
    );
}

#[test]
fn parsed_toml_spans_identify_the_actual_key_or_value() {
    for (body, token) in [
        ("[nets.\"DATA[0]\"]\nbad_key = 1", "bad_key"),
        ("nets.\"DATA.bit\".bad_key = 1", "bad_key"),
        ("nets = { \"DATA[0]\" = { bad_key = 1 } }", "bad_key"),
        (
            "[[return_path.diff_pairs]]\npos='A+'\nneg='A-'\nmax_length_mismatch_mm=1.0\n[[return_path.diff_pairs]]\npos='B+'\nneg='B-'\nmax_length_mismatch_mm=-2.0",
            "-2.0",
        ),
    ] {
        let prefix = if body.starts_with("nets") {
            "# μ bad_key -2.0\n"
        } else {
            "# μ bad_key -2.0\n[project]\nentry=\"\"\"\nbad_key -2.0\"\"\"\n"
        };
        let source = format!("{prefix}{body}\n").replace('\n', "\r\n");
        let ConfigError::Validation(err) =
            load_config_from_str("boardproof.toml", &source).unwrap_err()
        else {
            panic!("expected validation error")
        };
        let start = source.rfind(token).unwrap();
        assert_eq!(
            (err.span.offset(), err.span.len()),
            (start, token.len()),
            "{source}"
        );
        let (line, col) = boardproof_config::validate::byte_offset_to_line_col(&source, start);
        assert!(
            err.message.contains(&format!("line {line}, column {col}")),
            "{}",
            err.message
        );
    }
}

#[test]
fn custom_profile_names_are_unambiguous_even_when_unselected() {
    let base = include_str!("../../../tests/fixtures/dfm/profile_applicability/custom.toml");
    for selected in ["", "[dfm]\nfab_profile='jlcpcb-2l-1oz'\n"] {
        let source = format!("{selected}{}", base.replace("local-4l", "jlcpcb-2l-1oz"));
        let ConfigError::Validation(err) =
            load_config_from_str("boardproof.toml", &source).unwrap_err()
        else {
            panic!("expected validation error")
        };
        assert_eq!(
            &source[err.span.offset()..err.span.offset() + err.span.len()],
            "jlcpcb-2l-1oz"
        );
        assert_eq!(err.span.offset(), source.rfind("jlcpcb-2l-1oz").unwrap());
    }
    let source = format!("[dfm]\nfab_profile='local-4l'\n{base}");
    let cfg = EffectiveConfig::resolve(
        &load_config_from_str("local", &source).unwrap(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(cfg.resolved_fab_profiles[0].min_trace_width_nm, 100_000);
}

#[test]
fn explicit_fab_selection_requires_nonempty_members() {
    for value in ["[]", "''", "'  '", "['jlcpcb-2l-1oz','']"] {
        let source = format!("[dfm]\nfab_profile={value}");
        assert!(load_config_from_str("config", &source).is_err(), "{source}");
    }
    let raw = load_config_from_str("config", "").unwrap();
    assert!(
        EffectiveConfig::resolve(&raw, &Default::default())
            .unwrap()
            .fab_profiles
            .is_empty()
    );
    for ids in [
        vec![],
        vec!["".into()],
        vec!["jlcpcb-2l-1oz".into(), " ".into()],
    ] {
        assert!(
            EffectiveConfig::resolve(
                &raw,
                &CliOverrides {
                    fab_profiles: Some(ids),
                    ..Default::default()
                }
            )
            .is_err()
        );
    }
    let ids = ["pcbway-2l-1oz", "jlcpcb-2l-1oz", "pcbway-2l-1oz"];
    let cfg = EffectiveConfig::resolve(
        &raw,
        &CliOverrides {
            fab_profiles: Some(ids.map(str::to_string).to_vec()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(cfg.fab_profiles, ids[..2]);
}

#[test]
fn ambient_temperature_requires_positive_copper_resistivity() {
    let zero = 20.0 - 1.0 / 0.00393_f64;
    for (temperature, valid) in [
        (zero - 0.001, false),
        (zero, false),
        (zero + 0.001, true),
        (-40.0, true),
        (20.0, true),
    ] {
        let value = format!("{temperature:?}");
        let source = format!("[project]\nambient_temp_c = {value}");
        let result = load_config_from_str("config", &source);
        if valid {
            assert!(result.is_ok());
        } else {
            let ConfigError::Validation(err) = result.unwrap_err() else {
                panic!("expected validation error")
            };
            assert_eq!(
                &source[err.span.offset()..err.span.offset() + err.span.len()],
                value
            );
        }
    }
    for value in ["inf", "-inf", "nan"] {
        assert!(
            load_config_from_str("config", &format!("[project]\nambient_temp_c={value}")).is_err()
        );
    }
}

#[test]
fn effective_limits_check_order_including_single_overrides() {
    for (section, low, high, default_low, default_high) in [
        (
            "return_path",
            "max_loop_area_mm2",
            "error_loop_area_mm2",
            15,
            50,
        ),
        ("rules.'EE-006'", "min_ohms", "max_ohms", 1000, 10000),
        ("rules.'EE-008'", "min_load_pf", "max_load_pf", 4, 47),
    ] {
        for (values, invalid) in [
            (format!("{low}=1.0\n{high}=2.0"), None),
            (format!("{low}=2.0\n{high}=2.0"), None),
            (format!("{low}=2.0\n{high}=1.0"), Some("1.0".to_owned())),
            (
                format!("{low}={}.0", default_high + 1),
                Some(format!("{}.0", default_high + 1)),
            ),
            (
                format!("{high}={}.0", default_low - 1),
                Some(format!("{}.0", default_low - 1)),
            ),
        ] {
            let src = format!("[{section}]\n{values}");
            let result = load_config_from_str("config", &src);
            if let Some(token) = invalid {
                let ConfigError::Validation(err) = result.unwrap_err() else {
                    panic!()
                };
                assert_eq!(
                    &src[err.span.offset()..err.span.offset() + err.span.len()],
                    token
                );
            } else {
                result.unwrap();
            }
        }
    }
    for (angle, valid) in [
        ("0.0", true),
        ("180.0", true),
        ("180.0001", false),
        ("-0.1", false),
    ] {
        assert_eq!(
            load_config_from_str(
                "config",
                &format!("[rules.'DFM-009']\nmin_angle_deg={angle}")
            )
            .is_ok(),
            valid
        );
    }
}

#[test]
fn fab_recommendations_follow_resolved_profile_minima() {
    let custom = include_str!("../../../tests/fixtures/dfm/profile_applicability/custom.toml");
    let resolve = |src: &str| {
        EffectiveConfig::resolve(
            &load_config_from_str("config", src).unwrap(),
            &Default::default(),
        )
    };
    for (field, minimum) in [
        ("trace_width", 0.1),
        ("copper_spacing", 0.1),
        ("pth_drill", 0.2),
        ("pth_annular_ring", 0.1),
        ("via_annular_ring", 0.1),
    ] {
        let base = format!("[dfm]\nfab_profile='local-4l'\n{custom}\n");
        assert!(resolve(&base).is_ok());
        for delta in [-0.000001, 0.0, 0.000001] {
            let src = format!("{base}recommended_{field}_mm={:.6}\n", minimum + delta);
            assert_eq!(resolve(&src).is_ok(), delta >= 0.0, "{field} {delta}");
        }
    }
    let src = "[dfm]\nfab_profile='pcbway-2l-1oz'\n[dfm.overrides]\nmin_trace_width_mm=1.0";
    assert!(resolve(src).is_err());
    assert!(resolve(&format!("{src}\nrecommended_trace_width_mm=1.0")).is_ok());
}

#[test]
fn fingerprints_match_the_emitted_hex_format() {
    for id in [
        "0123456789abcdef",
        "0123456789abcde",
        "00123456789abcdef",
        "0123456789abcdeF",
        "0123456789abcdeg",
        " 0123456789abcde",
        "0123456789abcde ",
    ] {
        let source =
            format!("[[waivers]]\nrule='DFM-004'\nreason='Fingerprint test'\nfingerprint='{id}'");
        assert_eq!(
            load_config_from_str("config", &source).is_ok(),
            id == "0123456789abcdef",
            "{id}"
        );
    }
}

#[test]
fn date_parser_requires_ascii_digits_and_calendar_dates() {
    for date in [
        "+202-+1-+1",
        "202-01-01",
        "２０２６-01-01",
        "1900-02-29",
        "2025-02-29",
        "2000-02-29",
        "2024-02-29",
    ] {
        let valid = matches!(date, "2000-02-29" | "2024-02-29");
        assert_eq!(IsoDate::parse(date).is_ok(), valid, "{date}");
        let source =
            format!("[[waivers]]\nrule='RP-*'\nreason='Date boundary test'\nexpires='{date}'");
        assert_eq!(load_config_from_str("config", &source).is_ok(), valid);
    }
}

#[test]
fn unknown_keys_across_sections_yield_suggestions_and_exact_locations() {
    let cases = [
        (
            "schema_versoin = 1\n",
            "unknown key `schema_versoin`",
            Some("Did you mean \"schema_version\"?"),
        ),
        (
            "[project]\nambient_temp_cc = 30.0\n",
            "unknown key `ambient_temp_cc`",
            Some("Did you mean \"ambient_temp_c\"?"),
        ),
        (
            "[dfm]\nfab_profil = \"jlcpcb-2l-1oz\"\n",
            "unknown key `fab_profil`",
            Some("Did you mean \"fab_profile\"?"),
        ),
        (
            "[dfm.overrides]\nmin_trace_widht_mm = 0.2\n",
            "unknown key `min_trace_widht_mm`",
            Some("Did you mean \"min_trace_width_mm\"?"),
        ),
        (
            "[return_path]\nmin_split_crossin_mm = 0.9\n",
            "unknown key `min_split_crossin_mm`",
            Some("Did you mean \"min_split_crossing_mm\"?"),
        ),
        (
            "[rules.\"EE-099\"]\nseverity = \"off\"\n",
            "unknown rule ID `EE-099`",
            Some("Did you mean \"EE-009\"?"),
        ),
        (
            "[rules.\"EE-002\"]\nmin_ohms = 1000.0\n",
            "unknown key `min_ohms`",
            None,
        ),
        (
            "[[waivers]]\nrule = \"RP-001\"\nreasn = \"Long enough reason string.\"\n",
            "unknown key `reasn`",
            Some("Did you mean \"reason\"?"),
        ),
    ];

    for (src, expected_msg, expected_help) in cases {
        let err = load_config_from_str("boardproof.toml", src).unwrap_err();
        let ConfigError::Validation(diag) = err else {
            panic!("expected validation error for:\n{src}");
        };
        assert!(
            diag.message.contains(expected_msg),
            "expected `{expected_msg}` in `{}`",
            diag.message
        );
        if let Some(help) = expected_help {
            assert_eq!(diag.help.as_deref(), Some(help), "for:\n{src}");
        }
    }
}

#[test]
fn single_string_fab_profile_and_unknown_fab_profile_suggestion() {
    let single = load_config_from_str(
        "boardproof.toml",
        "[dfm]\nfab_profile = \"eurocircuits-2l-class6\"\n",
    )
    .expect("single string fab_profile must parse");
    let eff = EffectiveConfig::resolve(&single, &CliOverrides::default()).unwrap();
    assert_eq!(eff.fab_profiles, vec!["eurocircuits-2l-class6"]);
    assert_eq!(
        eff.resolved_fab_profiles[0].drill_toolsize_offset_nm,
        100_000
    );

    let err = load_config_from_str(
        "boardproof.toml",
        "[dfm]\nfab_profile = \"jlcpcb-2l-1ozz\"\n",
    )
    .unwrap_err();
    let ConfigError::Validation(diag) = err else {
        panic!("expected validation error");
    };
    assert_eq!(
        diag.help.as_deref(),
        Some("Did you mean \"jlcpcb-2l-1oz\"?")
    );
}

#[test]
fn iso_date_leap_years_and_waiver_boundary_dates() {
    assert!(IsoDate::parse("2028-02-29").is_ok());
    assert!(IsoDate::parse("2027-02-29").is_err());
    assert!(IsoDate::parse("2000-02-29").is_ok());
    assert!(IsoDate::parse("2100-02-29").is_err());
    assert!(IsoDate::parse("2026-13-01").is_err());

    let waiver = WaiverRule {
        rule: "RP-*".to_owned(),
        refs: vec![],
        nets: vec!["USB_DP".to_owned()],
        fingerprint: None,
        layer: None,
        variants: None,
        reason: "Temporary waiver through end of 2026.".to_owned(),
        author: None,
        expires: Some("2026-12-31".to_owned()),
    };

    let nets = vec!["USB_DP".to_owned()];
    let input = WaiverMatchInput {
        rule_id: "RP-001",
        refs: &[],
        nets: &nets,
        fingerprint: "1111222233334444",
        scope: "F.Cu",
        variant: "default",
    };

    // On the expiration date itself -> still active (expires AFTER 2026-12-31).
    let mut on_day = WaiverMatcher::new(
        std::slice::from_ref(&waiver),
        Some(IsoDate::parse("2026-12-31").unwrap()),
    );
    assert!(on_day.find_match(&input).is_some());
    assert!(on_day.expired_waivers().is_empty());

    // The day after expiration -> expired!
    let mut day_after = WaiverMatcher::new(&[waiver], Some(IsoDate::parse("2027-01-01").unwrap()));
    assert!(day_after.find_match(&input).is_none());
    assert_eq!(day_after.expired_waivers().len(), 1);
}

#[test]
fn exported_json_schema_covers_all_top_level_sections() {
    let schema_str = export_json_schema_string().expect("export schema");
    let v: serde_json::Value = serde_json::from_str(&schema_str).expect("valid json");
    assert_eq!(v["$schema"], "https://json-schema.org/draft/2020-12/schema");
    let props = v["properties"].as_object().expect("top-level properties");
    for key in [
        "schema_version",
        "project",
        "dfm",
        "thermal",
        "return_path",
        "nets",
        "net_classes",
        "components",
        "rules",
        "waivers",
    ] {
        assert!(props.contains_key(key), "missing schema property `{key}`");
    }
}

#[test]
fn fab_dimensions_reject_invalid_nanometer_limits() {
    let custom = "[dfm.custom_profiles.test]\nmin_pth_drill_mm=0.3\nmin_copper_spacing_mm=0.15\nmin_pth_annular_ring_mm=0.12";
    for section in ["[dfm.overrides]", custom] {
        for value in ["nan", "inf", "-inf", "-0.2", "0.0", "0.0000001", "1e20"] {
            let source = format!("{section}\nmin_trace_width_mm={value}");
            let err = load_config_from_str("limit.toml", &source).unwrap_err();
            assert!(err.to_string().contains("min_trace_width_mm"), "{err}");
        }
        let valid = format!("{section}\nmin_trace_width_mm=0.127\ndrill_toolsize_offset_mm=0.0");
        let parsed = load_config_from_str("limit.toml", &valid).unwrap();
        let selected = if section == custom {
            "test"
        } else {
            "jlcpcb-2l-1oz"
        };
        let cfg = EffectiveConfig::resolve(
            &parsed,
            &CliOverrides {
                fab_profiles: Some(vec![selected.into()]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(cfg.resolved_fab_profiles[0].min_trace_width_nm, 127_000);
        assert_eq!(cfg.resolved_fab_profiles[0].drill_toolsize_offset_nm, 0);
    }
}

#[test]
fn nonfinite_and_unrepresentable_analysis_limits_are_rejected() {
    for (section, key, value) in [
        ("return_path", "max_loop_area_mm2", "nan"),
        ("return_path", "error_loop_area_mm2", "-2"),
        ("return_path", "pad_escape_margin_mm", "1e20"),
        ("net_classes.power", "current_a", "inf"),
        ("net_classes.power", "max_temp_rise_c", "0"),
        ("rules.EE-002", "max_trace_mm", "1e20"),
        ("rules.EE-006", "min_ohms", "nan"),
    ] {
        let err = load_config_from_str("limits.toml", &format!("[{section}]\n{key}={value}"))
            .unwrap_err();
        assert!(err.to_string().contains(key), "{err}");
    }
    let src = "[[return_path.diff_pairs]]\npos='D+'\nneg='D-'\nmax_length_mismatch_mm=nan";
    assert!(
        load_config_from_str("limits.toml", src)
            .unwrap_err()
            .to_string()
            .contains("max_length_mismatch_mm")
    );
}

#[test]
fn detour_search_bound_covers_twice_the_length_budget() {
    for (bound, valid) in [(19.999999, false), (20.0, true)] {
        let source =
            format!("[return_path]\nmax_detour_length_mm=10.0\nmax_detour_search_mm={bound}");
        assert_eq!(load_config_from_str("limits.toml", &source).is_ok(), valid);
    }
}

#[test]
fn manufacturer_matching_and_process_precedence() {
    use boardproof_config::{Fab, Silkscreen};
    let project = load_config_from_str("config", "[dfm]\nfab='jlcpcb'\nsilkscreen='high-precision'\n[dfm.overrides]\nmin_silkscreen_stroke_mm=0.12").unwrap();
    for (layers, copper, id) in [
        (2, None, Some("jlcpcb-2l-1oz")),
        (2, Some(70_000), Some("jlcpcb-2l-2oz")),
        (4, None, Some("jlcpcb-4l-1oz")),
        (4, Some(70_000), None),
        (6, None, None),
        (0, None, None),
    ] {
        let cfg = EffectiveConfig::resolve_for_board(&project, &Default::default(), layers, copper)
            .unwrap();
        assert_eq!(cfg.fab_profiles.first().map(String::as_str), id);
        if let Some(p) = cfg.resolved_fab_profiles.first() {
            assert_eq!(p.min_silkscreen_text_height_nm, 800_000);
            assert_eq!(p.min_silkscreen_stroke_nm, 120_000);
            assert_eq!(p.min_silkscreen_to_pad_nm, 150_000);
        }
    }
    let mut cli = CliOverrides {
        fab_profiles: Some(vec!["pcbway-2l-1oz".into()]),
        ..Default::default()
    };
    assert!(EffectiveConfig::resolve_for_board(&project, &cli, 2, None).is_err());
    cli.silkscreen = Some(Silkscreen::Standard);
    assert_eq!(
        EffectiveConfig::resolve_for_board(&project, &cli, 2, None)
            .unwrap()
            .fab_profiles,
        ["pcbway-2l-1oz"]
    );
    let pinned = load_config_from_str("config", "[dfm]\nfab_profile='jlcpcb-2l-1oz'").unwrap();
    let cli = CliOverrides {
        fab: Some(Fab::Jlcpcb),
        ..Default::default()
    };
    assert_eq!(
        EffectiveConfig::resolve_for_board(&pinned, &cli, 4, None)
            .unwrap()
            .fab_profiles,
        ["jlcpcb-4l-1oz"]
    );
    assert!(
        load_config_from_str("config", "[dfm]\nfab='jlcpcb'\nfab_profile='jlcpcb-2l-1oz'").is_err()
    );
}
