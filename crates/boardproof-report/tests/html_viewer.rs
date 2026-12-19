//! Phase 9 tests for the standalone offline interactive HTML/SVG board viewer.

use std::collections::BTreeMap;

use boardproof_ir::{
    BoardOutline, CopperGraphic, CopperLayer, CopperZone, DesignGraph, FillState, Pad, PadGeometry,
    PointNm, ProjectMetadata, SilkscreenItem, Stackup, TrackSegment, Via, ZonePolygon,
};
use boardproof_report::{
    BoardStats, FailThreshold, HtmlReportOptions, ProjectSummary, ReportV1, VIEWER_JS,
    build_report_v1, render_board_svg, render_html,
};
use boardproof_rules::{
    AppliedWaiver, Confidence, Diagnostic, Location, MetricValue, OverlayPrimitive, OverlayStyle,
    Severity, WaiverSource, find_rule_descriptor,
};

fn p(x_mm: i64, y_mm: i64) -> PointNm {
    PointNm::new(x_mm * 1_000_000, y_mm * 1_000_000)
}

fn rich_board_and_report() -> (DesignGraph, ReportV1) {
    let mut copper = BTreeMap::new();
    copper.insert(
        "F.Cu".to_owned(),
        CopperLayer {
            thickness_nm: 35_000,
            inferred: false,
        },
    );
    copper.insert(
        "In1.Cu".to_owned(),
        CopperLayer {
            thickness_nm: 17_500,
            inferred: false,
        },
    );
    copper.insert(
        "B.Cu".to_owned(),
        CopperLayer {
            thickness_nm: 35_000,
            inferred: false,
        },
    );

    let meta = ProjectMetadata {
        entry: "hardware/controller.kicad_pro".to_owned(),
        kicad_version_detected: "10".to_owned(),
        variant: "default".to_owned(),
        copper_layers: 2,
        stackup_inferred: false,
        unfilled_zones: vec!["zone-unfilled-1".to_owned()],
        stale_zones: vec!["zone-stale-1".to_owned()],
        zone_fills_cached_unverified: true,
        zone_fill_states: BTreeMap::new(),
    };

    let graph = DesignGraph {
        metadata: meta.clone(),
        stackup: Stackup {
            layer_depth_nm: BTreeMap::new(),
            copper,
        },
        board_outline: BoardOutline {
            loops: vec![
                vec![p(0, 0), p(50, 0), p(50, 30), p(0, 30)],
                // Interior cutout slot
                vec![p(20, 10), p(28, 10), p(28, 14), p(20, 14)],
            ],
            open_edges: vec![vec![p(48, 28), p(50, 28)]],
            ..BoardOutline::default()
        },
        tracks: vec![
            TrackSegment {
                source_line: Some(120),
                uuid: None,
                net: Some("USB_DP".to_owned()),
                layer: "F.Cu".to_owned(),
                width_nm: 250_000,
                start: p(5, 12),
                mid: None,
                end: p(35, 12),
            },
            TrackSegment {
                source_line: Some(125),
                uuid: None,
                net: Some("CLK".to_owned()),
                layer: "B.Cu".to_owned(),
                width_nm: 200_000,
                start: p(10, 5),
                mid: Some(p(14, 9)),
                end: p(18, 5),
            },
        ],
        pads: vec![Pad {
            drill_size_nm: PointNm::new(800_000, 800_000),
            mask_margin_nm: 0,
            angle_deg: 0.0,
            castellated: false,
            thermal_pad: false,
            remove_unused_layers: false,
            keep_end_layers: true,
            zone_connections: Vec::new(),
            uuid: None,
            kind: "thru_hole".to_owned(),
            zone_connect: None,
            teardrops: None,
            source_line: Some(80),
            footprint: 0,
            number: "1".to_owned(),
            pin_function: None,
            pin_type: None,
            center: p(5, 12),
            layers: vec!["F.Cu".to_owned(), "B.Cu".to_owned()],
            net: Some("USB_DP".to_owned()),
            copper: vec![vec![p(4, 11), p(6, 11), p(6, 13), p(4, 13)]],
            geometry: PadGeometry::default(),
            layer_geometry: BTreeMap::new(),
            layer_copper: BTreeMap::new(),
            mask_openings: BTreeMap::new(),
            hole: vec![vec![
                PointNm::new(4_600_000, 11_600_000),
                PointNm::new(5_400_000, 11_600_000),
                PointNm::new(5_400_000, 12_400_000),
                PointNm::new(4_600_000, 12_400_000),
            ]],
            plated: true,
        }],
        vias: vec![Via {
            uuid: None,
            teardrops: None,
            source_line: Some(90),
            center: p(35, 12),
            layers: vec!["F.Cu".to_owned(), "B.Cu".to_owned()],
            net: Some("GND".to_owned()),
            layer_diameters: BTreeMap::new(),
            remove_unused_layers: false,
            keep_end_layers: true,
            zone_connections: Vec::new(),
            diameter_nm: 600_000,
            drill_nm: 300_000,
        }],
        zones: vec![CopperZone {
            uuid: None,
            min_thickness_nm: Some(250_000),
            source_line: Some(150),
            teardrop_type: None,
            id: "gnd-bcu".to_owned(),
            layer: "B.Cu".to_owned(),
            net: Some("GND".to_owned()),
            outline: vec![vec![p(1, 1), p(49, 1), p(49, 29), p(1, 29)]],
            outline_arcs: Vec::new(),
            polygons: vec![ZonePolygon {
                boundary: vec![p(1, 1), p(19, 1), p(19, 29), p(1, 29)],
                is_island: false,
            }],
            smoothing_radius_nm: 0,
            chamfer: false,
            state: FillState::UnverifiedCachedFill,
        }],
        copper_graphics: vec![CopperGraphic {
            uuid: None,
            source_line: Some(160),
            layer: "In1.Cu".to_owned(),
            net: Some("+3V3".to_owned()),
            footprint: None,
            copper: vec![vec![p(10, 20), p(15, 20), p(15, 25), p(10, 25)]],
        }],
        silkscreen: vec![
            SilkscreenItem {
                layer: "F.SilkS".to_owned(),
                source_line: Some(70),
                footprint: None,
                ink: vec![vec![p(3, 8), p(9, 8), p(9, 10), p(3, 10)]],
                filled: false,
                estimated_text_bounds: true,
                text: Some("U1".to_owned()),
                text_height_nm: Some(1_000_000),
                stroke_width_nm: 150_000,
                anchor: Some(p(6, 9)),
            },
            SilkscreenItem {
                layer: "B.SilkS".to_owned(),
                source_line: Some(72),
                footprint: None,
                ink: vec![vec![p(40, 20), p(44, 20), p(44, 22), p(40, 22)]],
                filled: true,
                estimated_text_bounds: false,
                text: None,
                text_height_nm: None,
                stroke_width_nm: 150_000,
                anchor: None,
            },
        ],
        ..DesignGraph::default()
    };

    let project = ProjectSummary::from_metadata(&meta, vec!["jlcpcb-2l-1oz".to_owned()]);
    let mut rp_metrics = BTreeMap::new();
    rp_metrics.insert("loop_area_mm2".to_owned(), MetricValue::Float(14.5));

    let d1 = Diagnostic {
        fingerprint: "1111222233334444".to_owned(),
        rule_id: "RP-002".to_owned(),
        subtype: "exact".to_owned(),
        engine: "rp".to_owned(),
        severity: Severity::Error,
        confidence: Confidence::Exact,
        title: "Return-path detour loop area exceeds threshold".to_owned(),
        message: "USB_DP detours 18.000 mm around the slot.".to_owned(),
        remediation: "Bridge B.Cu ground pour across the cutout.".to_owned(),
        location: Location::from_nm(
            "hardware/controller.kicad_pcb",
            Some(120),
            "F.Cu",
            Some(24_000_000),
            Some(12_000_000),
        ),
        related_locations: Vec::new(),
        overlay_geometry: vec![
            OverlayPrimitive::Polygon {
                ring_mm: vec![(19.0, 12.0), (19.0, 8.0), (29.0, 8.0), (29.0, 12.0)],
                style: OverlayStyle::Detour,
            },
            OverlayPrimitive::Polyline {
                points_mm: vec![(19.0, 12.0), (19.0, 8.0), (29.0, 8.0), (29.0, 12.0)],
                width_mm: 0.25,
                dashed: true,
                style: OverlayStyle::Error,
            },
            OverlayPrimitive::PointMarker {
                x_mm: 24.0,
                y_mm: 12.0,
                radius_mm: 0.8,
                label: Some("slot".to_owned()),
            },
        ],
        kicad_uuids: Vec::new(),
        metrics: rp_metrics,
        refs: vec!["U1".to_owned()],
        nets: vec!["USB_DP".to_owned()],
        waiver: None,
    };

    let d2 = Diagnostic {
        fingerprint: "5555666677778888".to_owned(),
        rule_id: "DFM-011".to_owned(),
        subtype: "via_in_pad".to_owned(),
        engine: "dfm".to_owned(),
        severity: Severity::Warning,
        confidence: Confidence::Exact,
        title: "Unfilled via-in-pad on standard profile".to_owned(),
        message: "Via overlaps U1 pad 1.".to_owned(),
        remediation: "Offset via outside SMD pad.".to_owned(),
        location: Location::from_nm(
            "hardware/controller.kicad_pcb",
            Some(90),
            "F.Cu",
            Some(35_000_000),
            Some(12_000_000),
        ),
        related_locations: Vec::new(),
        overlay_geometry: vec![OverlayPrimitive::Polyline {
            points_mm: vec![(34.0, 12.0), (36.0, 12.0)],
            width_mm: 0.2,
            dashed: false,
            style: OverlayStyle::Warning,
        }],
        kicad_uuids: Vec::new(),
        metrics: BTreeMap::new(),
        refs: vec!["U1".to_owned()],
        nets: vec!["GND".to_owned()],
        waiver: Some(AppliedWaiver {
            source: WaiverSource::ConfigFile,
            reason: "Thermal pad GND via approved by assembly house.".to_owned(),
            author: Some("hw-lead".to_owned()),
            expires: Some("2028-01-01".to_owned()),
        }),
    };

    let report = build_report_v1(project, vec![d1, d2], FailThreshold::Error);
    (graph, report)
}

