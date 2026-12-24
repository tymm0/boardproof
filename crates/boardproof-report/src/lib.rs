//! Deterministic report renderers (`boardproof.report.v1` JSON, Terminal, SARIF 2.1.0, Markdown, HTML/SVG).
//!
//! Wall-clock timestamps and execution durations are strictly excluded from all report formats
//! to guarantee bit-for-bit reproducibility across platforms and thread counts.

pub mod html;
pub mod markdown;
pub mod sarif;
pub mod svg;
pub mod terminal;

use std::collections::{BTreeMap, BTreeSet};

use boardproof_ir::{DesignGraph, ProjectMetadata};
use boardproof_rules::{Diagnostic, RuleDescriptor, Severity, find_rule_catalog, sort_diagnostics};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use html::{
    HtmlReportOptions, VIEWER_JS, render_html, render_html_stub, render_html_with_index,
};
pub use markdown::{MarkdownOptions, render_markdown, render_markdown_with_options};
pub use sarif::{SarifOptions, render_sarif, render_sarif_with_options};
pub use svg::{DiagFocus, LayerToggle, SvgBoard, render_board_svg};
pub use terminal::{TerminalOptions, render_terminal};

/// Version identifier for the machine-readable JSON report schema.
pub const REPORT_SCHEMA_V1: &str = "boardproof.report.v1";

/// Required engineering verification disclaimer included in all reports.
pub const ENGINEERING_DISCLAIMER: &str = "BoardProof is a deterministic engineering verification aid. It helps surface common electrical, thermal, return-path, and manufacturing hazards early, but does not guarantee regulatory compliance or replace qualified engineering review and accredited lab testing (UL, IEC, FCC, CE).";

/// Core engine identifiers tracked in [`SummaryCounts::by_engine`].
pub const CORE_ENGINE_IDS: [&str; 4] = ["dfm", "ee", "rp", "thm"];

/// Core engine identifiers in canonical UI filter order.
pub const CORE_FILTER_ENGINE_ORDER: [&str; 4] = ["ee", "dfm", "thm", "rp"];

/// Resolve a human-facing display title for a [`ToolInfo`] record, preserving `"BoardProof"`
/// casing for the default `"boardproof"` binary name.
#[must_use]
pub fn display_name_for_tool(tool: &ToolInfo) -> &str {
    if tool.name == "boardproof" {
        "BoardProof"
    } else {
        tool.name.as_str()
    }
}

/// Derive the deterministic, ordered list of filterable engine IDs for UI controls
/// (HTML sidebar and native editor), strictly excluding reserved `"all"` and `"config"` buckets.
#[must_use]
pub fn filterable_engines(report: &ReportV1, preferred_order: &[String]) -> Vec<String> {
    let is_filterable = |id: &str| !matches!(id, "all" | "config");
    if !preferred_order.is_empty() {
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(preferred_order.len());
        for id in preferred_order {
            if is_filterable(id) && seen.insert(id.as_str()) {
                out.push(id.clone());
            }
        }
        return out;
    }

    let source_ids: BTreeSet<&str> = if !report.project.engine_coverage.is_empty() {
        report
            .project
            .engine_coverage
            .keys()
            .map(String::as_str)
            .filter(|id| is_filterable(id))
            .collect()
    } else {
        report
            .summary
            .by_engine
            .keys()
            .map(String::as_str)
            .filter(|id| is_filterable(id))
            .collect()
    };

    let mut out = Vec::with_capacity(source_ids.len());
    for core_id in CORE_FILTER_ENGINE_ORDER {
        if source_ids.contains(core_id) {
            out.push(core_id.to_owned());
        }
    }
    for id in source_ids {
        if !CORE_FILTER_ENGINE_ORDER.contains(&id) {
            out.push(id.to_owned());
        }
    }
    out
}

/// Parsed board item counts displayed in human-readable terminal summaries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BoardStats {
    /// Count of distinct footprint identifiers (approximated from pads/components).
    pub footprints: usize,
    /// Count of copper track segments.
    pub tracks: usize,
    /// Count of vias.
    pub vias: usize,
    /// Count of copper zones.
    pub zones: usize,
}

