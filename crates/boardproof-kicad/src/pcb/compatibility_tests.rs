use super::*;

// A KiCad-refilled board with a GCT USB4085 receptacle and a stock NetTie.
const BREAKOUT: &str =
    include_str!("../../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");

#[test]
fn polygon_fill_and_stroke_agree_on_board_footprint_and_custom_pad() {
    use boardproof_ir::geometry::contains;
    let point = PointNm::new;
    for (fill, solid) in [
        ("", true),
        ("(fill yes)", true),
        ("(fill solid)", true),
        ("(fill no)", false),
    ] {
        let source = BREAKOUT.replace("(fill yes)", fill);
        let g = decode(&source, String::new()).unwrap();
        let board_poly = &g
            .copper_graphics
            .iter()
            .find(|g| g.footprint.is_none())
            .unwrap()
            .copper;
        assert_eq!(contains(board_poly, point(23_000_000, 3_000_000)), solid);
        assert!(contains(board_poly, point(21_960_000, 3_000_000)));
        assert!(!contains(board_poly, point(21_940_000, 3_000_000)));
        let bridge = &g
            .copper_graphics
            .iter()
            .find(|g| g.footprint.is_some())
            .unwrap()
            .copper;
        assert_eq!(contains(bridge, point(18_000_000, 5_000_000)), solid);
        let land = g
            .pads
            .iter()
            .find(|p| p.geometry_on("F.Cu").is_some_and(|g| g.shape == "custom"))
            .unwrap();
        assert_eq!(contains(&land.copper, point(19_500_000, 12_000_000)), solid);
        assert!(contains(&land.copper, land.center));
    }
    let source = BREAKOUT.replace("(gr_text", "(gr_line (start 15 0) (end 16 1) (stroke (width 0.1) (type default)) (layer \"F.Cu\"))\n(gr_text");
    let graph = decode(&source, String::new()).unwrap();
    assert!(
        graph
            .copper_graphics
            .iter()
            .any(|g| contains(&g.copper, point(15_500_000, 500_000)))
    );
    assert!(
        !graph
            .copper_graphics
            .iter()
            .any(|g| contains(&g.copper, point(15_250_000, 750_000)))
    );
}

#[test]
fn pcb_net_encodings_agree_on_four_vbus_pads_and_routed_copper() {
    let read = |s: &str| decode(s, "board.kicad_pcb".into()).unwrap();
    let original = read(BREAKOUT);
    let mut named = BREAKOUT.replace("(net \"GND\")", "(net GND)").replace(
        "(pad \"A8\" thru_hole circle",
        "(pad \"A8\" thru_hole circle (net 0 \"\")",
    );
    // An ID-only reference occurs before the inline declaration.
    named = named.replace("(net \"USB_VBUS\")", "(net 3)");
    let last = named.rfind("(net 3)").unwrap();
    named.replace_range(last..last + 7, "(net 3 \"USB_VBUS\")");
    let graph = read(&named);
    let mut vbus = graph
        .pads
        .iter()
        .filter(|p| p.net.as_deref() == Some("USB_VBUS"))
        .map(|p| p.number.as_str())
        .collect::<Vec<_>>();
    vbus.sort_unstable();
    assert_eq!(vbus, ["A4", "A9", "B4", "B9"]);
    assert_eq!(
        graph.pads.iter().find(|p| p.number == "A8").unwrap().net,
        None
    );
    assert_eq!(
        serde_json::to_value(graph).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    let conflict = named.replace(
        "(net 3 \"USB_VBUS\")",
        "(net 3 \"USB_VBUS\") (net_name \"OTHER\")",
    );
    let line = conflict[..conflict.find("(net 3 \"USB_VBUS\")").unwrap()]
        .lines()
        .count();
    assert!(
        matches!(decode(&conflict, String::new()), Err(ParseError::Syntax {span, message}) if span.line == line && message.contains("conflicting name"))
    );
    for invalid in [
        named.replace("(net 3 \"USB_VBUS\")", "(net 3)"),
        named.replace("(net GND)", "(net 9999999999999)"),
    ] {
        assert!(decode(&invalid, String::new()).is_err());
    }
    assert!(
        read(&named.replace("(net GND)", "(net \"123\")"))
            .vias
            .iter()
            .any(|v| v.net.as_deref() == Some("123"))
    );
}

#[test]
fn silk_height_and_advance_follow_native_font_axes() {
    for (source, height, width) in [
        (BREAKOUT.to_owned(), 1_200_000, 600_000),
        (
            BREAKOUT.replace("(size 1.2 0.6)", "(size 0.8 0.8)"),
            800_000,
            800_000,
        ),
    ] {
        let g = decode(&source, String::new()).unwrap();
        for (text, expected_w, expected_h) in
            [("AB", 2 * width, height), ("TP1", height, 3 * width)]
        {
            let item = g
                .silkscreen
                .iter()
                .find(|s| s.text.as_deref() == Some(text))
                .unwrap();
            assert_eq!(item.text_height_nm, Some(height));
            let a = item.ink[0][0];
            let opposite = item.ink[0][2];
            assert_eq!(
                ((opposite.x - a.x).abs(), (opposite.y - a.y).abs()),
                (expected_w, expected_h)
            );
        }
    }
    let cached = BREAKOUT.replace(
        "(gr_text \"AB\"",
        "(gr_text \"AB\" (render_cache \"AB\" 0 (polygon (pts (xy 23 8) (xy 24 9) (xy 25 8))))",
    );
    let g = decode(&cached, String::new()).unwrap();
    let ink = g
        .silkscreen
        .iter()
        .find(|s| s.text.as_deref() == Some("AB"))
        .unwrap();
    assert!(!ink.estimated_text_bounds);
    assert_eq!(
        ink.ink[0],
        [
            PointNm::new(23_000_000, 8_000_000),
            PointNm::new(24_000_000, 9_000_000),
            PointNm::new(25_000_000, 8_000_000)
        ]
    );
    assert_eq!(ink.text_height_nm, Some(1_200_000));
}

#[test]
fn padstack_modes_select_only_their_active_pad_and_via_geometry() {
    let board = include_str!(
        "../../../../tests/fixtures/compat/kicad9_zones_and_teardrops/board.kicad_pcb"
    );
    let normal = board
        .replace("mode front_inner_back", "mode normal")
        .replace("mode custom", "mode normal");
    let g = decode(&normal, String::new()).unwrap();
    let pad = &g.pads[0];
    for layer in ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"] {
        let geometry = pad.geometry_on(layer).unwrap();
        assert_eq!(
            (geometry.shape.as_str(), geometry.offset_nm.x),
            ("rect", 200_000)
        );
    }
    assert_eq!(pad.drill_size_nm, PointNm::new(500_000, 500_000));
    assert_eq!(g.vias[0].drill_nm, 300_000);
    assert!(g.vias[0].layer_diameters.is_empty());
    let stale = board
        .replace(
            "(layer \"Inner\"",
            "(layer \"In2.Cu\" (shape rect) (size 0.4 0.4)) (layer \"Inner\"",
        )
        .replace(
            "(mode custom)",
            "(mode custom) (layer \"Inner\" (size 0.2))",
        );
    let active = decode(&stale, String::new()).unwrap();
    assert_eq!(active.pads[0].geometry_on("In2.Cu").unwrap().shape, "oval");
    assert_eq!(active.vias[0].layer_diameters["In2.Cu"], 700_000);
    assert!(!active.vias[0].layer_diameters.contains_key("In1.Cu"));
}