#[test]
fn viewer_js_stays_under_15kb_and_offline() {
    assert!(
        VIEWER_JS.len() < 15 * 1024,
        "embedded vanilla JS must stay < 15 KB unminified, got {} bytes",
        VIEWER_JS.len()
    );
    assert!(!VIEWER_JS.contains("http://"));
    assert!(!VIEWER_JS.contains("https://"));
    assert!(!VIEWER_JS.contains("eval("));
}

#[test]
fn interactive_html_and_svg_render_all_layers_overlays_and_are_deterministic() {
    let (graph, report) = rich_board_and_report();
    let opts = HtmlReportOptions {
        stats: Some(BoardStats::from_graph(&graph)),
        copper_oz: Some("1oz".to_owned()),
        executed_rules: vec![
            find_rule_descriptor("RP-002").unwrap(),
            find_rule_descriptor("DFM-011").unwrap(),
        ],
        ..Default::default()
    };

    let html_a = render_html(&report, &graph, &opts);
    let html_b = render_html(&report, &graph, &opts);
    assert_eq!(html_a, html_b, "HTML/SVG output must be byte-deterministic");

    // Strict air-gapped offline policy & zero external URLs.
    let csp = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">"#;
    assert!(html_a.find(csp).unwrap() < html_a.find("<style>").unwrap());
    let without_svg_ns = html_a.replace("xmlns=\"http://www.w3.org/2000/svg\"", "");
    assert!(!without_svg_ns.contains("http://"));
    assert!(!without_svg_ns.contains("https://"));

    // Board SVG layers & layer toggles.
    for expected in [
        "id=\"bp-svg\"",
        "id=\"layer-substrate\"",
        "id=\"layer-edge-cuts\"",
        "id=\"layer-f-cu\"",
        "id=\"layer-b-cu\"",
        "id=\"layer-in1-cu\"",
        "id=\"layer-drills\"",
        "id=\"layer-f-silks\"",
        "id=\"layer-b-silks\"",
        "id=\"layer-overlays\"",
        "data-layer-toggle=\"layer-f-cu\"",
        "data-layer-toggle=\"layer-in1-cu\"",
        "class=\"ov-poly\"",
        "class=\"ov-line\"",
        "class=\"ov-point\"",
        "class=\"ov-pin\"",
        "Rule Pass/Fail Matrix (33 Core Rules)",
        "Waived Findings Audit Drawer (1)",
        "Thermal pad GND via approved by assembly house.",
        "Stale zones: zone-stale-1",
        "Unfilled zones: zone-unfilled-1",
    ] {
        assert!(
            html_a.contains(expected),
            "missing expected HTML/SVG token: {expected}"
        );
    }

    let svg = render_board_svg(&report, &graph);
    assert!(svg.has_pcb);
    assert_eq!(svg.diag_focus.len(), 2);
    assert!(svg.diag_focus[0].has_location);
    assert!(svg.diag_focus[1].has_location);
    assert!(!svg.markup.contains("NaN"));
    assert!(!svg.markup.contains("inf"));
    insta::assert_snapshot!("rich_board_svg", svg.markup);
}

