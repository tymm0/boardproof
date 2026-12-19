//! Deterministic `insta` snapshot tests for Terminal, JSON, SARIF 2.1.0, and Markdown renderers.

use std::collections::BTreeMap;

use boardproof_ir::ProjectMetadata;
use boardproof_report::{
    BoardStats, FailThreshold, ProjectSummary, ReportV1, TerminalOptions, build_report_v1,
    render_html_stub, render_json, render_markdown, render_sarif, render_terminal,
};
use boardproof_rules::{
    AppliedWaiver, Confidence, Diagnostic, Location, MetricValue, Severity, WaiverSource,
    find_rule_descriptor,
};

fn golden_report() -> ReportV1 {
    let meta = ProjectMetadata {
        entry: "hardware/controller.kicad_pcb".to_owned(),
        kicad_version_detected: "9".to_owned(),
        variant: "default".to_owned(),
        copper_layers: 2,
        stackup_inferred: false,
        unfilled_zones: Vec::new(),
        stale_zones: Vec::new(),
        zone_fills_cached_unverified: true,
        zone_fill_states: BTreeMap::new(),
    };
    let project = ProjectSummary::from_metadata(&meta, vec!["jlcpcb-2l-1oz".to_owned()]);

    let mut rp_metrics = BTreeMap::new();
    rp_metrics.insert("gap_length_mm".to_owned(), MetricValue::Float(1.85));
    rp_metrics.insert(
        "split_type".to_owned(),
        MetricValue::Text("trace_cut".to_owned()),
    );

    let d1 = Diagnostic {
        fingerprint: "254bdfdef8e4e5ff".to_owned(),
        rule_id: "RP-001".to_owned(),
        subtype: "trace_cut".to_owned(),
        engine: "rp".to_owned(),
        severity: Severity::Error,
        confidence: Confidence::Exact,
        title: "High-speed trace crosses split in opposite-side ground pour".to_owned(),
        message: "USB_D+ lacks connected ground on B.Cu for 1.850 mm.".to_owned(),
        remediation: "Reroute B.Cu crossing trace or bridge ground pour beneath USB_D+.".to_owned(),
        location: Location::from_nm(
            "hardware/controller.kicad_pcb",
            None,
            "F.Cu",
            Some(42_300_000),
            Some(18_750_000),
        ),
        related_locations: Vec::new(),
        overlay_geometry: Vec::new(),
        kicad_uuids: vec!["00000000-0000-4000-8000-000000000001".to_owned()],
        metrics: rp_metrics,
        refs: vec!["U1".to_owned()],
        nets: vec!["USB_D+".to_owned()],
        waiver: None,
    };

    let d2 = Diagnostic {
        fingerprint: "a1b2c3d4e5f60708".to_owned(),
        rule_id: "DFM-011".to_owned(),
        subtype: "via_in_pad".to_owned(),
        engine: "dfm".to_owned(),
        severity: Severity::Warning,
        confidence: Confidence::Exact,
        title: "Unfilled via-in-pad on standard non-VIPPO fab profile".to_owned(),
        message: "Via overlaps U1 pad 1 on F.Cu.".to_owned(),
        remediation: "Offset via outside SMD pad using a dog-bone trace.".to_owned(),
        location: Location::from_nm(
            "hardware/controller.kicad_pcb",
            Some(8814),
            "F.Cu",
            Some(12_000_000),
            Some(24_000_000),
        ),
        related_locations: Vec::new(),
        overlay_geometry: Vec::new(),
        kicad_uuids: Vec::new(),
        metrics: BTreeMap::new(),
        refs: vec!["U1".to_owned()],
        nets: vec!["GND".to_owned()],
        waiver: Some(AppliedWaiver {
            source: WaiverSource::ConfigFile,
            reason: "Thermal pad GND vias intentionally placed under QFN-32 center pad.".to_owned(),
            author: Some("tfull".to_owned()),
            expires: Some("2027-12-31".to_owned()),
        }),
    };

    build_report_v1(project, vec![d1, d2], FailThreshold::Error)
}

