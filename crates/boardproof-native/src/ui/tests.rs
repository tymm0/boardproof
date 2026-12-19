use super::model::{Level, waiver};
use super::*;
use boardproof_config::parse_and_validate_toml;
use boardproof_report::{FailThreshold, ProjectSummary, ReportV1, build_report_v1};
use boardproof_rules::{AppliedWaiver, Confidence, Diagnostic, Location, Severity, WaiverSource};
use std::sync::mpsc;

fn report() -> Box<ReportV1> {
    let project: ProjectSummary = serde_json::from_value(serde_json::json!({
        "entry":"Board test/Plant1337.kicad_pcb", "variant":"default", "kicad_version_detected":"9",
        "copper_layers":4, "fab_profiles":["jlcpcb-4l-1oz"], "silkscreen":"standard",
        "stackup_inferred":false, "unfilled_zones":[], "stale_zones":[], "zone_fills_cached_unverified":false
    })).unwrap();
    let edge = Diagnostic {
        fingerprint: "6e24751b1ea95c29".into(),
        rule_id: "DFM-005".into(),
        subtype: "edge".into(),
        engine: "dfm".into(),
        severity: Severity::Error,
        confidence: Confidence::Exact,
        title: "Edge clearance".into(),
        message: "Too close to edge".into(),
        remediation: "Move copper".into(),
        location: Location::from_nm(
            "Plant1337.kicad_pcb",
            Some(1),
            "B.Cu",
            Some(650000),
            Some(900000),
        ),
        related_locations: vec![],
        overlay_geometry: vec![],
        kicad_uuids: vec!["via".into()],
        metrics: Default::default(),
        refs: vec![],
        nets: vec!["SDA1".into()],
        waiver: None,
    };
    let schematic = Diagnostic {
        rule_id: "EE-004".into(),
        engine: "ee".into(),
        severity: Severity::Warning,
        title: "USB protection".into(),
        location: Location::from_nm("cl33mos.kicad_sch", Some(5969), "/USB", None, None),
        kicad_uuids: vec![],
        refs: vec!["J1".into()],
        nets: vec![r#"D+"5\V"#.into()],
        fingerprint: "16a2617ebd6cccc1".into(),
        ..edge.clone()
    };
    let waived = Diagnostic {
        fingerprint: "1122334455667788".into(),
        waiver: Some(AppliedWaiver {
            source: WaiverSource::ConfigFile,
            reason: "Valid reason".into(),
            author: None,
            expires: None,
        }),
        ..edge.clone()
    };
    Box::new(build_report_v1(
        project,
        vec![edge, schematic, waived],
        FailThreshold::Error,
    ))
}

#[test]
fn filters_keep_stable_ipc_indexes_and_schematic_selection_stays_local() {
    let mut session = Session::default();
    session.accept(Event::Results(report(), vec![]));
    let first = session.findings.rows[0];
    assert_eq!(session.findings.at(first).rule_id, "EE-004");
    assert!(session.command_for_row(first).is_none());
    let last = session.findings.navigate(true).unwrap();
    assert!(session.findings.at(last).waiver.is_some());
    session.findings.filters.level = Some(Level::Waived);
    session.findings.filters.query = "sDa1".into();
    session.findings.rebuild();
    assert_eq!(session.findings.rows, [2]);
    assert!(matches!(
        session.command_for_row(2),
        Some(Command::Highlight(2))
    ));
    session.findings.filters.level = Some(Level::Active(Severity::Error));
    session.findings.rebuild();
    assert_eq!(session.findings.rows, [0]);
    assert!(matches!(
        session.command_for_row(0),
        Some(Command::Highlight(0))
    ));
    session.findings.filters.engine = Some("rp".to_owned());
    session.findings.rebuild();
    assert!(session.findings.navigate(false).is_none());
}

#[test]
fn waiver_uses_real_config_parser_and_preserves_escaped_nets() {
    let report = report();
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.engine == "ee")
        .unwrap();
    let snippet = waiver(d, "Demo").unwrap();
    let parsed = parse_and_validate_toml("boardproof.toml", &snippet).unwrap();
    let rule = &parsed.waivers[0];
    assert_eq!(rule.nets, d.nets);
    assert_eq!(rule.refs, d.refs);
    assert_eq!(rule.layer, None);
    assert_eq!(rule.variants, Some(vec!["Demo".to_owned()]));
    let d = &report.waived_diagnostics[0];
    let text = waiver(d, "default").unwrap();
    let parsed = parse_and_validate_toml("boardproof.toml", &text).unwrap();
    let rule = &parsed.waivers[0];
    assert_eq!(rule.layer.as_deref(), Some("B.Cu"));
    assert_eq!(rule.fingerprint.as_deref(), Some(d.fingerprint.as_str()));
    assert!(rule.variants.is_none());
}