#[test]
fn html_viewer_escapes_script_breakout_and_xss_payloads() {
    let (graph, mut report) = rich_board_and_report();
    let payload = "</script><img src=x onerror=alert(1)> \"' & </td>";
    report.project.entry = payload.to_owned();
    report.diagnostics[0].title = payload.to_owned();
    report.diagnostics[0].message = payload.to_owned();
    report.diagnostics[0].remediation = payload.to_owned();
    report.diagnostics[0].refs = vec![payload.to_owned()];
    report.diagnostics[0].nets = vec![payload.to_owned()];
    if let OverlayPrimitive::PointMarker { label, .. } =
        &mut report.diagnostics[0].overlay_geometry[2]
    {
        *label = Some(payload.to_owned());
    }
    report.waived_diagnostics[0].waiver.as_mut().unwrap().reason = payload.to_owned();

    let html = render_html(&report, &graph, &HtmlReportOptions::default());
    assert!(!html.contains("<img src=x"));
    // Exactly two </script> closing tags: one for bp-data JSON, one for VIEWER_JS.
    assert_eq!(html.matches("</script>").count(), 2);
    assert!(html.contains("&lt;/script&gt;&lt;img src=x onerror=alert(1)&gt;"));
}

#[test]
fn html_viewer_handles_schematic_only_project_without_pcb() {
    let meta = ProjectMetadata {
        entry: "sch/main.kicad_sch".to_owned(),
        kicad_version_detected: "10".to_owned(),
        variant: "default".to_owned(),
        copper_layers: 0,
        ..ProjectMetadata::default()
    };
    let graph = DesignGraph {
        metadata: meta.clone(),
        ..DesignGraph::default()
    };
    let project = ProjectSummary::from_metadata(&meta, Vec::new());
    let d = Diagnostic {
        fingerprint: "9999aaaabbbbcccc".to_owned(),
        rule_id: "EE-003".to_owned(),
        subtype: "shared_cc_resistor".to_owned(),
        engine: "ee".to_owned(),
        severity: Severity::Error,
        confidence: Confidence::Exact,
        title: "USB-C CC1 and CC2 share a single pull-down resistor".to_owned(),
        message: "J1 CC1 and CC2 connect to the same resistor.".to_owned(),
        remediation: "Give CC1 and CC2 independent 5.1 kΩ pull-downs.".to_owned(),
        location: Location::from_nm("sch/main.kicad_sch", Some(42), "/USB", None, None),
        related_locations: Vec::new(),
        overlay_geometry: Vec::new(),
        kicad_uuids: Vec::new(),
        metrics: BTreeMap::new(),
        refs: vec!["J1".to_owned()],
        nets: vec!["CC1".to_owned(), "CC2".to_owned()],
        waiver: None,
    };
    let report = build_report_v1(project, vec![d], FailThreshold::Error);
    let html = render_html(&report, &graph, &HtmlReportOptions::default());

    assert!(html.contains("Schematic-only verification run"));
    assert!(html.contains("EE-003"));
    let svg = render_board_svg(&report, &graph);
    assert!(!svg.has_pcb);
    assert!(!svg.markup.contains("NaN"));
    assert!(!html.contains("viewBox=\"NaN"));
    let without_svg_ns = html.replace("xmlns=\"http://www.w3.org/2000/svg\"", "");
    assert!(!without_svg_ns.contains("http://"));
    assert!(!without_svg_ns.contains("https://"));
}
