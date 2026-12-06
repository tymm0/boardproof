use boardproof_ir::{Feature, PointNm as P, SpatialIndex, geometry::contains};
use boardproof_kicad::load_target;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}
#[test]
fn back_footprint_rotation_and_pad_angle_are_independent() {
    let g = load_target(&fixture("rp/rp001_bcu_fp_asymmetric_cutout/back.kicad_pcb")).unwrap();
    let pad = &g.pads[0];
    assert_eq!(pad.center, P::new(8_000_000, 1_000_000));
    assert_eq!(pad.layers, ["B.Cu"]);
    // The pad's saved 210° axis points left and down in local X/Y math.
    // A pure 180° axis would miss this test point.
    assert!(contains(&pad.copper, P::new(7_350_000, 1_375_000)));
    assert!(!contains(&pad.copper, P::new(7_250_000, 1_000_000)));
    let index = SpatialIndex::build(&g).unwrap();
    let point = P::new(6_000_000, 0);
    assert!(
        index
            .query("B.Cu", [point].into_iter())
            .iter()
            .map(|&i| &index.surfaces[i])
            .any(|s| s.feature == Feature::Slot && contains(&s.region, point))
    );
    assert!(
        !index
            .outline_edges(P::new(5_000_000, 0), P::new(8_000_000, 0))
            .is_empty()
    );
}

#[test]
fn project_and_directory_entrypoints_load_the_board_and_fillet_setting() {
    let f = fixture("rp/rp001_external_fillet_not_stale/fillet.kicad_pro");
    let g = load_target(&f).unwrap();
    assert_eq!(g.external_fillets, Some(true));
    assert!(!g.zones.is_empty());
    let dir = fixture("compat/v01_same_board_kicad9_vs_10/kicad10");
    assert_eq!(load_target(&dir).unwrap().metadata.copper_layers, 2);
}
