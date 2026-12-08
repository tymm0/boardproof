//! Auditable waiver validation, strict ISO-8601 date comparison, and deterministic matching.

use std::fmt;

use crate::schema::WaiverRule;

/// Minimum required length (in Unicode scalar values, trimmed) for a waiver justification.
pub const MIN_WAIVER_REASON_LEN: usize = 8;

/// Strict Gregorian calendar date (`YYYY-MM-DD`) used for deterministic waiver expiration checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IsoDate {
    /// Four-digit year (e.g. `2027`).
    pub year: u16,
    /// Month in `1..=12`.
    pub month: u8,
    /// Day of month in `1..=31`.
    pub day: u8,
}

impl IsoDate {
    /// Parse a strict `YYYY-MM-DD` ISO-8601 calendar date.
    pub fn parse(input: &str) -> Result<Self, String> {
        let bytes = input.as_bytes();
        if bytes.len() != 10
            || !bytes.iter().enumerate().all(|(i, b)| {
                if matches!(i, 4 | 7) {
                    *b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
        {
            return Err(format!(
                "invalid ISO-8601 date `{input}` (expected YYYY-MM-DD)"
            ));
        }
        let year: u16 = input[0..4]
            .parse()
            .map_err(|_| format!("invalid year in ISO-8601 date `{input}`"))?;
        let month: u8 = input[5..7]
            .parse()
            .map_err(|_| format!("invalid month in ISO-8601 date `{input}`"))?;
        let day: u8 = input[8..10]
            .parse()
            .map_err(|_| format!("invalid day in ISO-8601 date `{input}`"))?;

        if !(1..=12).contains(&month) {
            return Err(format!(
                "month out of range in ISO-8601 date `{input}` (expected 01..=12)"
            ));
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return Err(format!(
                "day out of range in ISO-8601 date `{input}` ({year:04}-{month:02} has {max_day} days)"
            ));
        }
        Ok(Self { year, month, day })
    }

    /// Convert a Unix epoch timestamp (days since 1970-01-01, UTC) to [`IsoDate`]
    /// using Howard Hinnant's exact civil-from-days algorithm.
    #[must_use]
    pub const fn from_unix_days(days_since_epoch: i64) -> Self {
        let z = days_since_epoch + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = if m <= 2 { y + 1 } else { y };
        Self {
            year: year as u16,
            month: m as u8,
            day: d as u8,
        }
    }
}

impl fmt::Display for IsoDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

const fn is_leap_year(year: u16) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

const fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Diagnostic fields inspected by [`WaiverMatcher`].
#[derive(Debug, Clone, Copy)]
pub struct WaiverMatchInput<'a> {
    /// Permanent rule ID (e.g. `"EE-002"`).
    pub rule_id: &'a str,
    /// Involved reference designators on the diagnostic.
    pub refs: &'a [String],
    /// Involved net names on the diagnostic.
    pub nets: &'a [String],
    /// Deterministic 16-hex-char fingerprint of the diagnostic.
    pub fingerprint: &'a str,
    /// Layer name or schematic sheet scope (`location.scope`).
    pub scope: &'a str,
    /// Active analyzed KiCad 10 variant name (defaults to `"default"`).
    pub variant: &'a str,
}

/// A compiled waiver entry tracked during matching for unused/expired auditing.
#[derive(Debug, Clone)]
struct CompiledWaiver {
    index: usize,
    rule: WaiverRule,
    expires_date: Option<IsoDate>,
    expired: bool,
    matched_count: usize,
}

/// Information about a matched waiver rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedWaiver {
    /// 0-based index of the `[[waivers]]` entry in `boardproof.toml`.
    pub index: usize,
    /// Required human-authored justification.
    pub reason: String,
    /// Optional author identifier.
    pub author: Option<String>,
    /// Optional ISO-8601 expiration date string.
    pub expires: Option<String>,
}

/// Summary of an expired waiver encountered during evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiredWaiverInfo {
    /// 0-based index of the `[[waivers]]` entry in `boardproof.toml`.
    pub index: usize,
    /// Rule selector string from `[[waivers]]`.
    pub rule: String,
    /// Expiration date string (`YYYY-MM-DD`).
    pub expires: String,
    /// Effective date against which expiration was checked.
    pub as_of: String,
    /// Human-authored reason on the expired waiver.
    pub reason: String,
}

/// Summary of an unused active waiver when `--strict-waivers` is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedWaiverInfo {
    /// 0-based index of the `[[waivers]]` entry in `boardproof.toml`.
    pub index: usize,
    /// Rule selector string from `[[waivers]]`.
    pub rule: String,
    /// Human-authored reason on the unused waiver.
    pub reason: String,
}

