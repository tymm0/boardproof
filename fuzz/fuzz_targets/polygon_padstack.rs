#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    use boardproof_ir::geometry::{Boolean, boolean};
    let points = boardproof_fuzz::points(data);
    if points.len() >= 6 {
        let (a, b) = points.split_at(points.len() / 2);
        let _ = boolean(&[a.to_vec()], &[b.to_vec()], Boolean::Intersection);
    }
    if let Ok(pad) = std::str::from_utf8(data) {
        boardproof_kicad::fuzzing::board(&format!(
            r#"(kicad_pcb (version 20260206)
        (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
        (footprint "Test:J1" (layer "F.Cu") (at 0 0) (property "Reference" "J1") {pad}))"#
        ));
    }
});
