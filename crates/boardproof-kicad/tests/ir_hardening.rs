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

fn rect(x: i64, y: i64, xx: i64, yy: i64) -> Ring {
    vec![P::new(x, y), P::new(x, yy), P::new(xx, yy), P::new(xx, y)]
}
fn tied_board() -> boardproof_ir::DesignGraph {
    let mut g = board(&USB.replace("(fill yes)\n\t\t\t(layer \"F.Cu\")", "(layer \"F.Cu\")"));
    let group = &g.net_ties[0];
    g.pads[group[0]].net = Some("AGND".into());
    g.pads[group[1]].net = Some("DGND".into());
    let z = &mut g.zones[0];
    z.net = Some("AGND".into());
    z.polygons = vec![boardproof_ir::ZonePolygon {
        boundary: rect(17_400_000, 4_900_000, 18_600_000, 5_100_000),
        is_island: false,
    }];
    g
}
#[test]
fn stale_pour_cannot_verify_its_own_bridge() {
    use boardproof_ir::FillState::*;
    let mut g = tied_board();
    let index = SpatialIndex::build(&g).unwrap();
    assert_eq!(index.verified_ties.len(), 1);
    assert_eq!(index.zone_states, [UnverifiedCachedFill]);
    let bridge = g
        .copper_graphics
        .iter()
        .position(|s| s.footprint.is_some())
        .unwrap();
    g.copper_graphics.remove(bridge);
    let index = SpatialIndex::build(&g).unwrap();
    assert!(index.verified_ties.is_empty());
    assert_eq!(index.zone_states, [StaleFillDetected]);
    let mut g = tied_board();
    g.zones[0].polygons[0].boundary = rect(17_400_000, 4_900_000, 22_500_000, 5_100_000);
    let mut outside = g.copper_graphics[0].clone();
    outside.footprint = None;
    outside.net = Some("DGND".into());
    outside.copper = vec![rect(19_500_000, 4_900_000, 20_500_000, 5_100_000)];
    g.copper_graphics.push(outside);
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [StaleFillDetected]
    );
}

#[test]
fn track_junctions_pair_every_crossing_locally() {
    use boardproof_ir::CopperNode;
    let upper =
        r#"(arc (start 1 10) (mid 6 5) (end 11 10) (width 0.2) (layer "F.Cu") (net "PAIR"))"#;
    let lower =
        r#"(arc (start 1 10) (mid 6 15) (end 11 10) (width 0.2) (layer "F.Cu") (net "PAIR"))"#;
    let chord = r#"(segment (start 0 7) (end 12 7) (width 0.2) (layer "F.Cu") (net "PAIR"))"#;
    let split = r#"(segment (start 0 7) (end 6 7) (width 0.2) (layer "F.Cu") (net "PAIR")) (segment (start 6 7) (end 12 7) (width 0.2) (layer "F.Cu") (net "PAIR"))"#;
    for other in [lower, chord, split] {
        for pair in [format!("{upper} {other}"), format!("{other} {upper}")] {
            let g = board(&USB.replacen("(segment", &format!("{pair} (segment"), 1));
            let idx = SpatialIndex::build(&g).unwrap();
            let net = &idx.physical_nets["PAIR"];
            let mut cross = Vec::new();
            let mut length = 0;
            for e in net.edge_indices() {
                match net[e] {
                    CopperEdge::Contact => {
                        let (a, b) = net.edge_endpoints(e).unwrap();
                        let (
                            CopperNode::TrackPoint { at: p, track: t },
                            CopperNode::TrackPoint { at: q, track: u },
                        ) = (net[a], net[b])
                        else {
                            panic!("expected two tracks")
                        };
                        assert!(distance(p, q) <= 2., "nonlocal contact: {p:?} {q:?}");
                        if g.tracks[t].mid.is_some() || g.tracks[u].mid.is_some() {
                            cross.push(p);
                        }
                    }
                    CopperEdge::Track { length_nm, .. } => length += length_nm,
                    _ => unreachable!(),
                }
            }
            cross.sort();
            assert_eq!(cross.len(), 2);
            if other == lower {
                assert_eq!(
                    cross,
                    [
                        P::new(1_000_000, 10_000_000),
                        P::new(11_000_000, 10_000_000)
                    ]
                );
                assert_eq!(length, 31_415_926);
            } else {
                assert!(
                    distance(cross[0], P::new(2_000_000, 7_000_000)) < 10_000.
                        && distance(cross[1], P::new(10_000_000, 7_000_000)) < 10_000.
                );
                assert_eq!(length, 27_707_963);
            }
        }
    }
}