impl BoardStats {
    /// Extract deterministic summary counts from a [`DesignGraph`].
    #[must_use]
    pub fn from_graph(graph: &DesignGraph) -> Self {
        Self {
            footprints: graph.footprints.len(),
            tracks: graph.tracks.len(),
            vias: graph.vias.len(),
            zones: graph.zones.len(),
        }
    }
}

/// Errors returned while serializing reports.
#[derive(Debug, Error)]
pub enum ReportError {
    /// SARIF results must identify a reporting descriptor.
    #[error("missing reporting descriptor for {0}")]
    MissingRule(String),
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

/// Coverage of the enabled analysis rules, independent of diagnostic counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineCoverage {
    Disabled,
    Skipped,
    Partial,
    Executed,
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
    /// Manufacturer selected for automatic profile matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silkscreen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fab_note: Option<String>,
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skipped_rules: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub engine_coverage: BTreeMap<String, EngineCoverage>,
}

impl ProjectSummary {
    /// Call after recording rules skipped for missing inputs or unsupported profiles.
    pub fn record_engine_coverage(&mut self, enabled: &[RuleDescriptor]) {
        let meta: BTreeSet<&str> = enabled
            .iter()
            .filter(|rule| find_rule_catalog(rule.id).is_some_and(|entry| entry.is_meta()))
            .map(|rule| rule.id)
            .collect();
        self.record_engine_coverage_for(&CORE_ENGINE_IDS, enabled, &meta);
    }

    /// Compute per-engine coverage across an arbitrary list of registered engine IDs.
    pub fn record_engine_coverage_for(
        &mut self,
        engine_ids: &[&str],
        enabled: &[RuleDescriptor],
        meta_rule_ids: &BTreeSet<&str>,
    ) {
        for &engine in engine_ids {
            let mut executed = false;
            let mut skipped = false;
            for rule in enabled.iter().filter(|rule| rule.engine == engine) {
                if meta_rule_ids.contains(rule.id) {
                    continue;
                }
                if self.skipped_rules.contains_key(rule.id) {
                    skipped = true;
                } else {
                    executed = true;
                }
            }
            let coverage = match (executed, skipped) {
                (false, false) => EngineCoverage::Disabled,
                (false, true) => EngineCoverage::Skipped,
                (true, true) => EngineCoverage::Partial,
                (true, false) => EngineCoverage::Executed,
            };
            self.engine_coverage.insert(engine.into(), coverage);
        }
    }

    /// Human-readable selection and coverage for report headers.
    pub fn fabrication_summary(&self) -> String {
        let mut parts = self.fab_profiles.clone();
        if parts.is_empty() {
            parts.extend(self.fab.clone());
        }
        if let Some(process) = &self.silkscreen {
            parts.push(format!("{process} silkscreen"));
        }
        parts.extend(self.fab_note.clone());
        parts.join(" · ")
    }