#[test]
fn switching_manufacturers_removes_incompatible_overrides() {
    let mut options = Options::default();
    select_manufacturer(&mut options, Some(Fab::Jlcpcb), None);
    assert_eq!(options.silkscreen, Some(Silkscreen::Standard));
    assert!(supports_precision(&options));
    options.silkscreen = Some(Silkscreen::HighPrecision);
    select_manufacturer(&mut options, None, Some("pcbway-2l-1oz".into()));
    assert!(!supports_precision(&options));
    assert_eq!(options.silkscreen, Some(Silkscreen::Standard));
    assert_eq!(options.fab, None);
    select_manufacturer(&mut options, None, None);
    assert_eq!(options, Options::default());
}

fn window() -> (Window, Receiver<Command>) {
    let (tx, commands) = mpsc::channel();
    let defaults = NativeAppConfig::default();
    let mut app = Window {
        tx,
        rx: mpsc::channel().1,
        options: Options::default(),
        clipboard: None,
        state: Session::default(),
        brand_name: defaults.brand_name,
        fab_profile_ids: defaults.fab_profile_ids,
    };
    app.state.accept(Event::Results(report(), vec![]));
    (app, commands)
}

fn key_input(key: Key) -> egui::RawInput {
    egui::RawInput {
        events: vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        ..Default::default()
    }
}

#[test]
fn prompt_is_explicit_cancel_preserves_results_and_stale_invalidates_them() {
    let (mut app, commands) = window();
    let ctx = egui::Context::default();
    app.state
        .accept(Event::Prompt("path with spaces/board.kicad_pcb".into()));
    let _ = ctx.run(Default::default(), |ctx| app.paint(ctx));
    let _ = ctx.run(key_input(Key::Enter), |ctx| app.paint(ctx));
    assert!(commands.try_recv().is_err());
    let _ = ctx.run(key_input(Key::Escape), |ctx| app.paint(ctx));
    assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
    app.state.accept(Event::Status("Cancelled".into()));
    assert!(app.state.findings.report.is_some());
    app.state.accept(Event::Stale("Board changed".into()));
    assert!(app.state.findings.report.is_none());
    assert!(app.state.findings.rows.is_empty());
}

#[test]
fn intermediate_reset_invalidates_results_without_allowing_overlapping_work() {
    let (mut app, commands) = window();
    app.send(Command::Check(Options::default()));
    assert!(matches!(commands.try_recv(), Ok(Command::Check(_))));
    app.state.accept(Event::Reset("Refreshing".into()));
    assert!(app.state.busy && app.state.cancellable);
    assert!(app.state.findings.report.is_none());
    app.send(Command::Check(Options::default()));
    app.send(Command::Cancel);
    app.state.accept(Event::Busy("Checking".into()));
    app.send(Command::Cancel);
    assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
    assert!(commands.try_recv().is_err());
    app.state.accept(Event::Stale("Editor closed".into()));
    assert!(app.state.reconnect && !app.state.busy);
    select_manufacturer(&mut app.options, Some(Fab::Jlcpcb), None);
    app.options.silkscreen = Some(Silkscreen::HighPrecision);
    app.reconnect();
    assert!(
        matches!(commands.try_recv(), Ok(Command::Reconnect(options)) if options == app.options)
    );
}

#[test]
fn an_unconfirmed_save_only_allows_cancel_or_explicit_disk_verification() {
    let (mut app, commands) = window();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.state
        .accept(Event::SaveUnconfirmed("project/board.kicad_pcb".into()));
    assert!(app.state.findings.report.is_none());
    let _ = ctx.run(Default::default(), |ctx| app.paint(ctx));
    let output = ctx.run(key_input(Key::Enter), |ctx| app.paint(ctx));
    assert!(commands.try_recv().is_err());
    let tree = output.platform_output.accesskit_update.unwrap();
    let labels = tree
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label())
        .collect::<Vec<_>>();
    assert!(labels.contains(&"Run on Saved Disk File"));
    assert!(labels.contains(&"Cancel"));
    assert!(!labels.contains(&"Save and Run"));
    let _ = ctx.run(key_input(Key::Escape), |ctx| app.paint(ctx));
    assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
}

#[test]
fn warnings_follow_the_current_report_and_failed_checks_invalidate_results() {
    let (mut app, _) = window();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let warning = "older.kicad_pcb uses the KiCad 7 file format (best effort)";
    app.state
        .accept(Event::Results(report(), vec![warning.into()]));
    app.state.accept(Event::Status("Selection changed".into()));
    let output = ctx.run(Default::default(), |ctx| app.paint(ctx));
    let tree = output.platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.label() == Some(warning) || n.value() == Some(warning))
    );
    app.state.accept(Event::Error("Cannot open browser".into()));
    assert!(app.state.findings.report.is_some());
    app.state
        .accept(Event::VerificationFailed("Invalid project settings".into()));
    assert!(app.state.error && !app.state.reconnect);
    assert!(app.state.findings.report.is_none());
    assert!(app.state.findings.warnings.is_empty());
    assert!(app.state.findings.rows.is_empty());
    assert!(app.state.findings.selected.is_none());
}

