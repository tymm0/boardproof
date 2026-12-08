//! Open steady-state power law and temperature-dependent bulk copper resistance.
//! Area is in square millimeters, length is in nanometers, and current is in amperes.
use std::f64::consts::PI;
const MM2_PER_MIL2: f64 = 0.00064516;
pub(super) const K_VIA: f64 = 0.048;
pub(super) fn trace_area(width: i64, thickness: i64) -> f64 {
    width as f64 * thickness as f64 * 1e-12
}
pub(super) fn barrel_area(drill: i64, plating_um: f64) -> f64 {
    let t = plating_um * 1e-3;
    PI * t * (drill as f64 * 1e-6 + t)
}
pub(super) fn capacity(area: f64, k: f64, rise: f64) -> f64 {
    k * libm::pow(area / MM2_PER_MIL2, 0.725) * libm::pow(rise, 0.44)
}
pub(super) fn rise(area: f64, k: f64, current: f64) -> f64 {
    libm::pow(current / capacity(area, k, 1.0), 1.0 / 0.44)
}
pub(super) fn required_width(current: f64, k: f64, rise: f64, thickness: i64) -> i64 {
    libm::ceil(
        libm::pow(current / (k * libm::pow(rise, 0.44)), 1.0 / 0.725) * MM2_PER_MIL2 * 1e12
            / thickness as f64,
    ) as i64
}
pub(super) fn resistance(length: i64, area: f64, temp_c: f64) -> f64 {
    let rho = boardproof_config::schema::copper_resistivity_ohm_m(temp_c);
    rho * length as f64 * 1e-3 / area
}
pub(super) fn quant(value: f64, scale: f64) -> i64 {
    libm::round(value * scale) as i64
}
pub(super) fn exceeds(value: f64, budget: f64, scale: f64) -> bool {
    quant(value, scale) > quant(budget, scale)
}
pub(super) fn derating(n: usize) -> f64 {
    match n {
        0 | 1 => 1.0,
        2 => 0.90,
        _ => 0.85,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physics_reference_vectors() {
        let a = trace_area(1_000_000, 35_000);
        assert!((a - 0.035).abs() < 1e-12);
        assert!((resistance(100_000_000, a, 20.0) - 0.049257142857).abs() < 1e-12);
        assert!(
            (resistance(100_000_000, a, 120.0) / resistance(100_000_000, a, 20.0) - 1.393).abs()
                < 1e-12
        );
        assert!((barrel_area(300000, 20.0) - 0.02010619298).abs() < 1e-10);
        assert!((rise(MM2_PER_MIL2, 0.048, 0.048) - 1.0).abs() < 1e-12);
        assert!((rise(MM2_PER_MIL2, 0.024, 0.024) - 1.0).abs() < 1e-12);
        let w = required_width(2.0, 0.048, 20.0, 35000);
        assert!(rise(trace_area(w, 35000), 0.048, 2.0) <= 20.0);
        assert!(rise(trace_area(w - 1, 35000), 0.048, 2.0) > 20.0);
    }
    #[test]
    fn thresholds_compare_quantized_units() {
        for (limit, scale) in [(20.0, 100.0), (0.1, 1e6), (100.0, 1000.0), (3.0, 1e6)] {
            assert!(!exceeds(limit - 0.51 / scale, limit, scale));
            assert!(!exceeds(limit, limit, scale));
            assert!(!exceeds(limit + 0.49 / scale, limit, scale));
            assert!(exceeds(limit + 0.51 / scale, limit, scale));
        }
    }
}