    /// Build a [`ProjectSummary`] from IR [`ProjectMetadata`] and active fab profiles.
    #[must_use]
    pub fn from_metadata(meta: &ProjectMetadata, fab_profiles: Vec<String>) -> Self {
        Self {
            entry: meta.entry.clone(),
            kicad_version_detected: meta.kicad_version_detected.clone(),
            variant: meta.variant.clone(),
            copper_layers: meta.copper_layers,
            fab_profiles,
            fab: None,
            silkscreen: None,
            fab_note: None,
            stackup_inferred: meta.stackup_inferred,
            unfilled_zones: meta.unfilled_zones.clone(),
            stale_zones: meta.stale_zones.clone(),
            zone_fills_cached_unverified: meta.zone_fills_cached_unverified,
            zone_fill_states: meta.zone_fill_states.clone(),
            skipped_rules: BTreeMap::new(),
            engine_coverage: BTreeMap::new(),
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

/// Options controlling tool metadata, seeded engine buckets, and pass/fail threshold
/// when constructing a [`ReportV1`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportBuildOptions {
    /// Tool identity metadata serialized in `report.tool`.
    pub tool: ToolInfo,
    /// Registered engine IDs pre-seeded with zero counts in `summary.by_engine`.
    pub engine_ids: Vec<String>,
    /// Minimum severity triggering [`RunStatus::Fail`].
    pub fail_on: FailThreshold,
}

impl Default for ReportBuildOptions {
    fn default() -> Self {
        Self::core(FailThreshold::Error)
    }
}

impl ReportBuildOptions {
    /// Construct default v1.0 core report build options for the supplied threshold.
    #[must_use]
    pub fn core(fail_on: FailThreshold) -> Self {
        Self {
            tool: ToolInfo::default(),
            engine_ids: CORE_ENGINE_IDS.iter().map(|id| (*id).to_owned()).collect(),
            fail_on,
        }
    }
}

/// Construct a deterministic [`ReportV1`] from raw diagnostics and project metadata
/// using default core tool info and engine buckets.
#[must_use]
pub fn build_report_v1(
    project: ProjectSummary,
    all_diagnostics: Vec<Diagnostic>,
    fail_on: FailThreshold,
) -> ReportV1 {
    build_report_v1_with_options(project, all_diagnostics, &ReportBuildOptions::core(fail_on))
}

/// Construct a deterministic [`ReportV1`] from raw diagnostics, project metadata, and
/// explicit [`ReportBuildOptions`].
#[must_use]
pub fn build_report_v1_with_options(
    project: ProjectSummary,
    mut all_diagnostics: Vec<Diagnostic>,
    options: &ReportBuildOptions,
) -> ReportV1 {
    sort_diagnostics(&mut all_diagnostics);

    let mut diagnostics = Vec::new();
    let mut waived_diagnostics = Vec::new();
    let mut by_engine: BTreeMap<String, EngineCounts> = options
        .engine_ids
        .iter()
        .map(|id| (id.clone(), EngineCounts::default()))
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

        if options.fail_on.matches(diag.severity) {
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
        tool: options.tool.clone(),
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

/// Render a deterministic monochrome terminal summary using default options.
#[must_use]
pub fn render_terminal_stub(report: &ReportV1) -> String {
    render_terminal(report, &TerminalOptions::default())
}

#[cfg(test)]
mod tests {
    use boardproof_rules::{
        AppliedWaiver, Confidence, Location, MetricValue, WaiverSource, find_rule_descriptor,
    };

    use super::*;

    fn sample_report() -> ReportV1 {
        let meta = ProjectMetadata {
            entry: "hardware/controller.kicad_pcb".to_owned(),
            kicad_version_detected: "9".to_owned(),
            variant: "default".to_owned(),
            copper_layers: 2,
            ..ProjectMetadata::default()
        };
        let project = ProjectSummary::from_metadata(&meta, vec!["jlcpcb-2l-1oz".to_owned()]);

        let mut metrics = BTreeMap::new();
        metrics.insert("gap_length_mm".to_owned(), MetricValue::Float(2.0));

        let active = Diagnostic {
            fingerprint: "254bdfdef8e4e5ff".to_owned(),
            rule_id: "RP-001".to_owned(),
            subtype: "trace_cut".to_owned(),
            engine: "rp".to_owned(),
            severity: Severity::Error,
            confidence: Confidence::Exact,
            title: "High-speed trace crosses a gap in its ground reference".to_owned(),
            message: "USB_DP lacks connected ground on B.Cu for 2.000 mm.".to_owned(),
            remediation: "Bridge B.Cu ground pour under the crossing.".to_owned(),
            location: Location::from_nm(
                "hardware/controller.kicad_pcb",
                None,
                "F.Cu",
                Some(4_000_000),
                Some(12_500_000),
            ),
            related_locations: Vec::new(),
            overlay_geometry: Vec::new(),
            kicad_uuids: Vec::new(),
            metrics,
            refs: vec!["U1".to_owned()],
            nets: vec!["USB_DP".to_owned()],
            waiver: None,
        };

        let waived = Diagnostic {
            fingerprint: "abcdef0123456789".to_owned(),
            rule_id: "DFM-011".to_owned(),
            subtype: "via_in_pad".to_owned(),
            engine: "dfm".to_owned(),
            severity: Severity::Warning,
            confidence: Confidence::Exact,
            title: "Unfilled via-in-pad on standard profile".to_owned(),
            message: "Via overlaps U1 pad 1.".to_owned(),
            remediation: "Offset via outside SMD pad.".to_owned(),
            location: Location::from_nm(
                "hardware/controller.kicad_pcb",
                Some(412),
                "F.Cu",
                Some(10_000_000),
                Some(20_000_000),
            ),
            related_locations: Vec::new(),
            overlay_geometry: Vec::new(),
            kicad_uuids: Vec::new(),
            metrics: BTreeMap::new(),
            refs: vec!["U1".to_owned()],
            nets: vec!["GND".to_owned()],
            waiver: Some(AppliedWaiver {
                source: WaiverSource::ConfigFile,
                reason: "Intentional thermal pad via under QFN-32.".to_owned(),
                author: Some("tfull".to_owned()),
                expires: Some("2027-12-31".to_owned()),
            }),
        };

        build_report_v1(project, vec![active, waived], FailThreshold::Error)
    }

    #[test]
    fn json_report_is_deterministic_and_matches_schema_v1() {
        let report = sample_report();
        let json_a = render_json(&report).expect("serialize report a");
        let json_b = render_json(&report).expect("serialize report b");
        assert_eq!(json_a, json_b);

        let parsed: serde_json::Value = serde_json::from_str(&json_a).expect("valid json");
        assert_eq!(parsed["schema"], REPORT_SCHEMA_V1);
        assert_eq!(parsed["summary"]["status"], "fail");
        assert_eq!(parsed["summary"]["errors"], 1);
        assert_eq!(parsed["summary"]["waived"], 1);
        assert!(parsed.get("timestamp").is_none());
        assert!(parsed.get("duration_ms").is_none());
    }

    #[test]
    fn sarif_handles_present_and_absent_line_numbers_and_suppressions() {
        let report = sample_report();
        let rules = vec![find_rule_descriptor("RP-001").unwrap()];
        let sarif_a = render_sarif(&report, &rules).expect("render sarif a");
        let sarif_b = render_sarif(&report, &rules).expect("render sarif b");
        assert_eq!(sarif_a, sarif_b);

        let parsed: serde_json::Value = serde_json::from_str(&sarif_a).expect("valid sarif json");
        assert_eq!(parsed["version"], "2.1.0");
        let results = parsed["runs"][0]["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);

        // First result has location.line == None -> `region` must be cleanly omitted!
        assert!(
            results[0]["locations"][0]["physicalLocation"]
                .get("region")
                .is_none()
        );
        assert_eq!(
            results[0]["partialFingerprints"]["primaryLocationLineHash"],
            "254bdfdef8e4e5ff"
        );
        assert!(results[0].get("suppressions").is_none());

        // Second result has location.line == Some(412) and external waiver suppression.
        assert_eq!(
            results[1]["locations"][0]["physicalLocation"]["region"]["startLine"],
            412
        );
        assert_eq!(results[1]["suppressions"][0]["kind"], "external");
        assert_eq!(
            results[1]["suppressions"][0]["justification"],
            "Intentional thermal pad via under QFN-32."
        );
    }

    #[test]
    fn terminal_markdown_and_html_are_deterministic_and_offline() {
        let report = sample_report();
        let term = render_terminal(
            &report,
            &TerminalOptions {
                color: false,
                quiet: false,
                stats: Some(BoardStats {
                    footprints: 12,
                    tracks: 44,
                    vias: 6,
                    zones: 2,
                }),
                copper_oz: Some("1oz".to_owned()),
                ..Default::default()
            },
        );
        assert!(term.contains("error[RP-001]"));
        assert!(term.contains("hardware/controller.kicad_pcb  (Layer: F.Cu @ 4.00 mm, 12.50 mm)"));
        assert!(term.contains("Summary: 1 error, 0 warnings, 0 info (1 waived)"));
        assert!(!term.contains('\x1b'));

        let md = render_markdown(&report);
        assert!(md.contains("BoardProof Verification Report — **FAIL**"));
        assert!(md.contains("Waived Findings Audit (1)"));
        assert!(md.contains("Intentional thermal pad via under QFN-32."));

        let html = render_html_stub(&report);
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
    }
}
