use crate::ParseError;

/// Convert signed decimal millimeters to exact integer nanometers. Extra
/// fractional zeroes are harmless. Nonzero sub-nanometer digits are errors.
pub fn parse_mm_to_nm(input: &str) -> Result<i64, ParseError> {
    let digits = input.strip_prefix(['-', '+']).unwrap_or(input);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|d| d.is_ascii_digit())
    {
        return Err(ParseError::InvalidDecimal);
    }
    if fraction.bytes().skip(6).any(|b| b != b'0') {
        return Err(ParseError::SubNanometer);
    }
    // Accumulate negatively so i64::MIN is representable throughout.
    let mut value = 0_i64;
    let fractional_digits = fraction.bytes().chain(std::iter::repeat(b'0')).take(6);
    for digit in whole.bytes().chain(fractional_digits) {
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_sub(i64::from(digit - b'0')))
            .ok_or(ParseError::Overflow)?;
    }
    if input.starts_with('-') {
        Ok(value)
    } else {
        value.checked_neg().ok_or(ParseError::Overflow)
    }
}