#[test]
fn track_taps_follow_local_copper_under_winding_and_vertex_changes() {
    use boardproof_ir::{CopperGraphic, CopperNode};
    let source = USB.replacen(
        "(segment",
        r#"(segment (start 2 16) (end 12 16) (width 1) (layer "F.Cu") (net "TAP")) (segment"#,
        1,
    );
    for zone in [false, true] {
        for low in [15_900_000, 16_400_000] {
            let mut ring = vec![
                P::new(3_000_000, 18_000_000),
                P::new(9_000_000, 18_000_000),
                P::new(9_000_000, low),
                P::new(8_000_000, low),
                P::new(8_000_000, 17_500_000),
                P::new(3_000_000, 17_500_000),
            ];
            let mut expected = None;
            for _ in 0..2 {
                let mut g = board(&source);
                if zone {
                    g.zones
                        .push(patch_zone(&g, "landing", Some("TAP"), ring.clone()));
                } else {
                    g.copper_graphics.push(CopperGraphic {
                        layer: "F.Cu".into(),
                        net: Some("TAP".into()),
                        copper: vec![ring.clone()],
                        footprint: None,
                        uuid: None,
                        source_line: None,
                    });
                }
                let index = SpatialIndex::build(&g).unwrap();
                let net = &index.physical_nets["TAP"];
                let mut points = Vec::new();
                for e in net.edge_indices() {
                    if matches!(net[e], CopperEdge::Contact) {
                        let (a, b) = net.edge_endpoints(e).unwrap();
                        for n in [a, b] {
                            if let CopperNode::TrackPoint { at, .. } = net[n] {
                                points.push(at);
                            }
                        }
                    }
                }
                points.sort();
                points.dedup();
                assert!(!points.is_empty());
                assert!(
                    points
                        .iter()
                        .all(|p| (8_000_000..=9_000_000).contains(&p.x) && p.y == 16_000_000),
                    "{points:?}"
                );
                if let Some(prev) = expected.replace(points.clone()) {
                    assert_eq!(points, prev);
                }
                assert_eq!(
                    net.edge_weights()
                        .map(|e| if let CopperEdge::Track { length_nm, .. } = e {
                            *length_nm
                        } else {
                            0
                        })
                        .sum::<i64>(),
                    10_000_000
                );
                ring.rotate_left(2);
                ring.reverse();
            }
        }
    }
}

#[test]
fn inner_plane_keeps_only_supported_pad_and_via_rings() {
    use boardproof_ir::{Feature, FillState};
    let src =
        include_str!("../../../tests/fixtures/compat/kicad9_zones_and_teardrops/board.kicad_pcb");
    let mut g = board(src);
    g.pads[0].remove_unused_layers = true;
    let mut z = patch_zone(
        &g,
        "inner",
        Some("GND"),
        rect(8_000_000, 9_000_000, 16_000_000, 11_000_000),
    );
    z.layer = "In1.Cu".into();
    z.state = FillState::UnverifiedCachedFill;
    g.zones.push(z.clone());
    let check = |g: &boardproof_ir::DesignGraph, keep: bool| {
        let index = SpatialIndex::build(g).unwrap();
        for f in [Feature::Pad(0), Feature::Via(0)] {
            assert_eq!(
                index
                    .surfaces
                    .iter()
                    .any(|s| s.layer == "In1.Cu" && s.feature == f),
                keep
            );
            assert_eq!(index.physical_nets["GND"].edge_weights().any(|e| matches!(e,CopperEdge::Barrel{feature,from,to,..} if *feature==f && from=="F.Cu" && to=="In1.Cu")),keep);
        }
        assert!(
            index
                .surfaces
                .iter()
                .any(|s| s.feature == Feature::Via(0) && s.layer == "B.Cu")
        );
    };
    check(&g, true);
    let mut spoked = g.clone();
    spoked.zones[1].polygons[0].boundary = rect(9_500_000, 10_260_000, 15_500_000, 10_300_000);
    check(&spoked, true);
    let mut stale = g.clone();
    let mut conflict = z.clone();
    conflict.net = Some("VDD".into());
    conflict.id = "short".into();
    stale.zones.push(conflict);
    check(&stale, false);
    g.zones.pop();
    check(&g, false);
    g.vias[0].zone_connections.push("In1.Cu".into());
    assert!(
        SpatialIndex::build(&g)
            .unwrap()
            .surfaces
            .iter()
            .any(|s| s.feature == Feature::Via(0) && s.layer == "In1.Cu")
    );
    g.vias[0].zone_connections.clear();
    z.net = Some("VDD".into());
    g.zones.push(z);
    let index = SpatialIndex::build(&g).unwrap();
    assert_eq!(index.zone_states[1], FillState::UnverifiedCachedFill);
}

