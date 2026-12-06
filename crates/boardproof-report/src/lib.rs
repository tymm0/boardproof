//! Deterministic report renderers (`boardproof.report.v1` JSON, Terminal, SARIF 2.1.0, Markdown, HTML/SVG).
//!
//! Wall-clock timestamps and execution durations are strictly excluded from all report formats
//! to guarantee bit-for-bit reproducibility across platforms and thread counts.

use std::collections::BTreeMap;

use boardproof_ir::ProjectMetadata;
use boardproof_rules::{Diagnostic, Severity, sort_diagnostics};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Version identifier for the machine-readable JSON report schema.
pub const REPORT_SCHEMA_V1: &str = "boardproof.report.v1";

/// Required engineering verification disclaimer included in all reports.
pub const ENGINEERING_DISCLAIMER: &str = "BoardProof is a deterministic engineering verification aid. It helps surface common electrical, thermal, return-path, and manufacturing hazards early, but does not guarantee regulatory compliance or replace qualified engineering review and accredited lab testing (UL, IEC, FCC, CE).";

/// Core engine identifiers tracked in [`SummaryCounts::by_engine`].
pub const CORE_ENGINE_IDS: [&str; 4] = ["dfm", "ee", "rp", "thm"];

/// Errors returned while serializing reports.
#[derive(Debug, Error)]
pub enum ReportError {
    /// JSON serialization failure.
    #[error("failed to serialize JSON report: {0}")]
    Json(#[from] serde_json::Error),
}

/// Overall verification pass/fail status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// Zero unwaived diagnostics met or exceeded the active `--fail-on` threshold.
    Pass,
    /// One or more unwaived diagnostics met or exceeded the active `--fail-on` threshold.
    Fail,
}

/// Tool metadata embedded in `boardproof.report.v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInfo {
    /// Executable/project name.
    pub name: String,
    /// Semver version string.
    pub version: String,
    /// Distribution identifier.
    pub edition: String,
    /// SPDX license identifier.
    pub license: String,
}

impl Default for ToolInfo {
    fn default() -> Self {
        Self {
            name: "boardproof".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            edition: "free-foss".to_owned(),
            license: "Apache-2.0".to_owned(),
        }
    }
}

/// Project metadata block serialized inside `boardproof.report.v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    /// POSIX-normalized entry file path.
    pub entry: String,
    /// Detected KiCad version (`"8"`, `"9"`, `"10"`, or `"unknown"`).
    pub kicad_version_detected: String,
    /// Evaluated design variant name.
    pub variant: String,
    /// Authoritative copper layer count.
    pub copper_layers: u8,
    /// Active fabricator profiles evaluated.
    pub fab_profiles: Vec<String>,
    /// True when stackup copper thickness was inferred.
    pub stackup_inferred: bool,
    /// Unfilled copper zones detected.
    pub unfilled_zones: Vec<String>,
    /// Stale copper zones detected.
    pub stale_zones: Vec<String>,
    /// True when cached zone fills could not be independently re-filled.
    pub zone_fills_cached_unverified: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub zone_fill_states: BTreeMap<String, BTreeMap<String, boardproof_ir::FillState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_path_skip_reason: Option<String>,
}

impl ProjectSummary {
    /// Build a [`ProjectSummary`] from IR [`ProjectMetadata`] and active fab profiles.
    #[must_use]
    pub fn from_metadata(meta: &ProjectMetadata, fab_profiles: Vec<String>) -> Self {
        Self {
            entry: meta.entry.clone(),
            kicad_version_detected: meta.kicad_version_detected.clone(),
            variant: meta.variant.clone(),
            copper_layers: meta.copper_layers,
            fab_profiles,
            stackup_inferred: meta.stackup_inferred,
            unfilled_zones: meta.unfilled_zones.clone(),
            stale_zones: meta.stale_zones.clone(),
            zone_fills_cached_unverified: meta.zone_fills_cached_unverified,
            zone_fill_states: meta.zone_fill_states.clone(),
            return_path_skip_reason: (meta.copper_layers > 2).then(|| {
                format!(
                    "Two-layer return-path analysis skipped on a {}-copper-layer board.",
                    meta.copper_layers
                )
            }),
        }
    }
}

/// Per-engine diagnostic counts for unwaived findings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineCounts {
    /// Count of active `error` diagnostics.
    pub errors: usize,
    /// Count of active `warning` diagnostics.
    pub warnings: usize,
    /// Count of active `info` diagnostics.
    pub info: usize,
}

/// Top-level diagnostic summary counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryCounts {
    /// Overall pass/fail status.
    pub status: RunStatus,
    /// Count of unwaived `error` diagnostics.
    pub errors: usize,
    /// Count of unwaived `warning` diagnostics.
    pub warnings: usize,
    /// Count of unwaived `info` diagnostics.
    pub info: usize,
    /// Count of waived diagnostics.
    pub waived: usize,
    /// Per-engine unwaived diagnostic breakdown in deterministic key order.
    pub by_engine: BTreeMap<String, EngineCounts>,
}

