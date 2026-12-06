use boardproof_ir::{MAX_ARC_CHORD_ERR_NM, PointNm as P, geometry::*};
use proptest::prelude::*;

proptest! {
    #[test]
    fn arc_monotonically_follows_both_half_circles(r in 1_000_i64..250_000_000,sign in prop_oneof![Just(-1_i64),Just(1_i64)]) {
        let (a,m,b)=(P::new(r,0),P::new(0,sign*r),P::new(-r,0));
        let line=arc(a,m,b).unwrap();
        prop_assert_eq!(line[0],a);
        prop_assert_eq!(line.last(),Some(&b));
        prop_assert!(line.contains(&m));
        for segment in line.windows(2) {
            prop_assert!(segment[0].x>=segment[1].x);
            let x=(segment[0].x+segment[1].x) as f64/2.0;
            let y=(segment[0].y+segment[1].y) as f64/2.0;
            prop_assert!(r as f64-libm::hypot(x,y)<=MAX_ARC_CHORD_ERR_NM as f64);
        }
    }
}

#[test]
fn chord_clipping_preserves_holes_and_boundary_contact() {
    let square = |lo, hi| {
        vec![
            P::new(lo, lo),
            P::new(lo, hi),
            P::new(hi, hi),
            P::new(hi, lo),
        ]
    };
    let rings = vec![square(0, 100), square(25, 75)];
    let mid = intervals(P::new(0, 50), P::new(100, 50), &rings);
    assert_eq!(mid, vec![(0.0, 0.25), (0.75, 1.0)]);
    assert_eq!(
        intervals(P::new(0, 0), P::new(100, 0), &rings),
        vec![(0.0, 1.0)]
    );
    assert!(intervals(P::new(-10, 10), P::new(10, -10), &rings).is_empty());
    let one_nm = vec![vec![
        P::new(0, 0),
        P::new(1, 0),
        P::new(1, 10),
        P::new(0, 10),
    ]];
    assert_eq!(
        intervals(P::new(-1, 5), P::new(3, 5), &one_nm),
        vec![(0.25, 0.5)]
    );
}
#[test]
fn booleans_preserve_nm_when_board_origin_is_far_from_zero() {
    let origin = 10_000_000_000_i64;
    let ring = vec![
        P::new(origin, origin),
        P::new(origin + 100, origin),
        P::new(origin + 100, origin + 100),
        P::new(origin, origin + 100),
    ];
    let areas = boolean(&[ring], &[], Boolean::Normalize).unwrap();
    assert_eq!(areas.len(), 1);
    assert!(contains(&areas[0], P::new(origin + 1, origin + 1)));
    assert!(!contains(&areas[0], P::new(origin - 1, origin + 1)));
}
