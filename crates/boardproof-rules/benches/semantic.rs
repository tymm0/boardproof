use boardproof_config::EffectiveConfig;
use boardproof_ir::{DesignGraph, PointNm, SpatialIndex};
use boardproof_rules::{AnalysisContext, RunMetadata, SemanticEngine, VerificationEngine};
use criterion::{Criterion, criterion_group, criterion_main};
use std::{hint::black_box, path::Path};

/// Place 112 ICs and 112 bypass capacitors on a continuous rail. Every supply
/// pad has one nearby capacitor. Index construction is outside the timed loop.
fn rail() -> DesignGraph {
    let base = boardproof_kicad::load_target(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/ee/ee002_two_via_failure/main.kicad_sch"),
    )
    .unwrap();
    let mut g = base.clone();
    g.components.clear();
    g.footprints.clear();
    g.pads.clear();
    g.tracks.clear();
    g.vias.clear();
    for i in 0..112 {
        for (reference, offset) in [("U1", 0), ("C1", 2_000_000)] {
            let mut part = base
                .components
                .iter()
                .find(|c| c.reference == reference)
                .unwrap()
                .clone();
            let old = part.footprint.unwrap();
            let mut fp = base.footprints[old].clone();
            part.reference = format!("{}{i}", &reference[..1]);
            fp.reference.clone_from(&part.reference);
            part.footprint = Some(g.footprints.len());
            let mut pad = base
                .pads
                .iter()
                .find(|p| p.footprint == old && p.number == "1")
                .unwrap()
                .clone();
            let at = PointNm::new(i * 10_000_000 + offset, 0);
            let dx = at.x - pad.center.x;
            let dy = at.y - pad.center.y;
            for region in std::iter::once(&mut pad.copper).chain(pad.layer_copper.values_mut()) {
                for p in region.iter_mut().flatten() {
                    p.x += dx;
                    p.y += dy;
                }
            }
            pad.footprint = g.footprints.len();
            pad.center = at;
            g.pads.push(pad);
            g.footprints.push(fp);
            g.components.push(part);
        }
        if i < 111 {
            let mut track = base.tracks[0].clone();
            track.start = PointNm::new(i * 10_000_000, 0);
            track.end = PointNm::new((i + 1) * 10_000_000, 0);
            g.tracks.push(track);
        }
    }
    let mut last = base.tracks[0].clone();
    last.start = PointNm::new(1_110_000_000, 0);
    last.end = PointNm::new(1_112_000_000, 0);
    g.tracks.push(last);
    g
}
fn placement(c: &mut Criterion) {
    let mut graph = rail();
    let spatial = SpatialIndex::build(&graph).unwrap();
    let mut config = EffectiveConfig::default_v1();
    for n in (1..=12).filter(|&n| n != 2) {
        config.force_disabled_rules.insert(format!("EE-{n:03}"));
    }
    let run = RunMetadata::default();
    let ctx = AnalysisContext {
        graph: &graph,
        spatial: &spatial,
        config: &config,
        run: &run,
    };
    assert!(SemanticEngine.run(&ctx).is_empty());
    c.bench_function("decoupling_224_supply_pads_112_caps", |b| {
        b.iter(|| black_box(SemanticEngine.run(black_box(&ctx))))
    });
    graph.components.last_mut().unwrap().fitted = false;
    let broken = AnalysisContext {
        graph: &graph,
        spatial: &spatial,
        config: &config,
        run: &run,
    };
    assert_eq!(SemanticEngine.run(&broken).len(), 1);
}
criterion_group! {name=benches;config=Criterion::default().output_directory(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/criterion"));targets=placement}
criterion_main!(benches);