#[test]
fn complete_diagnostics_keep_exact_primary_and_related_coordinates() {
    let mut d = golden_report().waived_diagnostics.remove(0);
    let near = 1_i64 << 53;
    d.location = Location::from_nm("board.kicad_pcb", Some(23), "F.Cu", Some(near), None);
    let mut related = Location::from_nm(
        "board.kicad_pcb",
        Some(32),
        "B.Cu",
        Some(near + 1),
        Some(-37),
    );
    assert_eq!(related.x_mm, d.location.x_mm);
    d.related_locations.push(boardproof_rules::RelatedLocation {
        label: "pad".into(),
        location: related.clone(),
    });
    related.x_nm = None;
    d.related_locations.push(boardproof_rules::RelatedLocation {
        label: "legacy".into(),
        location: related,
    });
    d.overlay_geometry
        .push(boardproof_rules::OverlayPrimitive::PointMarker {
            x_mm: 0.12345678901234567,
            y_mm: -3.5,
            radius_mm: 0.4,
            label: None,
        });
    let bytes = serde_json::to_vec(&d).unwrap();
    let restored: Diagnostic = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored, d);
    assert_eq!(serde_json::to_vec(&restored).unwrap(), bytes);
    let legacy: Location =
        serde_json::from_str(r#"{"file":"old","line":1,"scope":"","x_mm":1.234567,"y_mm":null}"#)
            .unwrap();
    assert_eq!(legacy.x_nm, Some(1_234_567));
    assert!(
        serde_json::to_value(legacy)
            .unwrap()
            .get("exact_nm")
            .is_none()
    );
}

#[test]
fn sarif_indices_and_source_regions_resolve_for_active_and_waived_findings() {
    let mut report = golden_report();
    let mut meta = report.diagnostics[0].clone();
    meta.rule_id = "DFM-PROFILE".into();
    meta.location.file = "usb boards\\A#%µ.kicad_pcb".into();
    meta.location.line = Some(0);
    report.diagnostics.push(meta);
    let mut audit = report.diagnostics[0].clone();
    audit.rule_id = "WAIVER-UNUSED".into();
    audit.location.line = Some(1);
    report.diagnostics.push(audit);
    let mut rules = vec![
        find_rule_descriptor("RP-001").unwrap(),
        find_rule_descriptor("DFM-011").unwrap(),
    ];
    let rendered = render_sarif(&report, &rules).unwrap();
    rules.reverse();
    assert_eq!(rendered, render_sarif(&report, &rules).unwrap());
    let sarif: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    let run = &sarif["runs"][0];
    for (result, d) in run["results"]
        .as_array()
        .unwrap()
        .iter()
        .zip(report.diagnostics.iter().chain(&report.waived_diagnostics))
    {
        let index = result["ruleIndex"].as_u64().unwrap() as usize;
        assert_eq!(run["tool"]["driver"]["rules"][index]["id"], d.rule_id);
        assert_eq!(result["ruleId"], d.rule_id);
        assert_eq!(
            result["partialFingerprints"]["primaryLocationLineHash"],
            d.fingerprint
        );
        assert_eq!(result.get("suppressions").is_some(), d.waiver.is_some());
        let loc = &result["locations"][0]["physicalLocation"];
        if let Some(line) = d.location.line.filter(|l| *l > 0) {
            assert_eq!(loc["region"]["startLine"], line);
        } else {
            assert!(loc.get("region").is_none());
        }
        if d.rule_id == "DFM-PROFILE" {
            assert_eq!(
                loc["artifactLocation"]["uri"],
                "usb%20boards/A%23%25%C2%B5.kicad_pcb"
            );
        }
    }
    report.diagnostics[0].rule_id = "UNKNOWN-001".into();
    assert!(render_sarif(&report, &[]).is_err());
}