#[test]
fn outline_stitch_uses_explicit_short_edges_and_rejects_two_vertex_loops() {
    let edge = |s: &str, e: &str| {
        format!(
            "(gr_line (start {s}) (end {e}) (layer \"Edge.Cuts\") (stroke (width 0.05) (type default)))"
        )
    };
    for (size, nm) in [("0.005", 5000), ("0.010", 10000)] {
        let short = edge(&format!("0 {size}"), "0 0");
        let source = BREAKOUT.replace("(end 0 0)", &format!("(end 0 {size})"));
        for marker in ["(gr_text \"AB\"", "(footprint \"Fixture:CopperLanding\""] {
            let board = source.replace(marker, &format!("{short}\n{marker}"));
            let g = decode(&board, String::new()).unwrap();
            assert!(g.board_outline.open_edges.is_empty());
            assert!(
                g.board_outline
                    .loops
                    .iter()
                    .any(|r| r.contains(&PointNm::new(0, nm)))
            );
            assert_eq!(g.board_outline.regions[0].len(), 2);
        }
    }
    let bad = format!("{} {} (gr_text", edge("2 2", "3 2"), edge("3 2", "2 2"));
    let g = decode(&BREAKOUT.replace("(gr_text", &bad), String::new()).unwrap();
    assert_eq!(g.board_outline.open_edges.len(), 1);
    assert!(g.board_outline.loops.iter().all(|r| r.len() >= 3));
}

#[test]
fn unnamed_zone_ids_survive_reordering_and_refill() {
    let make = |net, fill| {
        format!(
            r#"(zone (name "") (net "{net}") (layers "F.Cu" "B.Cu") {fill} (polygon (pts (xy 19 4) (xy 21 4) (xy 21 6))))"#
        )
    };
    let a = make("GNDA", "");
    let b = make("USB_VBUS", "(fill yes)");
    let read = |items: &[&str]| {
        let s = BREAKOUT.replace("(gr_text", &format!("{}\n(gr_text", items.join("\n")));
        let g = decode(&s, String::new()).unwrap();
        let mut ids = BTreeMap::new();
        for zone in g
            .zones
            .iter()
            .filter(|z| matches!(z.net.as_deref(), Some("GNDA" | "USB_VBUS")))
        {
            ids.insert(
                (zone.id.clone(), zone.layer.clone()),
                (zone.net.clone(), zone.state),
            );
        }
        ids
    };
    let ids = read(&[&a, &b]);
    assert_eq!(ids.len(), 4);
    assert_eq!(ids, read(&[&b, &a]));
    let refilled = make("GNDA", "(fill yes)");
    assert!(ids.keys().eq(read(&[&refilled, &b]).keys()));
    let repeated = read(&[&a, &refilled]);
    assert_eq!(repeated.len(), 4);
    assert_eq!(repeated, read(&[&refilled, &a]));
}

#[test]
fn inline_and_numbered_board_nets_use_schematic_escaping() {
    let source = r#"(kicad_pcb (version 20260206) (generator "boardproof_fixture")
        (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
        (net 1 "A{slash}B")
        (segment (start 0 0) (end 1 0) (width 0.2) (layer "F.Cu") (net 1))
        (segment (start 1 0) (end 2 0) (width 0.2) (layer "F.Cu") (net "A{slash}B"))
    )"#;
    let g = decode(source, String::new()).unwrap();
    assert_eq!(g.tracks.len(), 2);
    for track in g.tracks {
        assert_eq!(track.net.as_deref(), Some("A/B"));
    }
}
