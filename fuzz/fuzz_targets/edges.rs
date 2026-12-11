#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut outline = boardproof_ir::BoardOutline::default();
    for pair in boardproof_fuzz::points(data).chunks_exact(2) {
        outline.open_edges.push(pair.to_vec());
    }
    boardproof_kicad::fuzzing::edges(&mut outline);
});
