use boardproof_ir::{CopperEdge, PointNm as P, SpatialIndex, geometry::*};
use boardproof_kicad::load_target;

const USB: &str =
    include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");

fn board(source: &str) -> boardproof_ir::DesignGraph {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, source).unwrap();
    load_target(&path).unwrap()
}

#[test]
fn complete_arc_keeps_midpoint_area_and_routed_circumference() {
    let (a, b) = (P::new(10_000_000, 0), P::new(-10_000_000, 0));
    for error in [50, 5000] {
        let path = arc_with_error(a, b, a, error).unwrap();
        assert_eq!(path.first(), path.last());
        assert!(path.contains(&b));
        assert!(contains(std::slice::from_ref(&path), P::new(0, 2_000_000)));
        for chord in path.windows(2) {
            assert_ne!(chord[0], chord[1]);
            let x = (chord[0].x + chord[1].x) as f64 / 2.;
            let y = (chord[0].y + chord[1].y) as f64 / 2.;
            assert!((10_000_000. - x.hypot(y)).abs() <= error as f64);
        }
    }
    assert_eq!(arc(a, a, a).unwrap(), [a]);
    assert_eq!(arc(a, b, b).unwrap(), [a, b]);
    let src = USB.replacen("(segment", r#"(arc (start 10 0) (mid -10 0) (end 10 0) (width 0.2) (net "LOOP") (layer "F.Cu")) (segment"#,1);
    let g = board(&src);
    let index = SpatialIndex::build(&g).unwrap();
    assert!(g.board_outline.loops.len() >= 2);
    let total: i64 = index.physical_nets["LOOP"]
        .edge_weights()
        .map(|e| match e {
            CopperEdge::Track { length_nm, .. } => *length_nm,
            _ => 0,
        })
        .sum();
    assert_eq!(total, 62_831_853);
}

#[test]
fn contact_witnesses_follow_copper_around_drills_and_thermal_gaps() {
    use boardproof_ir::Feature;
    let g = board(USB);
    let index = SpatialIndex::build(&g).unwrap();
    let pth = g.pads.iter().position(|p| p.number == "A1").unwrap();
    let thermal = g
        .pads
        .iter()
        .position(|p| p.zone_connect == Some(1) && p.geometry.shape == "custom")
        .unwrap();
    let pour = index
        .surfaces
        .iter()
        .find(|s| {
            s.feature == Feature::Island
                && s.layer == "F.Cu"
                && s.contains(P::new(2_000_000, 3_000_000))
        })
        .unwrap();
    for (feature, center, drilled) in [
        (Feature::Via(0), g.vias[0].center, true),
        (Feature::Pad(pth), g.pads[pth].center, true),
        (Feature::Pad(thermal), g.pads[thermal].center, false),
    ] {
        let s = index
            .surfaces
            .iter()
            .find(|s| s.feature == feature && s.layer == "F.Cu")
            .unwrap();
        if drilled {
            assert!(!s.contains(center) && !pour.contains(center));
        }
        let contacts = s.copper_contacts(pour);
        assert!(!contacts.is_empty(), "{feature:?}");
        assert_eq!(contacts, pour.copper_contacts(s));
        assert!(contacts.iter().any(|&p| s.contains(p) && pour.contains(p)));
    }
    for s in index
        .surfaces
        .iter()
        .filter(|s| s.net != pour.net || s.layer != pour.layer || s.feature == Feature::Hole)
    {
        assert!(s.copper_contacts(pour).is_empty());
    }
}
