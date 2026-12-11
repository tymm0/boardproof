use boardproof_ir::PointNm;

/// Bound individual cases, not the number of independent executions.
pub fn points(bytes: &[u8]) -> Vec<PointNm> {
    bytes
        .chunks_exact(4)
        .take(48)
        .map(|p| {
            let scaled = |a, b| i64::from(i16::from_le_bytes([a, b])) * 1_000;
            PointNm::new(scaled(p[0], p[1]), scaled(p[2], p[3]))
        })
        .collect()
}