#[test]
fn clipboard_failure_exposes_the_exact_waiver_and_never_claims_success() {
    let (mut app, commands) = window();
    let snippet = waiver(app.state.findings.at(0), "default").unwrap();
    app.state.copy_waiver(0, |text| {
        assert_eq!(text, snippet);
        Err(arboard::Error::ClipboardOccupied)
    });
    assert!(app.state.error && !app.state.status.contains("Copied"));
    assert_eq!(app.state.findings.waiver_fallback.as_ref(), Some(&snippet));
    let ctx = egui::Context::default();
    let _ = ctx.run(Default::default(), |ctx| app.paint(ctx));
    let _ = ctx.run(key_input(Key::F3), |ctx| app.paint(ctx));
    assert!(commands.try_recv().is_err());
    let _ = ctx.run(key_input(Key::Escape), |ctx| app.paint(ctx));
    assert!(app.state.findings.waiver_fallback.is_none());
    app.state.copy_waiver(0, |text| {
        assert_eq!(text, snippet);
        Ok(())
    });
    assert!(!app.state.error && app.state.status.contains("Copied"));
    assert!(app.state.findings.waiver_fallback.is_none());
}

#[test]
fn keyboard_navigation_is_gated_and_row_names_reach_accesskit() {
    let (mut app, commands) = window();
    let ctx = egui::Context::default();
    theme(&ctx);
    ctx.enable_accesskit();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            vec2(830., 540.),
        )),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| app.paint(ctx));
    let tree = output.platform_output.accesskit_update.unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label()
            .is_some_and(|s| s.contains("DFM-005") && s.contains("Edge clearance"))
    }));
    let _ = ctx.run(key_input(Key::F3), |ctx| app.paint(ctx));
    assert!(matches!(commands.try_recv(), Ok(Command::Highlight(0))));
    let _ = ctx.run(key_input(Key::F3), |ctx| app.paint(ctx));
    assert!(commands.try_recv().is_err());
    drop(app);
    assert!(matches!(
        commands.try_recv(),
        Err(TryRecvError::Disconnected)
    ));
}

#[test]
fn data_driven_engine_filters_expose_external_engines_and_exclude_config_bucket() {
    use boardproof_report::{
        EngineCoverage, ReportBuildOptions, ToolInfo, build_report_v1_with_options,
    };

    let mut project: ProjectSummary = serde_json::from_value(serde_json::json!({
        "entry": "Board test/Plant1337.kicad_pcb",
        "variant": "default",
        "kicad_version_detected": "9",
        "copper_layers": 4,
        "fab_profiles": ["jlcpcb-4l-1oz"],
        "silkscreen": "standard",
        "stackup_inferred": false,
        "unfilled_zones": [],
        "stale_zones": [],
        "zone_fills_cached_unverified": false
    }))
    .unwrap();
    for id in ["dfm", "ee", "rp", "thm", "alpha"] {
        project
            .engine_coverage
            .insert(id.to_owned(), EngineCoverage::Executed);
    }

    let ext_diag = Diagnostic {
        fingerprint: "abcdef0123456789".into(),
        rule_id: "ALP-001".into(),
        subtype: "synthetic".into(),
        engine: "alpha".into(),
        severity: Severity::Warning,
        confidence: Confidence::Exact,
        title: "External engine finding".into(),
        message: "Synthetic finding".into(),
        remediation: "Review geometry".into(),
        location: Location::from_nm("board.kicad_pcb", Some(1), "F.Cu", Some(1000), Some(2000)),
        related_locations: vec![],
        overlay_geometry: vec![],
        kicad_uuids: vec!["uuid-ext-1".into()],
        metrics: Default::default(),
        refs: vec![],
        nets: vec![],
        waiver: None,
    };
    let waiver_audit = Diagnostic {
        fingerprint: "fedcba9876543210".into(),
        rule_id: "WAIVER-EXPIRED".into(),
        subtype: "expired_waiver".into(),
        engine: "config".into(),
        severity: Severity::Warning,
        confidence: Confidence::Exact,
        title: "Expired waiver".into(),
        message: "Waiver expired".into(),
        remediation: "Update waiver".into(),
        location: Location::from_nm("boardproof.toml", None, "waivers", None, None),
        related_locations: vec![],
        overlay_geometry: vec![],
        kicad_uuids: vec![],
        metrics: Default::default(),
        refs: vec![],
        nets: vec![],
        waiver: None,
    };

    let built = Box::new(build_report_v1_with_options(
        project,
        vec![ext_diag, waiver_audit],
        &ReportBuildOptions {
            tool: ToolInfo::default(),
            engine_ids: vec![
                "alpha".into(),
                "dfm".into(),
                "ee".into(),
                "rp".into(),
                "thm".into(),
            ],
            fail_on: FailThreshold::Error,
        },
    ));
    assert!(built.summary.by_engine.contains_key("config"));

    let mut session = Session::default();
    session.accept(Event::Results(built, vec![]));
    assert_eq!(
        session.findings.available_engines(),
        vec!["ee", "dfm", "thm", "rp", "alpha"]
    );

    session.findings.filters.engine = Some("alpha".to_owned());
    session.findings.rebuild();
    assert_eq!(session.findings.rows.len(), 1);
    let idx = session.findings.rows[0];
    assert_eq!(session.findings.at(idx).rule_id, "ALP-001");
    assert!(matches!(
        session.command_for_row(idx),
        Some(Command::Highlight(i)) if i == idx
    ));
}
