#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = boardproof_sexpr::parse(s);
        let _ = boardproof_sexpr::parse_mm_to_nm(s);
    }
});