/// Deterministic matcher for `boardproof.toml` `[[waivers]]` entries.
#[derive(Debug, Clone)]
pub struct WaiverMatcher {
    entries: Vec<CompiledWaiver>,
    as_of: Option<IsoDate>,
}

impl WaiverMatcher {
    /// Build a [`WaiverMatcher`] from validated [`WaiverRule`]s and an optional effective date.
    ///
    /// A waiver with `expires` is considered expired when `as_of > expires`.
    #[must_use]
    pub fn new(waivers: &[WaiverRule], as_of: Option<IsoDate>) -> Self {
        let entries = waivers
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                let expires_date = rule.expires.as_deref().and_then(|s| IsoDate::parse(s).ok());
                let expired = match (expires_date, as_of) {
                    (Some(exp), Some(today)) => today > exp,
                    _ => false,
                };
                CompiledWaiver {
                    index,
                    rule: rule.clone(),
                    expires_date,
                    expired,
                    matched_count: 0,
                }
            })
            .collect();
        Self { entries, as_of }
    }

    /// Match a diagnostic against the configured waivers (first non-expired match wins).
    pub fn find_match(&mut self, input: &WaiverMatchInput<'_>) -> Option<MatchedWaiver> {
        for entry in &mut self.entries {
            if entry.expired {
                continue;
            }
            if waiver_matches(&entry.rule, input) {
                entry.matched_count += 1;
                return Some(MatchedWaiver {
                    index: entry.index,
                    reason: entry.rule.reason.clone(),
                    author: entry.rule.author.clone(),
                    expires: entry.rule.expires.clone(),
                });
            }
        }
        None
    }

    /// Return all expired waivers in declaration order.
    #[must_use]
    pub fn expired_waivers(&self) -> Vec<ExpiredWaiverInfo> {
        let Some(as_of) = self.as_of else {
            return Vec::new();
        };
        self.entries
            .iter()
            .filter(|e| e.expired)
            .map(|e| ExpiredWaiverInfo {
                index: e.index,
                rule: e.rule.rule.clone(),
                expires: e
                    .expires_date
                    .map(|d| d.to_string())
                    .or_else(|| e.rule.expires.clone())
                    .unwrap_or_default(),
                as_of: as_of.to_string(),
                reason: e.rule.reason.clone(),
            })
            .collect()
    }

    /// Return all non-expired waivers that matched zero diagnostics in declaration order.
    #[must_use]
    pub fn unused_waivers(&self) -> Vec<UnusedWaiverInfo> {
        self.entries
            .iter()
            .filter(|e| !e.expired && e.matched_count == 0)
            .map(|e| UnusedWaiverInfo {
                index: e.index,
                rule: e.rule.rule.clone(),
                reason: e.rule.reason.clone(),
            })
            .collect()
    }
}

/// Evaluate whether a single [`WaiverRule`] matches `input` (ignoring expiration).
#[must_use]
pub fn waiver_matches(waiver: &WaiverRule, input: &WaiverMatchInput<'_>) -> bool {
    if !rule_pattern_matches(&waiver.rule, input.rule_id) {
        return false;
    }

    // `refs`: every ref listed in waiver.refs must appear in diagnostic.refs.
    if !waiver.refs.is_empty()
        && !waiver
            .refs
            .iter()
            .all(|required| input.refs.iter().any(|r| r == required))
    {
        return false;
    }

    // `nets`: at least one net listed in waiver.nets must appear in diagnostic.nets.
    if !waiver.nets.is_empty()
        && !waiver
            .nets
            .iter()
            .any(|candidate| input.nets.iter().any(|n| n == candidate))
    {
        return false;
    }

    // `fingerprint`: exact match.
    if waiver
        .fingerprint
        .as_deref()
        .is_some_and(|fp| fp != input.fingerprint)
    {
        return false;
    }

    // `layer`: exact match against location.scope.
    if waiver
        .layer
        .as_deref()
        .is_some_and(|layer| layer != input.scope)
    {
        return false;
    }

    // `variants`: if specified, active variant must appear in waiver.variants.
    if waiver
        .variants
        .as_deref()
        .is_some_and(|variants| !variants.iter().any(|v| v == input.variant))
    {
        return false;
    }

    true
}

/// Match an exact Rule ID or prefix wildcard (e.g. `"DFM-*"`, `"*"`).
#[must_use]
pub fn rule_pattern_matches(pattern: &str, rule_id: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        rule_id.starts_with(prefix)
    } else {
        pattern == rule_id
    }
}
