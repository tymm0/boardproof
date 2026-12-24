//! OASIS SARIF `2.1.0` deterministic report renderer via `serde-sarif`.

use std::collections::BTreeMap;

use boardproof_rules::{
    Diagnostic, MetricValue, RuleDescriptor, Severity, WaiverSource, find_rule_descriptor,
};
use serde_json::{Map, Value};
use serde_sarif::sarif::{
    ArtifactLocation, Location as SarifLocation, Message, MultiformatMessageString,
    PhysicalLocation, PropertyBag, Region, ReportingConfiguration, ReportingDescriptor,
    Result as SarifResult, ResultLevel, Run, Sarif, Suppression, Tool, ToolComponent,
};

use crate::{ReportError, ReportV1, display_name_for_tool};

const SARIF_SCHEMA_URI: &str = "https://json.schemastore.org/sarif-2.1.0.json";
const SARIF_VERSION: &str = "2.1.0";
const TOOL_INFO_URI: &str = "https://github.com/tymm0/boardproof";
const RULE_HELP_URI_BASE: &str = "https://boardproof.dev/rules";

/// Options customizing SARIF `2.1.0` driver metadata and rule help links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SarifOptions {
    /// Optional driver display name override (defaults to [`display_name_for_tool`]).
    pub tool_name: Option<String>,
    /// Driver `informationUri`.
    pub information_uri: String,
    /// Base URL prefix for per-rule `helpUri` (`"{rule_help_uri_base}/{rule_id}"`).
    pub rule_help_uri_base: String,
    /// Additional rule descriptors available when resolving diagnostic IDs outside `enabled_rules`.
    pub fallback_descriptors: Vec<RuleDescriptor>,
}

impl Default for SarifOptions {
    fn default() -> Self {
        Self {
            tool_name: None,
            information_uri: TOOL_INFO_URI.to_owned(),
            rule_help_uri_base: RULE_HELP_URI_BASE.to_owned(),
            fallback_descriptors: Vec::new(),
        }
    }
}

fn severity_to_sarif_level(severity: Severity) -> ResultLevel {
    match severity {
        Severity::Error => ResultLevel::Error,
        Severity::Warning => ResultLevel::Warning,
        Severity::Info => ResultLevel::Note,
    }
}

fn severity_to_config_level(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "note",
    }
}

fn metric_to_json(val: &MetricValue) -> Value {
    match val {
        MetricValue::Null => Value::Null,
        MetricValue::Float(f) => serde_json::json!(f),
        MetricValue::Int(i) => serde_json::json!(i),
        MetricValue::Bool(b) => serde_json::json!(b),
        MetricValue::Text(s) => Value::String(s.clone()),
    }
}

fn build_reporting_descriptor(desc: &RuleDescriptor, help_uri_base: &str) -> ReportingDescriptor {
    let base = help_uri_base.trim_end_matches('/');
    ReportingDescriptor::builder()
        .id(desc.id.to_owned())
        .short_description(
            MultiformatMessageString::builder()
                .text(desc.summary.to_owned())
                .build(),
        )
        .full_description(
            MultiformatMessageString::builder()
                .text(desc.description.to_owned())
                .build(),
        )
        .help_uri(format!("{base}/{}", desc.id))
        .default_configuration(
            ReportingConfiguration::builder()
                .level(severity_to_config_level(desc.default_severity))
                .build(),
        )
        .build()
}

/// Encode path bytes as a relative URI while retaining its directory structure.
fn artifact_uri(path: &str) -> String {
    use std::fmt::Write;
    let mut uri = String::with_capacity(path.len());
    for b in path.bytes() {
        if b == b'\\' {
            uri.push('/');
        } else if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            uri.push(char::from(b));
        } else {
            write!(uri, "%{b:02X}").expect("writing to a String");
        }
    }
    uri
}

