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
