use crate::ParseError;

fn exponent(text: &str) -> Result<i64, ParseError> {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() {
        return Err(ParseError::InvalidDecimal);
    }
    // A saturated exponent already shifts every significant digit of any
    // addressable input outside the representable nanometer range.
    let mut value = 0_i64;
    for digit in digits.bytes() {
        if !digit.is_ascii_digit() {
            return Err(ParseError::InvalidDecimal);
        }
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(digit - b'0'));
    }
    Ok(if text.starts_with('-') { -value } else { value })
}

/// Convert decimal millimeters (optionally with an exponent) to nanometers.
/// Round to the nearest nanometer, with exact ties away from zero.
pub fn parse_mm_to_nm(input: &str) -> Result<i64, ParseError> {
    let unsigned = input.strip_prefix(['-', '+']).unwrap_or(input);
    let (mantissa, power) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exp)) => (mantissa, exponent(exp)?),
        None => (unsigned, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = whole.bytes().chain(fraction.bytes());
    if mantissa.trim_matches('.').is_empty() || !digits.clone().all(|b| b.is_ascii_digit()) {
        return Err(ParseError::InvalidDecimal);
    }
    let Some(leading_zeroes) = digits.clone().position(|b| b != b'0') else {
        return Ok(0);
    };

    // Count significant places to the left of the nanometer decimal point.
    let places = whole.len() as i128 - leading_zeroes as i128 + i128::from(power) + 6;
    if places < 0 {
        return Ok(0);
    }
    if places > 19 {
        return Err(ParseError::Overflow);
    }
    let mut significant = digits.skip(leading_zeroes).chain(std::iter::repeat(b'0'));
    let mut magnitude = 0_i128;
    for digit in significant.by_ref().take(places as usize) {
        magnitude = magnitude * 10 + i128::from(digit - b'0');
    }
    if significant.next() >= Some(b'5') {
        magnitude += 1;
    }
    let signed = if input.starts_with('-') {
        -magnitude
    } else {
        magnitude
    };
    i64::try_from(signed).map_err(|_| ParseError::Overflow)
}
