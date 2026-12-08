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