fn patch_zone(
    g: &boardproof_ir::DesignGraph,
    id: &str,
    net: Option<&str>,
    area: Ring,
) -> boardproof_ir::CopperZone {
    let mut z = g.zones[0].clone();
    z.net = net.map(str::to_owned);
    z.id = id.into();
    z.outline = vec![area.clone()];
    z.outline_arcs.clear();
    z.polygons = vec![boardproof_ir::ZonePolygon {
        boundary: area,
        is_island: false,
    }];
    z
}
#[test]
fn zone_conflicts_are_symmetric_layer_local_and_require_positive_area() {
    use boardproof_ir::FillState::*;
    let mut g = board(USB);
    let area = rect(26_000_000, 10_000_000, 27_000_000, 11_000_000);
    let a = patch_zone(&g, "plane-a", Some("GND"), area.clone());
    let b = patch_zone(&g, "plane-b", Some("+3V3"), area.clone());
    for (net, layer, left, stale) in [
        (Some("+3V3"), "F.Cu", 26_500_000, true),
        (Some("GND"), "F.Cu", 26_500_000, false),
        (Some("+3V3"), "B.Cu", 26_500_000, false),
        (Some("+3V3"), "F.Cu", 27_000_000, false),
    ] {
        let mut b = b.clone();
        b.layer = layer.into();
        b.net = net.map(str::to_owned);
        b.polygons[0].boundary = rect(left, 10_000_000, left + 500_000, 11_000_000);
        g.zones = vec![a.clone(), b];
        for _ in 0..2 {
            let s = SpatialIndex::build(&g).unwrap();
            assert_eq!(
                s.zone_states,
                [if stale {
                    StaleFillDetected
                } else {
                    UnverifiedCachedFill
                }; 2]
            );
            g.zones.reverse();
        }
    }
    g.zones = vec![patch_zone(&g, "netless", None, area.clone())];
    let duplicate = g.zones[0].polygons[0].clone();
    g.zones[0].polygons.push(duplicate);
    let mut graphic = g.copper_graphics[0].clone();
    graphic.copper = vec![area];
    graphic.net = None;
    graphic.footprint = None;
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [UnverifiedCachedFill]
    );
    g.copper_graphics.push(graphic);
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [StaleFillDetected]
    );
    g.copper_graphics.pop();
    let mut pad = g.pads.iter().find(|p| p.number == "A8").unwrap().clone();
    pad.net = None;
    pad.layer_copper.insert(
        "F.Cu".into(),
        vec![rect(26_100_000, 10_100_000, 26_500_000, 10_500_000)],
    );
    g.pads.push(pad);
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [StaleFillDetected]
    );
}

