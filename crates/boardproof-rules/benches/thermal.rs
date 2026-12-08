use boardproof_config::EffectiveConfig;
use boardproof_ir::{PointNm as P, SpatialIndex, geometry::place};
use boardproof_rules::{AnalysisContext, RunMetadata, ThermalEngine, VerificationEngine};
use criterion::{Criterion, criterion_group, criterion_main};
use std::{hint::black_box, path::Path};

fn diameter(c: &mut Criterion) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/thm/thm002_landmark_straddle_refine/board.kicad_pcb");
    let mut g = boardproof_kicad::load_target(&path).unwrap();
    let base = g.pads[0].clone();
    let footprint = g.footprints[0].clone();
    let track = g.tracks[0].clone();
    g.footprints.clear();
    g.pads.clear();
    g.tracks.clear();
    let side = 56;
    let points: Vec<_> = (0..4 * side)
        .map(|i| {
            let n = i % side;
            let (x, y) = match i / side {
                0 => (n, 0),
                1 => (side, n),
                2 => (side - n, side),
                _ => (0, side - n),
            };
            P::new(x * 1_000_000, y * 1_000_000)
        })
        .collect();
    for (i, (&a, &b)) in points.iter().zip(points.iter().cycle().skip(1)).enumerate() {
        let mut pad = base.clone();
        pad.footprint = i;
        pad.center = a;
        for p in pad.copper.iter_mut().flatten() {
            *p = place(*p, a, 0.0)
        }
        g.pads.push(pad);
        let mut fp = footprint.clone();
        fp.reference = format!("U{i}");
        g.footprints.push(fp);
        let mut t = track.clone();
        t.start = a;
        t.end = b;
        g.tracks.push(t);
    }
    let spatial = SpatialIndex::build(&g).unwrap();
    let mut cfg = EffectiveConfig::default_v1();
    cfg.thermal.max_ir_drop_mv = 115.0;
    for id in ["THM-001", "THM-003", "THM-004", "THM-005"] {
        cfg.force_disabled_rules.insert(id.into());
    }
    let run = RunMetadata::default();
    let ctx = AnalysisContext {
        graph: &g,
        spatial: &spatial,
        config: &cfg,
        run: &run,
    };
    assert!(
        ThermalEngine
            .run(&ctx)
            .iter()
            .any(|d| d.subtype == "indeterminate_diameter_estimate")
    );
    c.bench_function("ambiguous_rail_diameter_224_pads", |b| {
        b.iter(|| black_box(ThermalEngine.run(black_box(&ctx))))
    });
}
criterion_group! {name=benches;config=Criterion::default().output_directory(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/criterion"));targets=diameter}
criterion_main!(benches);
