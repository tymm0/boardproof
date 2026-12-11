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
                schematic: "R1".into(),
                footprint: g.footprints.iter().position(|f| f.reference == "R99"),
                component: g.components.iter().position(|c| c.reference == "R1")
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

#[test]
fn named_rails_preserve_polarity_domains_and_negotiated_limits() {
    use boardproof_ir::{Net, NetRole::*, VoltageSource};
    let g = fixture("compat/kicad10_power_stage/main.kicad_sch");
    for (name, role, nominal, maximum, variable) in [
        ("+3V3_ANA", PowerRail, Some(3.3), Some(3.3), false),
        ("12V_MOTOR", PowerRail, Some(12.), Some(12.), false),
        ("USB_VBUS", PowerRail, None, None, true),
        ("GNDA", Ground, None, None, false),
        ("FB", Signal, None, None, false),
        ("GATE1", Signal, None, None, false),
        ("OUT_A", Signal, None, None, false),
    ] {
        let n = &g.nets[name];
        assert_eq!(
            (
                n.role,
                n.nominal_voltage_v,
                n.max_voltage_v,
                n.variable_voltage
            ),
            (role, nominal, maximum, variable),
            "{name}"
        );
    }
    let u = g.components.iter().find(|c| c.reference == "U1").unwrap();
    assert!(u.pins.iter().any(|p| p.name == "VI" && p.net == "USB_VBUS"));
    assert!(u.pins.iter().any(|p| p.name == "VO" && p.net == "+3V3_ANA"));
    for name in ["VSSA", "GNDA", "GND_ANA", "/motor/VSSA"] {
        assert_eq!(Net::classify(name).role, Ground);
    }
    for name in ["AVDD", "VDDA", "VDDIO"] {
        let n = Net::classify(name);
        assert_eq!((n.role, n.nominal_voltage_v), (PowerRail, None));
    }
    for name in ["VBUS_SENSE", "GND_DETECT", "12V_OK"] {
        assert_eq!(Net::classify(name).role, Signal);
    }
    for (name, v) in [
        ("/supply/-5V", -5.0_f64),
        ("-12V", -12.),
        ("5V_OUT", 5.),
        ("VDD_1V8", 1.8),
    ] {
        let n = Net::classify(name);
        assert_eq!(
            (n.role, n.nominal_voltage_v, n.max_voltage_v),
            (PowerRail, Some(v), Some(v.abs()))
        );
    }
    let mut n = Net::classify("VBUS_5V");
    assert_eq!(
        (
            n.role,
            n.variable_voltage,
            n.nominal_voltage_v,
            n.max_voltage_v
        ),
        (PowerRail, true, Some(5.), None)
    );
    n.apply_voltage(Some(5.1), None);
    assert_eq!(n.max_voltage_v, None);
    n.apply_voltage(None, Some(20.));
    assert_eq!(
        (n.nominal_voltage_v, n.max_voltage_v, n.voltage_source),
        (Some(5.1), Some(20.), VoltageSource::ExplicitConfig)
    );
}

#[test]
fn quantities_keep_voltage_ratings_independent_of_part_values() {
    use boardproof_ir::{ComponentRole::*, EngineeringValue, Properties};
    let g = fixture("compat/kicad10_power_stage/main.kicad_sch");
    let component = |r: &str| g.components.iter().find(|c| c.reference == r).unwrap();
    for (refdes, want, rating) in [
        ("C1", 1e-5, Some(16.)),
        ("C2", 1e-7, None),
        ("C3", 1e-5, Some(16.)),
    ] {
        let v = &component(refdes).value;
        assert!((v.capacitance_f.unwrap() - want).abs() < 1e-16);
        assert_eq!(v.rating_v, rating);
    }
    assert_eq!(component("RN1").pins.len(), 8);
    assert_eq!(component("RN1").value.resistance_ohm, Some(22.));
    assert!(
        ["Q1", "Q2", "Q3", "Q4"]
            .iter()
            .all(|r| component(r).role == Transistor)
    );
    assert_eq!(
        component("U2")
            .pins
            .iter()
            .find(|p| p.name == "SW")
            .unwrap()
            .net,
        component("L1").pins[1].net
    );
    let props = Properties::new();
    for s in ["16V 10uF", "10uF, 16V", "X7R 10uF 16V", "10 µF / 16 V"] {
        let v = EngineeringValue::parse(s, Capacitor, &props);
        assert!((v.capacitance_f.unwrap() - 1e-5).abs() < 1e-16);
        assert_eq!(v.rating_v, Some(16.));
    }
    for s in ["100", "104", "10MF", "10 V"] {
        assert_eq!(
            EngineeringValue::parse(s, Capacitor, &props).capacitance_f,
            None
        );
    }
    for s in ["100", "104"] {
        assert_eq!(
            EngineeringValue::parse(s, Inductor, &props).inductance_h,
            None
        );
    }
    for (s, want) in [
        ("5.1KOHM", 5100.),
        ("22 Ω", 22.),
        ("22Ω", 22.),
        ("1MΩ", 1e6),
        ("4k7", 4700.),
        ("0R", 0.),
    ] {
        assert_eq!(
            EngineeringValue::parse(s, Resistor, &props).resistance_ohm,
            Some(want)
        );
    }
    for (s, want) in [("22PF", 22e-12), ("1mF", 1e-3), ("100NF", 1e-7)] {
        assert!(
            (EngineeringValue::parse(s, Capacitor, &props)
                .capacitance_f
                .unwrap()
                - want)
                .abs()
                < 1e-18
        );
    }
    assert_eq!(
        EngineeringValue::parse("10 V", Capacitor, &props).rating_v,
        Some(10.)
    );
    let props = Properties::from([("Voltage".into(), "25 V".into())]);
    assert_eq!(
        EngineeringValue::parse("16V 10uF", Capacitor, &props).rating_v,
        Some(25.)
    );
}

#[test]
fn board_only_parts_can_satisfy_a_binding_but_cannot_steal_it() {
    let mut g = fixture("ee/ee012_clean/main.kicad_pcb");
    g.footprints[0].board_only = true;
    link_domains(&mut g, true);
    assert!(g.sync_issues.is_empty());
    let mut electrical = g.footprints[0].clone();
    electrical.board_only = false;
    electrical.path = None;
    let index = g.footprints.len();
    g.footprints.push(electrical);
    for pad in &mut g.pads {
        if pad.footprint == 0 {
            pad.footprint = index;
        }
    }
    link_domains(&mut g, true);
    assert!(g.sync_issues.is_empty());
    assert_eq!(
        g.components
            .iter()
            .find(|c| c.reference == "R1")
            .unwrap()
            .footprint,
        Some(index)
    );
    g.footprints.pop();
    for pad in &mut g.pads {
        if pad.footprint == index {
            pad.footprint = 0;
        }
    }
    g.footprints[0].path = Some("/unknown".into());
    link_domains(&mut g, true);
    assert_eq!(g.sync_issues, [SyncIssue::MissingFootprint("R1".into())]);
}

#[test]
fn extra_mounting_tab_is_ignored_only_while_unwired() {
    let mut g = fixture("ee/ee012_clean/main.kicad_pcb");
    let mut tab = g.pads[0].clone();
    tab.number = "TAB".into();
    tab.net = None;
    g.pads.push(tab);
    link_domains(&mut g, true);
    assert!(g.sync_issues.is_empty());
    g.pads.last_mut().unwrap().net = Some("GND".into());
    link_domains(&mut g, true);
    assert!(g.sync_issues.contains(&pin_issue("R1", "TAB")));
}