#[test]
fn native_arced_zone_respects_curve_budget_and_straight_boundaries() {
    use boardproof_ir::FillState::*;
    let doc = boardproof_sexpr::parse(USB).unwrap();
    let old = doc
        .roots()
        .next()
        .unwrap()
        .children()
        .find(|n| n.is_list("zone"))
        .unwrap();
    let native =
        include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/refilled-zone.sexpr");
    let mut g = board(&USB.replacen(old.raw(), native, 1));
    g.external_fillets = Some(false);
    g.zone_arc_error_nm = Some(5_000);
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [UnverifiedCachedFill]
    );
    for extra in [
        rect(27_990_000, 12_999_900, 28_010_000, 13_000_100),
        rect(22_000_000, 8_999_999, 22_100_000, 9_001_000),
        rect(23_997_000, 8_999_999, 23_998_000, 9_001_000),
    ] {
        let mut stale = g.clone();
        stale.zones[0].polygons.push(boardproof_ir::ZonePolygon {
            boundary: extra,
            is_island: false,
        });
        assert_eq!(
            SpatialIndex::build(&stale).unwrap().zone_states,
            [StaleFillDetected]
        );
    }
    g.zones[0]
        .outline
        .push(rect(23_000_000, 12_000_000, 23_100_000, 12_100_000));
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [StaleFillDetected]
    );
    g.external_fillets = None;
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [UnverifiedCachedFill]
    );
}

#[test]
fn net_tie_follows_bent_bridge_and_requires_every_piece() {
    let mut g = tied_board();
    g.zones.clear();
    let i = g
        .copper_graphics
        .iter()
        .position(|s| s.footprint.is_some())
        .unwrap();
    let template = g.copper_graphics.remove(i);
    for r in [
        rect(17_450_000, 5_000_000, 17_550_000, 6_050_000),
        rect(17_450_000, 5_950_000, 18_550_000, 6_050_000),
        rect(18_450_000, 5_000_000, 18_550_000, 6_050_000),
    ] {
        let mut s = template.clone();
        s.copper = vec![r];
        g.copper_graphics.push(s);
    }
    let middle = g.copper_graphics.len() - 2;
    let count =
        |g: &boardproof_ir::DesignGraph| SpatialIndex::build(g).unwrap().verified_ties.len();
    assert_eq!(count(&g), 1);
    let mut other = g.clone();
    other.copper_graphics.reverse();
    assert_eq!(count(&other), 1);
    let mut broken = g.clone();
    broken.copper_graphics[middle].layer = "B.Cu".into();
    assert_eq!(count(&broken), 0);
    broken = g.clone();
    broken.copper_graphics[middle].footprint = None;
    assert_eq!(count(&broken), 0);
    g.copper_graphics.remove(middle);
    assert_eq!(count(&g), 0);
}

#[test]
fn detailed_fill_intersects_all_contours_and_respects_holes() {
    use boardproof_ir::FillState::*;
    let mut g = board(USB);
    let c = P::new(40_000_000, 10_000_000);
    let mut outer = circle_with_error(c, 1_000_000., 50);
    let mut hole = circle_with_error(c, 200_000., 50);
    hole.reverse();
    outer.push(outer[0]);
    hole.push(hole[0]);
    outer.extend(hole);
    outer.push(outer[0]);
    g.zones[0].polygons[0].boundary = outer.clone();
    let inside = rect(c.x + 400_000, c.y + 300_000, c.x + 450_000, c.y + 350_000);
    let outside = rect(c.x + 1_500_000, c.y, c.x + 1_550_000, c.y + 50_000);
    let cutout = rect(c.x, c.y, c.x + 50_000, c.y + 50_000);
    g.copper_graphics[0].net = Some("OTHER".into());
    for rings in [
        vec![vec![], inside.clone()],
        vec![outside.clone(), inside.clone()],
        vec![inside.clone(), outside.clone()],
        vec![cutout.clone()],
    ] {
        let truth = !boolean(std::slice::from_ref(&outer), &rings, Boolean::Intersection)
            .unwrap()
            .is_empty();
        g.copper_graphics[0].copper = rings;
        assert_eq!(
            SpatialIndex::build(&g).unwrap().zone_states,
            [if truth {
                StaleFillDetected
            } else {
                UnverifiedCachedFill
            }]
        );
    }
    let p = g
        .pads
        .iter_mut()
        .find(|p| p.geometry.shape == "custom")
        .unwrap();
    p.net = Some("OTHER".into());
    p.layer_copper.insert("F.Cu".into(), vec![outside, inside]);
    assert_eq!(
        SpatialIndex::build(&g).unwrap().zone_states,
        [StaleFillDetected]
    );
}