fn physical_location(location: &boardproof_rules::Location) -> PhysicalLocation {
    let artifact = ArtifactLocation::builder()
        .uri(artifact_uri(&location.file))
        .build();

    // Only attach `region` when `location.line` is `Some(line)`. Omit cleanly when `None`.
    match location.line.filter(|line| *line > 0) {
        Some(line) => PhysicalLocation::builder()
            .artifact_location(artifact)
            .region(Region::builder().start_line(i64::from(line)).build())
            .build(),
        None => PhysicalLocation::builder()
            .artifact_location(artifact)
            .build(),
    }
}
fn build_sarif_result(diag: &Diagnostic, rule_index: i64) -> SarifResult {
    let location = SarifLocation::builder()
        .physical_location(physical_location(&diag.location))
        .build();

    let mut partial_fingerprints = BTreeMap::new();
    partial_fingerprints.insert(
        "primaryLocationLineHash".to_owned(),
        diag.fingerprint.clone(),
    );

    let mut props = BTreeMap::new();
    props.insert("engine".to_owned(), Value::String(diag.engine.clone()));
    props.insert("subtype".to_owned(), Value::String(diag.subtype.clone()));
    props.insert(
        "confidence".to_owned(),
        serde_json::to_value(diag.confidence).unwrap_or(Value::Null),
    );
    props.insert(
        "scope".to_owned(),
        Value::String(diag.location.scope.clone()),
    );
    if let Some(x) = diag.location.x_mm {
        props.insert("x_mm".to_owned(), serde_json::json!(x));
    }
    if let Some(y) = diag.location.y_mm {
        props.insert("y_mm".to_owned(), serde_json::json!(y));
    }
    props.insert("refs".to_owned(), serde_json::json!(diag.refs));
    props.insert("nets".to_owned(), serde_json::json!(diag.nets));

    let mut metrics_map = Map::new();
    for (k, v) in &diag.metrics {
        metrics_map.insert(k.clone(), metric_to_json(v));
    }
    props.insert("metrics".to_owned(), Value::Object(metrics_map));

    if !diag.remediation.is_empty() {
        props.insert(
            "remediation".to_owned(),
            Value::String(diag.remediation.clone()),
        );
    }

    let message_text = if diag.message.is_empty() {
        diag.title.clone()
    } else if diag.remediation.is_empty() {
        format!("{}: {}", diag.title, diag.message)
    } else {
        format!("{}: {} Fix: {}", diag.title, diag.message, diag.remediation)
    };

    let suppressions = diag.waiver.as_ref().map(|waiver| {
        let kind = match waiver.source {
            WaiverSource::InlineProperty => "inSource",
            WaiverSource::ConfigFile => "external",
        };
        vec![
            Suppression::builder()
                .kind(kind)
                .status("accepted")
                .justification(waiver.reason.clone())
                .build(),
        ]
    });

    let base = SarifResult::builder()
        .rule_id(diag.rule_id.clone())
        .rule_index(rule_index)
        .level(severity_to_sarif_level(diag.severity))
        .message(Message::builder().text(message_text).build())
        .locations(vec![location])
        .partial_fingerprints(partial_fingerprints)
        .properties(PropertyBag::builder().additional_properties(props).build());

    let mut result = match suppressions {
        Some(supps) => base.suppressions(supps).build(),
        None => base.build(),
    };
    if !diag.related_locations.is_empty() {
        result.related_locations = Some(
            diag.related_locations
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    SarifLocation::builder()
                        .id(i as i64 + 1)
                        .physical_location(physical_location(&r.location))
                        .message(Message::builder().text(r.label.clone()).build())
                        .build()
                })
                .collect(),
        );
    }
    result
}

/// Render a [`ReportV1`] as a deterministic OASIS SARIF `2.1.0` JSON document with default options.
///
/// `executed_rules` lists the enabled rule descriptors for this run; any additional rule IDs
/// present in emitted diagnostics (such as `WAIVER-EXPIRED` or `WAIVER-UNUSED`) are also included
/// deterministically in `runs[0].tool.driver.rules`.
pub fn render_sarif(
    report: &ReportV1,
    executed_rules: &[RuleDescriptor],
) -> Result<String, ReportError> {
    render_sarif_with_options(report, executed_rules, &SarifOptions::default())
}

/// Render a [`ReportV1`] as a deterministic OASIS SARIF `2.1.0` JSON document with explicit [`SarifOptions`].
pub fn render_sarif_with_options(
    report: &ReportV1,
    enabled_rules: &[RuleDescriptor],
    options: &SarifOptions,
) -> Result<String, ReportError> {
    let mut rules_by_id: BTreeMap<String, RuleDescriptor> = BTreeMap::new();
    for desc in enabled_rules {
        rules_by_id.insert(desc.id.to_owned(), desc.clone());
    }
    for diag in report
        .diagnostics
        .iter()
        .chain(report.waived_diagnostics.iter())
    {
        if !rules_by_id.contains_key(&diag.rule_id) {
            if let Some(desc) = options
                .fallback_descriptors
                .iter()
                .find(|d| d.id == diag.rule_id)
                .cloned()
                .or_else(|| find_rule_descriptor(&diag.rule_id))
            {
                rules_by_id.insert(desc.id.to_owned(), desc);
            }
        }
    }

    let indices: BTreeMap<_, _> = rules_by_id
        .keys()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index as i64))
        .collect();

    let rules: Vec<ReportingDescriptor> = rules_by_id
        .values()
        .map(|desc| build_reporting_descriptor(desc, &options.rule_help_uri_base))
        .collect();

    let driver_name = options
        .tool_name
        .as_deref()
        .unwrap_or_else(|| display_name_for_tool(&report.tool))
        .to_owned();
    let driver = ToolComponent::builder()
        .name(driver_name)
        .semantic_version(report.tool.version.clone())
        .information_uri(options.information_uri.clone())
        .rules(rules)
        .build();

    let tool = Tool::builder().driver(driver).build();

    let results: Vec<SarifResult> = report
        .diagnostics
        .iter()
        .chain(report.waived_diagnostics.iter())
        .map(|d| {
            indices
                .get(d.rule_id.as_str())
                .map(|idx| build_sarif_result(d, *idx))
                .ok_or_else(|| ReportError::MissingRule(d.rule_id.clone()))
        })
        .collect::<Result<_, _>>()?;

    let run = Run::builder().tool(tool).results(results).build();

    let sarif = Sarif::builder()
        .schema(SARIF_SCHEMA_URI.to_owned())
        .version(SARIF_VERSION.to_owned())
        .runs(vec![run])
        .build();

    // Serialize through `serde_json::Value` (backed by `BTreeMap`) to guarantee
    // bit-for-bit identical JSON key ordering across platforms and runs.
    let value = serde_json::to_value(&sarif)?;
    let mut out = serde_json::to_string_pretty(&value)?;
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_paths_encode_reserved_and_utf8_bytes() {
        assert_eq!(
            artifact_uri("../usb boards/A#B%20?\u{b5}.kicad_pcb"),
            "../usb%20boards/A%23B%2520%3F%C2%B5.kicad_pcb"
        );
    }
}
