use boardproof_ir::{DesignGraph, SyncIssue, link_domains};
use boardproof_kicad::load_target;
use std::path::Path;

fn fixture(name: &str) -> DesignGraph {
    load_target(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn usb_pair() -> DesignGraph {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/compat");
    let dir = tempfile::tempdir().unwrap();
    for (source, target) in [
        ("kicad10_usb_breakout/board.kicad_pcb", "main.kicad_pcb"),
        (
            "kicad10_stm32_pin_functions/main.kicad_sch",
            "main.kicad_sch",
        ),
    ] {
        std::fs::copy(base.join(source), dir.path().join(target)).unwrap();
    }
    load_target(&dir.path().join("main.kicad_pcb")).unwrap()
}

#[test]
fn explicit_paths_choose_the_right_footprint_in_either_order() {
    let base = fixture("ee/ee012_clean/main.kicad_pcb");
    assert!(base.sync_issues.is_empty());
    for first in [true, false] {
        let mut g = base.clone();
        let mut stale = g.footprints[0].clone();
        stale.reference = "R99".into();
        if first {
            g.footprints.insert(0, stale);
            for p in &mut g.pads {
                p.footprint += 1;
            }
        } else {
            g.footprints.push(stale);
        }
        link_domains(&mut g, true);
        assert_eq!(
            g.sync_issues,
            [SyncIssue::ReferenceMismatch {
                board: "R99".into(),
                schematic: "R1".into()
            }]
        );
        for c in &g.components {
            if let Some(i) = c.footprint {
                assert_eq!(c.reference, g.footprints[i].reference);
            }
        }
    }
    let mut g = base;
    g.footprints[0].path = Some("/unknown".into());
    link_domains(&mut g, true);
    assert!(
        g.sync_issues
            .contains(&SyncIssue::MissingSymbol("R1".into()))
    );
    assert!(
        g.sync_issues
            .contains(&SyncIssue::MissingFootprint("R1".into()))
    );
    g.footprints[0].path = None;
    link_domains(&mut g, true);
    assert!(g.sync_issues.is_empty());
    let component = g
        .components
        .iter_mut()
        .find(|c| c.reference == "R1")
        .unwrap();
    component.on_board = false;
    link_domains(&mut g, true);
    assert_eq!(g.sync_issues, [SyncIssue::MissingSymbol("R1".into())]);
    g.footprints[0].board_only = true;
    link_domains(&mut g, true);
    assert!(g.sync_issues.is_empty());
    let mut g = usb_pair();
    let j = g
        .components
        .iter()
        .position(|c| c.reference == "J1")
        .unwrap();
    let f = g.components[j].footprint.unwrap();
    g.footprints[f].path = Some("/incorrect".into());
    link_domains(&mut g, true);
    assert!(g.components[j].footprint.is_none());
}

fn pin_issue(reference: &str, number: &str) -> SyncIssue {
    SyncIssue::PinMismatch {
        reference: reference.into(),
        number: number.into(),
    }
}
#[test]
fn parity_preserves_named_nets_nc_pads_and_repeated_pin_numbers() {
    let base = fixture("ee/ee012_clean/main.kicad_pcb");
    for (a, b) in [
        ("SDA", "SCL"),
        ("+3V3", "+5V"),
        ("Net-(user-label)", "Net-(other-label)"),
    ] {
        let mut g = base.clone();
        for p in g.components.iter_mut().flat_map(|c| &mut c.pins) {
            p.net = if p.number == "1" { a } else { b }.into();
        }
        for p in &mut g.pads {
            p.net = Some(if p.number == "1" { b } else { a }.into());
        }
        link_domains(&mut g, true);
        assert_eq!(
            g.sync_issues,
            [
                pin_issue("R1", "1"),
                pin_issue("R1", "2"),
                pin_issue("R2", "1"),
                pin_issue("R2", "2")
            ]
        );
    }
    let usb = usb_pair();
    for n in ["A4", "A9", "B4", "B9"] {
        assert!(!usb.sync_issues.contains(&pin_issue("J1", n)));
    }
    let nc = usb
        .components
        .iter()
        .flat_map(|c| &c.pins)
        .find(|p| p.net.starts_with("unconnected-("))
        .unwrap();
    let mut g = base.clone();
    let c = g
        .components
        .iter_mut()
        .find(|c| c.reference == "R1")
        .unwrap();
    let fp = c.footprint.unwrap();
    let p = &mut c.pins[0];
    let number = p.number.clone();
    *p = nc.clone();
    p.number = number.clone();
    let pad = g
        .pads
        .iter()
        .position(|p| p.footprint == fp && p.number == number)
        .unwrap();
    g.pads[pad].net = None;
    link_domains(&mut g, true);
    assert!(g.sync_issues.is_empty());
    g.pads[pad].net = Some("GND".into());
    link_domains(&mut g, true);
    assert!(g.sync_issues.contains(&pin_issue("R1", &number)));
    let mut g = base.clone();
    g.pads[pad].net = None;
    link_domains(&mut g, true);
    assert!(g.sync_issues.contains(&pin_issue("R1", &number)));
    let mut g = base;
    let c = g
        .components
        .iter_mut()
        .find(|c| c.reference == "R1")
        .unwrap();
    let mut duplicate = c.pins[0].clone();
    duplicate.net = "CONFLICT".into();
    let num = duplicate.number.clone();
    c.pins.push(duplicate);
    for _ in 0..2 {
        link_domains(&mut g, true);
        assert_eq!(g.sync_issues, [pin_issue("R1", &num)]);
        g.components
            .iter_mut()
            .find(|c| c.reference == "R1")
            .unwrap()
            .pins
            .reverse();
    }
}
