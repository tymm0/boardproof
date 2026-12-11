//! Profile the production ingestion path on checked-in, real projects.
use boardproof_kicad::load_target;
use criterion::{Criterion, criterion_group, criterion_main};
use std::{hint::black_box, path::Path};

fn ingestion(c: &mut Criterion) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/smoke");
    for path in [
        "plant133/Plant1337.kicad_pro",
        "asynchronous_spdif_mixer/MIxer_SPDIF_V1.0.kicad_pro",
    ] {
        let entry = root.join(path);
        c.bench_function(&format!("ingestion/{path}"), |b| {
            b.iter(|| {
                let mut graph = load_target(black_box(&entry)).unwrap();
                let index = boardproof_ir::SpatialIndex::build(&graph).unwrap();
                index.update_zone_metadata(&mut graph);
                black_box((graph, index))
            });
        });
    }
}

criterion_group!(benches, ingestion);
criterion_main!(benches);