/// Complete `boardproof.report.v1` JSON report payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportV1 {
    /// Schema identifier (`"boardproof.report.v1"`).
    pub schema: String,
    /// Tool version and license metadata.
    pub tool: ToolInfo,
    /// Project metadata summary.
    pub project: ProjectSummary,
    /// Aggregated counts and pass/fail status.
    pub summary: SummaryCounts,
    /// Canonically sorted unwaived diagnostics.
    pub diagnostics: Vec<Diagnostic>,
    /// Canonically sorted waived diagnostics.
    pub waived_diagnostics: Vec<Diagnostic>,
    /// Required engineering verification disclaimer.
    pub disclaimer: String,
}

/// Minimum diagnostic severity threshold that triggers [`RunStatus::Fail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailThreshold {
    /// Fail on `error` diagnostics.
    Error,
    /// Fail on `error` or `warning` diagnostics.
    Warning,
    /// Fail on `error`, `warning`, or `info` diagnostics.
    Info,
    /// Never fail based on diagnostic severities.
    None,
}

impl FailThreshold {
    /// Returns true if an unwaived diagnostic of `severity` triggers failure.
    #[must_use]
    pub const fn matches(self, severity: Severity) -> bool {
        match self {
            Self::Error => matches!(severity, Severity::Error),
            Self::Warning => matches!(severity, Severity::Error | Severity::Warning),
            Self::Info => true,
            Self::None => false,
        }
    }
}

/// Construct a deterministic [`ReportV1`] from raw diagnostics and project metadata.
#[must_use]
pub fn build_report_v1(
    project: ProjectSummary,
    mut all_diagnostics: Vec<Diagnostic>,
    fail_on: FailThreshold,
) -> ReportV1 {
    sort_diagnostics(&mut all_diagnostics);

    let mut diagnostics = Vec::new();
    let mut waived_diagnostics = Vec::new();
    let mut by_engine: BTreeMap<String, EngineCounts> = CORE_ENGINE_IDS
        .iter()
        .map(|id| ((*id).to_owned(), EngineCounts::default()))
        .collect();

    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut info = 0usize;
    let mut failed = false;

    for diag in all_diagnostics {
        if diag.waiver.is_some() {
            waived_diagnostics.push(diag);
            continue;
        }

        if fail_on.matches(diag.severity) {
            failed = true;
        }

        let entry = by_engine.entry(diag.engine.clone()).or_default();
        match diag.severity {
            Severity::Error => {
                errors += 1;
                entry.errors += 1;
            }
            Severity::Warning => {
                warnings += 1;
                entry.warnings += 1;
            }
            Severity::Info => {
                info += 1;
                entry.info += 1;
            }
        }

        diagnostics.push(diag);
    }

    let summary = SummaryCounts {
        status: if failed {
            RunStatus::Fail
        } else {
            RunStatus::Pass
        },
        errors,
        warnings,
        info,
        waived: waived_diagnostics.len(),
        by_engine,
    };

    ReportV1 {
        schema: REPORT_SCHEMA_V1.to_owned(),
        tool: ToolInfo::default(),
        project,
        summary,
        diagnostics,
        waived_diagnostics,
        disclaimer: ENGINEERING_DISCLAIMER.to_owned(),
    }
}

/// Serialize a [`ReportV1`] into deterministic, pretty-printed JSON.
pub fn render_json(report: &ReportV1) -> Result<String, ReportError> {
    let mut out = serde_json::to_string_pretty(report)?;
    out.push('\n');
    Ok(out)
}

/// Render a minimal deterministic terminal summary (expanded in Phase 3).
#[must_use]
pub fn render_terminal_stub(report: &ReportV1) -> String {
    let mut out = String::new();
    use std::fmt::Write as _;
    let _ = writeln!(
        out,
        "BoardProof v{} — {} (KiCad {} | {}L)",
        report.tool.version,
        report.project.entry,
        report.project.kicad_version_detected,
        report.project.copper_layers
    );

    if let Some(reason) = &report.project.return_path_skip_reason {
        let _ = writeln!(out, "{reason}");
    }
    for diag in &report.diagnostics {
        let level = match diag.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        let _ = writeln!(out, "{level}[{}]: {}", diag.rule_id, diag.title);
    }

    let _ = writeln!(
        out,
        "Summary: {} errors, {} warnings, {} info ({} waived)",
        report.summary.errors, report.summary.warnings, report.summary.info, report.summary.waived
    );
    let _ = writeln!(
        out,
        "Note: Engineering verification aid; does not replace qualified review or certified lab testing."
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_report_is_deterministic_and_matches_schema_v1() {
        let meta = ProjectMetadata {
            entry: "hardware/sample.kicad_pcb".to_owned(),
            kicad_version_detected: "9".to_owned(),
            variant: "default".to_owned(),
            copper_layers: 2,
            ..ProjectMetadata::default()
        };
        let project = ProjectSummary::from_metadata(&meta, Vec::new());
        let report = build_report_v1(project, Vec::new(), FailThreshold::Error);

        let json_a = render_json(&report).expect("serialize report a");
        let json_b = render_json(&report).expect("serialize report b");
        assert_eq!(json_a, json_b);

        let parsed: serde_json::Value = serde_json::from_str(&json_a).expect("valid json");
        assert_eq!(parsed["schema"], REPORT_SCHEMA_V1);
        assert_eq!(parsed["summary"]["status"], "pass");
        assert_eq!(parsed["project"]["entry"], "hardware/sample.kicad_pcb");
        assert!(parsed.get("timestamp").is_none());
        assert!(parsed.get("duration_ms").is_none());
    }
}