#[test]
fn gfm_preserves_rows_code_text_and_the_waiver_drawer() {
    let mut r = golden_report();
    let text = "A|B\\C \x60\x60tick\x60 <tag> </details>\r\nZ";
    r.project.entry = text.into();
    r.diagnostics[0].nets = vec![text.into()];
    r.diagnostics[0].title = text.into();
    r.diagnostics[0].location.file = text.into();
    r.waived_diagnostics[0].waiver.as_mut().unwrap().reason = text.into();
    let md = render_markdown(&r);
    let parser = pulldown_cmark::Parser::new_ext(&md, pulldown_cmark::Options::ENABLE_TABLES);
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, parser);
    assert_eq!(html.matches("<details>").count(), 1);
    assert_eq!(html.matches("</details>").count(), 1);
    assert!(!html.contains("<tag>"));
    let literal = "A|B\\C \x60\x60tick\x60 &lt;tag&gt; &lt;/details&gt; Z";
    assert!(html.contains(&format!("<code>{literal}</code>")), "{html}");
    assert!(html.contains(&format!(">{literal}</td>")));
    let widths = |html: &str| {
        html.split("<tr>")
            .skip(1)
            .map(|part| {
                let row = part.split_once("</tr>").unwrap().0;
                row.matches("<td").count() + row.matches("<th").count()
            })
            .collect::<Vec<_>>()
    };
    let mut ordinary = String::new();
    pulldown_cmark::html::push_html(
        &mut ordinary,
        pulldown_cmark::Parser::new_ext(
            &render_markdown(&golden_report()),
            pulldown_cmark::Options::ENABLE_TABLES,
        ),
    );
    assert!(widths(&ordinary).contains(&6));
    assert_eq!(widths(&ordinary), widths(&html));
}

#[test]
fn html_has_literal_finding_titles_and_an_offline_policy() {
    let mut report = golden_report();
    report.diagnostics[0].title = "Active <title>".into();
    report.diagnostics[0].message = "Measured <detail>".into();
    report.waived_diagnostics[0].title = "Waived <title>".into();
    report.waived_diagnostics[0].message.clear();
    report.waived_diagnostics[0].waiver.as_mut().unwrap().reason = "Review </td>".into();
    let html = render_html_stub(&report);
    for snippet in [
        "<strong>Active &lt;title&gt;</strong>",
        "Measured &lt;detail&gt;",
        "<strong>Waived &lt;title&gt;</strong>",
        "Review &lt;/td&gt;",
    ] {
        assert_eq!(html.matches(snippet).count(), 1);
    }
    let policy = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">"#;
    assert!(html.find(policy).unwrap() < html.find("<style>").unwrap());
}

#[test]
fn metric_tokens_round_trip_exactly() {
    use MetricValue::*;
    for value in [
        Int(1),
        Float(1.0),
        Float(-0.0),
        Float(0.125),
        Int((1i64 << 53) + 1),
        Int(i64::MIN),
        Int(i64::MAX),
        Null,
        Bool(true),
        Text("1".into()),
    ] {
        let bytes = serde_json::to_vec(&value).unwrap();
        let parsed: MetricValue = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed, value);
        assert_eq!(serde_json::to_vec(&parsed).unwrap(), bytes);
    }
}

#[test]
fn report_formats_match_golden_snapshots_and_are_byte_identical() {
    let report = golden_report();
    let executed = vec![
        find_rule_descriptor("RP-001").unwrap(),
        find_rule_descriptor("DFM-011").unwrap(),
    ];

    let json = render_json(&report).expect("render json");
    assert_eq!(json, render_json(&report).unwrap());
    insta::assert_snapshot!("report_v1_json", json);

    let sarif = render_sarif(&report, &executed).expect("render sarif");
    assert_eq!(sarif, render_sarif(&report, &executed).unwrap());
    insta::assert_snapshot!("report_sarif_210", sarif);

    let term = render_terminal(
        &report,
        &TerminalOptions {
            color: false,
            quiet: false,
            stats: Some(BoardStats {
                footprints: 84,
                tracks: 612,
                vias: 74,
                zones: 2,
            }),
            copper_oz: Some("1oz".to_owned()),
            ..Default::default()
        },
    );
    assert_eq!(
        term,
        render_terminal(
            &report,
            &TerminalOptions {
                color: false,
                quiet: false,
                stats: Some(BoardStats {
                    footprints: 84,
                    tracks: 612,
                    vias: 74,
                    zones: 2,
                }),
                copper_oz: Some("1oz".to_owned()),
                ..Default::default()
            },
        )
    );
    insta::assert_snapshot!("report_terminal_plain", term);

    let md = render_markdown(&report);
    assert_eq!(md, render_markdown(&report));
    insta::assert_snapshot!("report_markdown", md);

    let html = render_html_stub(&report);
    assert_eq!(html, render_html_stub(&report));
    assert!(!html.contains("http://"));
    assert!(!html.contains("https://"));
}
