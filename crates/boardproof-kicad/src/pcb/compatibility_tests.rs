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
