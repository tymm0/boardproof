use super::*;

// A KiCad-refilled board with a GCT USB4085 receptacle and a stock NetTie.
const BREAKOUT: &str =
    include_str!("../../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");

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
