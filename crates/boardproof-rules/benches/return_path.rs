use boardproof_config::EffectiveConfig;
use boardproof_ir::{PointNm, SpatialIndex};
use boardproof_rules::{AnalysisContext, ReturnPathEngine, RunMetadata, VerificationEngine};
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use std::{hint::black_box, path::Path};

fn bounded_visibility(c: &mut Criterion) {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/rp/rp002_long_slot_detour/board.kicad_pcb");
    let mut group = c.benchmark_group("bounded_visibility");
    for teeth in [256, 1024, 4096] {
        let mut g = boardproof_kicad::load_target(&project).unwrap();
        // Keep the crossing and its local geometry fixed while increasing the
        // number of actual, non-collinear vertices on the distant pour boundary.
        let ring = &mut g.zones[0].polygons[0].boundary;
        let first = ring[0];
        let last = *ring.last().unwrap();
        assert_eq!(first.y, last.y);
        for i in 1..teeth {
            ring.push(PointNm::new(
                last.x + (first.x - last.x) * i / teeth,
                last.y + (i % 2) * 10_000,
            ));
        }
        let spatial = SpatialIndex::build(&g).unwrap();
        assert!(
            spatial
                .surfaces
                .iter()
                .any(|s| s.feature == boardproof_ir::Feature::Island
                    && s.region.iter().map(Vec::len).sum::<usize>() >= teeth as usize)
        );
        let config = EffectiveConfig::default_v1();
        let run = RunMetadata::default();
        let ctx = AnalysisContext {
            graph: &g,
            spatial: &spatial,
            config: &config,
            run: &run,
        };
        assert!(
            ReturnPathEngine
                .run(&ctx)
                .iter()
                .any(|d| d.rule_id == "RP-002" && d.subtype == "exact")
        );
        group.bench_function(BenchmarkId::from_parameter(teeth), |b| {
            b.iter(|| black_box(ReturnPathEngine.run(black_box(&ctx))))
        });
    }
    group.finish();
}
criterion_group! {
    name = benches;
    config = Criterion::default().output_directory(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/criterion"));
    targets = bounded_visibility
}
criterion_main!(benches);
