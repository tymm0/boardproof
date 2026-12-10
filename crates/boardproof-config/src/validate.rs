//! Strict TOML validation with `miette` line/column diagnostics and typo suggestions.

use std::ops::Range;

use miette::{Diagnostic, NamedSource, SourceSpan};
use thiserror::Error;
use toml::{Table, Value};

use crate::profiles::BUILTIN_FAB_PROFILE_IDS;
use crate::schema::{ALL_RULE_IDS, BoardProofConfig, SUPPORTED_SCHEMA_VERSION};
use crate::waiver::{IsoDate, MIN_WAIVER_REASON_LEN};

/// Rich `miette`-enabled diagnostic for configuration syntax and schema errors.
#[derive(Debug, Error, Diagnostic)]
#[error("{message}")]
pub struct ConfigDiagnostic {
    /// Human-readable error summary.
    pub message: String,
    /// Source file content and display name for `miette` rendering.
    #[source_code]
    pub src: NamedSource<String>,
    /// Exact byte span highlighting the offending key or value.
    #[label("{label}")]
    pub span: SourceSpan,
    /// Inline pointer label under the highlighted span.
    pub label: String,
    /// Optional actionable hint (e.g. `Did you mean "max_temp_rise_c"?`).
    #[help]
    pub help: Option<String>,
}

/// Compute Damerau-Levenshtein edit distance between two strings.
#[must_use]
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();

    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let mut d = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }

    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let mut val = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                val = val.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = val;
        }
    }

    d[m][n]
}

/// Suggest the closest matching candidate key/ID for a mistyped string, if sufficiently close.
#[must_use]
pub fn suggest_closest<'a>(unknown: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let query = unknown.to_ascii_lowercase();
    let max_dist = match query.len() {
        0..=2 => 1,
        3..=5 => 2,
        _ => 3.max(query.len() / 3),
    };

    let mut best: Option<(usize, &'a str)> = None;
    for &candidate in candidates {
        let dist = edit_distance(&query, &candidate.to_ascii_lowercase());
        if dist <= max_dist {
            match best {
                None => best = Some((dist, candidate)),
                Some((best_dist, best_cand))
                    if dist < best_dist || (dist == best_dist && candidate < best_cand) =>
                {
                    best = Some((dist, candidate));
                }
                _ => {}
            }
        }
    }
    best.map(|(_, cand)| cand)
}

/// Compute 1-based `(line, column)` from a byte offset into `source`.
#[must_use]
pub fn byte_offset_to_line_col(source: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(source.len());
    let prefix = &source[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rsplit('\n')
        .next()
        .map_or(1, |tail| tail.chars().count() + 1);
    (line, col)
}

fn make_diag(
    source_name: &str,
    source: &str,
    span: Range<usize>,
    message: impl Into<String>,
    label: impl Into<String>,
    help: Option<String>,
) -> Box<ConfigDiagnostic> {
    let start = span.start.min(source.len());
    let len = span.end.saturating_sub(span.start).max(1);
    let clamped_len = len.min(source.len().saturating_sub(start));
    Box::new(ConfigDiagnostic {
        message: message.into(),
        src: NamedSource::new(source_name, source.to_owned()),
        span: SourceSpan::from((start, clamped_len)),
        label: label.into(),
        help,
    })
}

struct ConfigSource<'a>(toml_edit::ImDocument<&'a str>);

impl std::ops::Deref for ConfigSource<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        self.0.raw()
    }
}

fn locate_span(
    source: &ConfigSource<'_>,
    section_path: &[&str],
    array_index: Option<usize>,
    key: &str,
    want_value: bool,
) -> Range<usize> {
    let mut section = Some(source.0.as_item());
    for segment in section_path {
        section = section.and_then(|s| s.get(*segment));
    }
    if let Some(index) = array_index {
        section = section.and_then(|s| s.get(index));
    }
    section
        .and_then(|s| s.as_table_like())
        .and_then(|table| table.get_key_value(key))
        .and_then(|(k, v)| if want_value { v.span() } else { k.span() })
        .unwrap_or(0..0)
}

const TOP_LEVEL_KEYS: &[&str] = &[
    "schema_version",
    "project",
    "dfm",
    "thermal",
    "return_path",
    "nets",
    "net_classes",
    "components",
    "rules",
    "waivers",
];

const PROJECT_KEYS: &[&str] = &[
    "entry",
    "variant",
    "ambient_temp_c",
    "default_via_plating_um",
];

const DFM_KEYS: &[&str] = &[
    "fab",
    "silkscreen",
    "fab_profile",
    "allow_layer_mismatch",
    "overrides",
    "custom_profiles",
];

const DFM_OVERRIDE_KEYS: &[&str] = &[
    "min_trace_width_mm",
    "recommended_trace_width_mm",
    "min_copper_spacing_mm",
    "recommended_copper_spacing_mm",
    "min_pth_drill_mm",
    "recommended_pth_drill_mm",
    "min_npth_drill_mm",
    "min_slot_width_mm",
    "min_npth_slot_width_mm",
    "min_pth_annular_ring_mm",
    "recommended_pth_annular_ring_mm",
    "min_via_annular_ring_mm",
    "recommended_via_annular_ring_mm",
    "drill_toolsize_offset_mm",
    "min_copper_to_edge_mm",
    "min_hole_to_hole_mm",
    "min_solder_mask_dam_mm",
    "min_silkscreen_stroke_mm",
    "min_silkscreen_text_height_mm",
    "min_silkscreen_to_pad_mm",
    "allow_via_in_pad",
];

const CUSTOM_PROFILE_KEYS: &[&str] = &[
    "applicable_layers",
    "applicable_copper_oz",
    "source",
    "source_url",
    "revision",
    "spec_revision_date",
    "min_trace_width_mm",
    "recommended_trace_width_mm",
    "min_copper_spacing_mm",
    "recommended_copper_spacing_mm",
    "min_pth_drill_mm",
    "recommended_pth_drill_mm",
    "min_npth_drill_mm",
    "min_slot_width_mm",
    "min_npth_slot_width_mm",
    "min_pth_annular_ring_mm",
    "recommended_pth_annular_ring_mm",
    "min_via_annular_ring_mm",
    "recommended_via_annular_ring_mm",
    "drill_toolsize_offset_mm",
    "min_copper_to_edge_mm",
    "min_hole_to_hole_mm",
    "min_solder_mask_dam_mm",
    "min_silkscreen_stroke_mm",
    "min_silkscreen_text_height_mm",
    "min_silkscreen_to_pad_mm",
    "allow_via_in_pad",
];

const THERMAL_KEYS: &[&str] = &[
    "max_temp_rise_c",
    "max_ir_drop_percent",
    "max_ir_drop_mv",
    "k_external",
    "k_internal",
    "parse_net_name_currents",
];

const RETURN_PATH_KEYS: &[&str] = &[
    "auto_detect_nets",
    "reference_nets",
    "high_speed_nets",
    "high_speed_net_classes",
    "ignore_nets",
    "min_split_crossing_mm",
    "pad_escape_margin_mm",
    "edge_proximity_margin_mm",
    "max_detour_length_mm",
    "max_detour_search_mm",
    "max_loop_area_mm2",
    "error_loop_area_mm2",
    "min_coverage_pct",
    "diff_pairs",
];

const DIFF_PAIR_KEYS: &[&str] = &["pos", "neg", "max_length_mismatch_mm"];

const NET_KEYS: &[&str] = &[
    "primary_ref_net",
    "role",
    "voltage_v",
    "max_voltage_v",
    "current_a",
    "max_temp_rise_c",
    "source_refs",
    "offboard_pullups",
    "bulk_only",
];

const NET_CLASS_KEYS: &[&str] = &["voltage_v", "max_voltage_v", "current_a", "max_temp_rise_c"];

const COMPONENT_KEYS: &[&str] = &[
    "usb_c_role",
    "usb_c_power_detect",
    "inductive_load",
    "bulk_only",
    "edge_grounding_exempt",
    "internal_pullup",
];

const WAIVER_KEYS: &[&str] = &[
    "rule",
    "refs",
    "nets",
    "fingerprint",
    "layer",
    "variants",
    "reason",
    "author",
    "expires",
];

fn allowed_keys_for_rule(rule_id: &str) -> &'static [&'static str] {
    match rule_id {
        "EE-002" => &[
            "severity",
            "enabled",
            "max_euclidean_mm",
            "max_trace_mm",
            "max_vias",
            "report_search_limit_mm",
        ],
        "EE-004" => &[
            "severity",
            "enabled",
            "max_connector_distance_mm",
            "require_esd",
        ],
        "EE-006" => &["severity", "enabled", "min_ohms", "max_ohms"],
        "EE-008" => &[
            "severity",
            "enabled",
            "max_trace_mm",
            "min_load_pf",
            "max_load_pf",
        ],
        "EE-011" => &["severity", "enabled", "min_derating_factor"],
        "DFM-007" => &["severity", "enabled", "flag_ganged_mask"],
        "DFM-009" => &["severity", "enabled", "min_angle_deg"],
        "DFM-010" => &[
            "severity",
            "enabled",
            "max_package_span_mm",
            "max_copper_width_ratio",
        ],
        "DFM-011" => &["severity", "enabled", "exempt_thermal_pad_min_area_mm2"],
        "THM-001" => &["severity", "enabled", "min_exposed_length_mm"],
        "THM-002" => &["severity", "enabled", "max_refinement_sweeps"],
        "THM-003" => &["severity", "enabled", "min_neckdown_length_mm"],
        "THM-004" => &["severity", "enabled", "via_cluster_radius_mm"],
        "RP-003" => &["severity", "enabled", "min_net_length_mm"],
        _ => &["severity", "enabled"],
    }
}

fn check_table_keys(
    table: &Table,
    allowed: &[&str],
    section_path: &[&str],
    array_index: Option<usize>,
    section_label: &str,
    source_name: &str,
    source: &ConfigSource<'_>,
) -> Result<(), Box<ConfigDiagnostic>> {
    for (key, value) in table {
        let name = key.as_str();
        if !allowed.contains(&name) {
            let span = locate_span(source, section_path, array_index, name, false);
            let (line, col) = byte_offset_to_line_col(source, span.start);
            let help = if let Some(suggestion) = suggest_closest(name, allowed) {
                Some(format!("Did you mean \"{suggestion}\"?"))
            } else {
                Some(format!(
                    "Allowed keys in {section_label}: {}",
                    allowed.join(", ")
                ))
            };
            return Err(make_diag(
                source_name,
                source,
                span,
                format!("unknown key `{name}` in {section_label} (line {line}, column {col})"),
                "unknown configuration key",
                help,
            ));
        }
        if invalid_limit(section_path, name, value) {
            let span = locate_span(source, section_path, array_index, name, true);
            let (line, column) = byte_offset_to_line_col(source, span.start);
            return Err(make_diag(
                source_name,
                source,
                span,
                format!("invalid limit {name} in {section_label} at line {line}, column {column}"),
                "outside the supported range for this limit",
                None,
            ));
        }
    }
    Ok(())
}

fn invalid_limit(section: &[&str], key: &str, raw: &Value) -> bool {
    let fab = matches!(
        section,
        ["dfm", "overrides"] | ["dfm", "custom_profiles", _]
    );
    if fab && key == "applicable_layers" {
        return raw.as_array().is_some_and(|a| {
            a.is_empty() || a.iter().any(|v| v.as_integer().is_some_and(|n| n < 1))
        });
    }
    let Some(n) = raw
        .as_float()
        .or_else(|| raw.as_integer().map(|i| i as f64))
    else {
        return false; // Serde diagnoses type errors.
    };
    if key.ends_with("_mm") && (fab || matches!(section, ["return_path", ..] | ["rules", _])) {
        let positive = if fab {
            !matches!(
                key,
                "drill_toolsize_offset_mm"
                    | "min_pth_annular_ring_mm"
                    | "min_via_annular_ring_mm"
                    | "min_silkscreen_to_pad_mm"
            )
        } else {
            matches!(key, "max_detour_length_mm" | "max_detour_search_mm")
        };
        return n < 0.0 || crate::profiles::try_mm_to_nm(n).is_none_or(|nm| positive && nm == 0);
    }
    match section {
        _ if fab && key == "applicable_copper_oz" => !n.is_finite() || n <= 0.0,
        ["rules", "DFM-009"] if key == "min_angle_deg" => !(0.0..=180.0).contains(&n),
        ["net_classes", _] if key == "max_temp_rise_c" => !n.is_finite() || n <= 0.0,
        ["net_classes", _] | ["rules", _] => !n.is_finite() || n < 0.0,
        ["return_path"] if key.ends_with("_mm2") => !n.is_finite() || n < 0.0,
        _ => false,
    }
}

fn validate_table_structure(
    root: &Table,
    source_name: &str,
    source: &ConfigSource<'_>,
) -> Result<(), Box<ConfigDiagnostic>> {
    check_table_keys(
        root,
        TOP_LEVEL_KEYS,
        &[],
        None,
        "boardproof.toml",
        source_name,
        source,
    )?;

    if let Some(Value::Table(tbl)) = root.get("project") {
        check_table_keys(
            tbl,
            PROJECT_KEYS,
            &["project"],
            None,
            "[project]",
            source_name,
            source,
        )?;
    }

    if let Some(Value::Table(tbl)) = root.get("dfm") {
        check_table_keys(tbl, DFM_KEYS, &["dfm"], None, "[dfm]", source_name, source)?;
        if let Some(Value::Table(ov_tbl)) = tbl.get("overrides") {
            check_table_keys(
                ov_tbl,
                DFM_OVERRIDE_KEYS,
                &["dfm", "overrides"],
                None,
                "[dfm.overrides]",
                source_name,
                source,
            )?;
        }
        if let Some(Value::Table(cp_tbl)) = tbl.get("custom_profiles") {
            for (profile_name, profile_val) in cp_tbl {
                if let Value::Table(prof) = profile_val {
                    check_table_keys(
                        prof,
                        CUSTOM_PROFILE_KEYS,
                        &["dfm", "custom_profiles", profile_name.as_str()],
                        None,
                        &format!("[dfm.custom_profiles.\"{profile_name}\"]"),
                        source_name,
                        source,
                    )?;
                }
            }
        }
    }

    if let Some(Value::Table(tbl)) = root.get("thermal") {
        check_table_keys(
            tbl,
            THERMAL_KEYS,
            &["thermal"],
            None,
            "[thermal]",
            source_name,
            source,
        )?;
    }

    if let Some(Value::Table(tbl)) = root.get("return_path") {
        check_table_keys(
            tbl,
            RETURN_PATH_KEYS,
            &["return_path"],
            None,
            "[return_path]",
            source_name,
            source,
        )?;
        if let Some(Value::Array(items)) = tbl.get("diff_pairs") {
            for (idx, item) in items.iter().enumerate() {
                if let Value::Table(dp_tbl) = item {
                    check_table_keys(
                        dp_tbl,
                        DIFF_PAIR_KEYS,
                        &["return_path", "diff_pairs"],
                        Some(idx),
                        "[[return_path.diff_pairs]]",
                        source_name,
                        source,
                    )?;
                }
            }
        }
    }

    if let Some(Value::Table(tbl)) = root.get("nets") {
        for (net_name, net_val) in tbl {
            if let Value::Table(net_tbl) = net_val {
                check_table_keys(
                    net_tbl,
                    NET_KEYS,
                    &["nets", net_name.as_str()],
                    None,
                    &format!("[nets.\"{net_name}\"]"),
                    source_name,
                    source,
                )?;
            }
        }
    }

    if let Some(Value::Table(tbl)) = root.get("net_classes") {
        for (nc_name, nc_val) in tbl {
            if let Value::Table(nc_tbl) = nc_val {
                check_table_keys(
                    nc_tbl,
                    NET_CLASS_KEYS,
                    &["net_classes", nc_name.as_str()],
                    None,
                    &format!("[net_classes.\"{nc_name}\"]"),
                    source_name,
                    source,
                )?;
            }
        }
    }

    if let Some(Value::Table(tbl)) = root.get("components") {
        for (comp_name, comp_val) in tbl {
            if let Value::Table(comp_tbl) = comp_val {
                check_table_keys(
                    comp_tbl,
                    COMPONENT_KEYS,
                    &["components", comp_name.as_str()],
                    None,
                    &format!("[components.\"{comp_name}\"]"),
                    source_name,
                    source,
                )?;
            }
        }
    }

    if let Some(Value::Table(tbl)) = root.get("rules") {
        for (rule_key, rule_val) in tbl {
            let rule_id = rule_key.as_str();
            if !ALL_RULE_IDS.contains(&rule_id) {
                let span = locate_span(source, &["rules"], None, rule_id, false);
                let (line, col) = byte_offset_to_line_col(source, span.start);
                let help = suggest_closest(rule_id, ALL_RULE_IDS.as_slice())
                    .map(|s| format!("Did you mean \"{s}\"?"))
                    .or_else(|| {
                        Some("Run `boardproof list-rules` to inspect valid Rule IDs.".to_owned())
                    });
                return Err(make_diag(
                    source_name,
                    source,
                    span,
                    format!("unknown rule ID `{rule_id}` in [rules] (line {line}, column {col})"),
                    "unknown rule ID",
                    help,
                ));
            }
            if let Value::Table(rule_tbl) = rule_val {
                check_table_keys(
                    rule_tbl,
                    allowed_keys_for_rule(rule_id),
                    &["rules", rule_id],
                    None,
                    &format!("[rules.\"{rule_id}\"]"),
                    source_name,
                    source,
                )?;
            }
        }
    }

    if let Some(Value::Array(items)) = root.get("waivers") {
        for (idx, item) in items.iter().enumerate() {
            if let Value::Table(waiver_tbl) = item {
                check_table_keys(
                    waiver_tbl,
                    WAIVER_KEYS,
                    &["waivers"],
                    Some(idx),
                    "[[waivers]]",
                    source_name,
                    source,
                )?;
            }
        }
    }

    Ok(())
}

fn validate_waiver_rule_pattern(pattern: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        !prefix.is_empty() && ALL_RULE_IDS.iter().any(|id| id.starts_with(prefix))
    } else {
        ALL_RULE_IDS.contains(&pattern)
    }
}

fn check_positive_finite(
    value: f64,
    field_desc: &str,
    span: Range<usize>,
    source_name: &str,
    source: &str,
) -> Result<(), Box<ConfigDiagnostic>> {
    if !value.is_finite() || value <= 0.0 {
        let (line, col) = byte_offset_to_line_col(source, span.start);
        return Err(make_diag(
            source_name,
            source,
            span,
            format!("{field_desc} must be a positive finite number (line {line}, column {col})"),
            "expected > 0.0",
            None,
        ));
    }
    Ok(())
}

fn check_non_negative_finite(
    value: f64,
    field_desc: &str,
    span: Range<usize>,
    source_name: &str,
    source: &str,
) -> Result<(), Box<ConfigDiagnostic>> {
    if !value.is_finite() || value < 0.0 {
        let (line, col) = byte_offset_to_line_col(source, span.start);
        return Err(make_diag(
            source_name,
            source,
            span,
            format!(
                "{field_desc} must be a non-negative finite number (line {line}, column {col})"
            ),
            "expected >= 0.0",
            None,
        ));
    }
    Ok(())
}

fn validate_semantics(
    cfg: &BoardProofConfig,
    source_name: &str,
    source: &ConfigSource<'_>,
) -> Result<(), Box<ConfigDiagnostic>> {
    if cfg.schema_version != SUPPORTED_SCHEMA_VERSION {
        let span = locate_span(source, &[], None, "schema_version", true);
        let (line, col) = byte_offset_to_line_col(source, span.start);
        return Err(make_diag(
            source_name,
            source,
            span,
            format!(
                "unsupported schema_version `{}` (expected `{SUPPORTED_SCHEMA_VERSION}`) at line {line}, column {col}",
                cfg.schema_version
            ),
            "unsupported schema_version",
            Some(format!(
                "Set `schema_version = {SUPPORTED_SCHEMA_VERSION}`."
            )),
        ));
    }

    // Validate selected fab profiles exist in built-ins or custom_profiles.
    let mut known_profiles: Vec<&str> = BUILTIN_FAB_PROFILE_IDS.to_vec();
    for custom_id in cfg.dfm.custom_profiles.keys() {
        if BUILTIN_FAB_PROFILE_IDS.contains(&custom_id.as_str()) {
            let span = locate_span(source, &["dfm", "custom_profiles"], None, custom_id, false);
            return Err(make_diag(
                source_name,
                source,
                span,
                format!("custom profile `{custom_id}` conflicts with a built-in profile"),
                "reserved profile ID",
                Some("Choose a distinct custom profile ID.".to_owned()),
            ));
        }
        known_profiles.push(custom_id.as_str());
    }

    if cfg.dfm.fab.is_some() && cfg.dfm.fab_profile.is_some() {
        return Err(make_diag(
            source_name,
            source,
            locate_span(source, &["dfm"], None, "fab_profile", true),
            "choose either fab or fab_profile",
            "conflicting fabrication selections",
            None,
        ));
    }
    let selected = cfg.dfm.fab_profile.as_ref().map(|p| p.as_vec());
    if selected.as_ref().is_some_and(Vec::is_empty) {
        return Err(make_diag(
            source_name,
            source,
            locate_span(source, &["dfm"], None, "fab_profile", true),
            "fab_profile requires at least one profile",
            "empty selection",
            None,
        ));
    }
    for profile_id in selected.into_iter().flatten() {
        if !known_profiles.contains(&profile_id.as_str()) {
            let span = locate_span(source, &["dfm"], None, "fab_profile", true);
            let (line, col) = byte_offset_to_line_col(source, span.start);
            let help = suggest_closest(&profile_id, &known_profiles)
                .map(|s| format!("Did you mean \"{s}\"?"))
                .or_else(|| Some(format!("Available profiles: {}", known_profiles.join(", "))));
            return Err(make_diag(
                source_name,
                source,
                span,
                format!("unknown fab_profile `{profile_id}` (line {line}, column {col})"),
                "unknown fabricator profile",
                help,
            ));
        }
    }

    let check_order = |path: &[&str], low: &str, high: &str, (min, max): (f64, f64)| {
        if min <= max {
            return Ok(());
        }
        let high_span = locate_span(source, path, None, high, true);
        let span = if high_span.is_empty() {
            locate_span(source, path, None, low, true)
        } else {
            high_span
        };
        Err(make_diag(
            source_name,
            source,
            span,
            format!("{low} must be at most {high}"),
            "inverted bounds",
            None,
        ))
    };
    check_order(
        &["return_path"],
        "max_loop_area_mm2",
        "error_loop_area_mm2",
        (
            cfg.return_path.max_loop_area_mm2,
            cfg.return_path.error_loop_area_mm2,
        ),
    )?;
    if let Some(rule) = cfg.rules.get("EE-006") {
        check_order(
            &["rules", "EE-006"],
            "min_ohms",
            "max_ohms",
            rule.pullup_range(),
        )?;
    }
    if let Some(rule) = cfg.rules.get("EE-008") {
        check_order(
            &["rules", "EE-008"],
            "min_load_pf",
            "max_load_pf",
            rule.load_capacitance_range(),
        )?;
    }

    // Validate project numeric ranges.
    let rho = crate::schema::copper_resistivity_ohm_m(cfg.project.ambient_temp_c);
    if !rho.is_finite() || rho <= 0.0 {
        let span = locate_span(source, &["project"], None, "ambient_temp_c", true);
        return Err(make_diag(
            source_name,
            source,
            span,
            "project.ambient_temp_c must give finite, positive copper resistivity",
            "invalid temperature for the copper resistance model",
            None,
        ));
    }
    check_positive_finite(
        cfg.project.default_via_plating_um,
        "project.default_via_plating_um",
        locate_span(source, &["project"], None, "default_via_plating_um", true),
        source_name,
        source,
    )?;

    // Validate thermal settings.
    check_positive_finite(
        cfg.thermal.max_temp_rise_c,
        "thermal.max_temp_rise_c",
        locate_span(source, &["thermal"], None, "max_temp_rise_c", true),
        source_name,
        source,
    )?;
    check_positive_finite(
        cfg.thermal.max_ir_drop_percent,
        "thermal.max_ir_drop_percent",
        locate_span(source, &["thermal"], None, "max_ir_drop_percent", true),
        source_name,
        source,
    )?;
    check_positive_finite(
        cfg.thermal.max_ir_drop_mv,
        "thermal.max_ir_drop_mv",
        locate_span(source, &["thermal"], None, "max_ir_drop_mv", true),
        source_name,
        source,
    )?;
    check_positive_finite(
        cfg.thermal.k_external,
        "thermal.k_external",
        locate_span(source, &["thermal"], None, "k_external", true),
        source_name,
        source,
    )?;
    check_positive_finite(
        cfg.thermal.k_internal,
        "thermal.k_internal",
        locate_span(source, &["thermal"], None, "k_internal", true),
        source_name,
        source,
    )?;

    // Validate return_path thresholds.
    check_non_negative_finite(
        cfg.return_path.min_split_crossing_mm,
        "return_path.min_split_crossing_mm",
        locate_span(
            source,
            &["return_path"],
            None,
            "min_split_crossing_mm",
            true,
        ),
        source_name,
        source,
    )?;
    check_non_negative_finite(
        cfg.return_path.pad_escape_margin_mm,
        "return_path.pad_escape_margin_mm",
        locate_span(source, &["return_path"], None, "pad_escape_margin_mm", true),
        source_name,
        source,
    )?;
    check_non_negative_finite(
        cfg.return_path.edge_proximity_margin_mm,
        "return_path.edge_proximity_margin_mm",
        locate_span(
            source,
            &["return_path"],
            None,
            "edge_proximity_margin_mm",
            true,
        ),
        source_name,
        source,
    )?;
    check_positive_finite(
        cfg.return_path.max_detour_length_mm,
        "return_path.max_detour_length_mm",
        locate_span(source, &["return_path"], None, "max_detour_length_mm", true),
        source_name,
        source,
    )?;
    check_positive_finite(
        cfg.return_path.max_detour_search_mm,
        "return_path.max_detour_search_mm",
        locate_span(source, &["return_path"], None, "max_detour_search_mm", true),
        source_name,
        source,
    )?;
    if cfg.return_path.max_detour_search_mm < 2.0 * cfg.return_path.max_detour_length_mm {
        let span = locate_span(source, &["return_path"], None, "max_detour_search_mm", true);
        return Err(make_diag(
            source_name,
            source,
            span,
            "return_path.max_detour_search_mm must be at least twice max_detour_length_mm",
            "increase the search limit or reduce the length threshold",
            None,
        ));
    }
    for (idx, pair) in cfg.return_path.diff_pairs.iter().enumerate() {
        check_non_negative_finite(
            pair.max_length_mismatch_mm,
            "max_length_mismatch_mm",
            locate_span(
                source,
                &["return_path", "diff_pairs"],
                Some(idx),
                "max_length_mismatch_mm",
                true,
            ),
            source_name,
            source,
        )?;
    }
    if !(0.0..=100.0).contains(&cfg.return_path.min_coverage_pct) {
        let span = locate_span(source, &["return_path"], None, "min_coverage_pct", true);
        let (line, col) = byte_offset_to_line_col(source, span.start);
        return Err(make_diag(
            source_name,
            source,
            span,
            format!(
                "return_path.min_coverage_pct must be between 0.0 and 100.0 (line {line}, column {col})"
            ),
            "expected percentage in 0.0..=100.0",
            None,
        ));
    }

    // Validate net annotations.
    for (net_name, net_cfg) in &cfg.nets {
        if let Some(current) = net_cfg.current_a {
            check_non_negative_finite(
                current,
                &format!("nets.\"{net_name}\".current_a"),
                locate_span(
                    source,
                    &["nets", net_name.as_str()],
                    None,
                    "current_a",
                    true,
                ),
                source_name,
                source,
            )?;
        }
        if let Some(v) = net_cfg.voltage_v {
            check_non_negative_finite(
                v,
                &format!("nets.\"{net_name}\".voltage_v"),
                locate_span(
                    source,
                    &["nets", net_name.as_str()],
                    None,
                    "voltage_v",
                    true,
                ),
                source_name,
                source,
            )?;
        }
        if let Some(v) = net_cfg.max_voltage_v {
            check_non_negative_finite(
                v,
                &format!("nets.\"{net_name}\".max_voltage_v"),
                locate_span(
                    source,
                    &["nets", net_name.as_str()],
                    None,
                    "max_voltage_v",
                    true,
                ),
                source_name,
                source,
            )?;
        }
        if let Some(dt) = net_cfg.max_temp_rise_c {
            check_positive_finite(
                dt,
                &format!("nets.\"{net_name}\".max_temp_rise_c"),
                locate_span(
                    source,
                    &["nets", net_name.as_str()],
                    None,
                    "max_temp_rise_c",
                    true,
                ),
                source_name,
                source,
            )?;
        }
    }

    // Validate waivers.
    for (idx, waiver) in cfg.waivers.iter().enumerate() {
        if !validate_waiver_rule_pattern(&waiver.rule) {
            let span = locate_span(source, &["waivers"], Some(idx), "rule", true);
            let (line, col) = byte_offset_to_line_col(source, span.start);
            let help = suggest_closest(&waiver.rule, ALL_RULE_IDS.as_slice())
                .map(|s| format!("Did you mean \"{s}\"?"))
                .or_else(|| {
                    Some(
                        "Use a valid Rule ID (e.g. \"DFM-011\") or prefix wildcard (e.g. \"DFM-*\")."
                            .to_owned(),
                    )
                });
            return Err(make_diag(
                source_name,
                source,
                span,
                format!(
                    "waivers[{idx}].rule `{}` does not match any valid Rule ID (line {line}, column {col})",
                    waiver.rule
                ),
                "invalid rule selector",
                help,
            ));
        }

        if waiver.fingerprint.as_ref().is_some_and(|id| {
            id.len() != 16
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            let span = locate_span(source, &["waivers"], Some(idx), "fingerprint", true);
            return Err(make_diag(
                source_name,
                source,
                span,
                "waiver fingerprint must be 16 lowercase hexadecimal digits",
                "invalid fingerprint",
                None,
            ));
        }
        if waiver.reason.trim().chars().count() < MIN_WAIVER_REASON_LEN {
            let span = locate_span(source, &["waivers"], Some(idx), "reason", true);
            let (line, col) = byte_offset_to_line_col(source, span.start);
            return Err(make_diag(
                source_name,
                source,
                span,
                format!(
                    "waivers[{idx}].reason must be at least {MIN_WAIVER_REASON_LEN} characters long (line {line}, column {col})"
                ),
                "waiver reason too short",
                Some(
                    "Provide a clear engineering justification of at least 8 non-whitespace characters."
                        .to_owned(),
                ),
            ));
        }

        if let Some(Err(err_msg)) = waiver.expires.as_deref().map(IsoDate::parse) {
            let span = locate_span(source, &["waivers"], Some(idx), "expires", true);
            let (line, col) = byte_offset_to_line_col(source, span.start);
            return Err(make_diag(
                source_name,
                source,
                span,
                format!("waivers[{idx}].expires: {err_msg} (line {line}, column {col})"),
                "invalid expiration date",
                Some(
                    "Use strict ISO-8601 calendar format `YYYY-MM-DD`, e.g. `2027-12-31`."
                        .to_owned(),
                ),
            ));
        }
    }

    Ok(())
}

/// Parse and strictly validate a `boardproof.toml` document with `miette` diagnostics.
pub fn parse_and_validate_toml(
    source_name: &str,
    source: &str,
) -> Result<BoardProofConfig, Box<ConfigDiagnostic>> {
    // 1. Parse raw TOML table to catch syntax errors with exact byte spans.
    let document = toml_edit::ImDocument::parse(source).map_err(|err| {
        let span = err.span().unwrap_or(0..0);
        let (line, col) = byte_offset_to_line_col(source, span.start);
        make_diag(
            source_name,
            source,
            span,
            format!(
                "invalid TOML syntax at line {line}, column {col}: {}",
                err.message()
            ),
            err.message(),
            None,
        )
    })?;

    let source = &ConfigSource(document);
    let raw_table: Table =
        serde::Deserialize::deserialize(toml_edit::de::Deserializer::from(source.0.clone()))
            .map_err(|err: toml_edit::de::Error| {
                make_diag(
                    source_name,
                    source,
                    err.span().unwrap_or_default(),
                    err.message(),
                    "invalid table",
                    None,
                )
            })?;

    // 2. Reject any unknown keys with typo suggestions and exact key spans.
    validate_table_structure(&raw_table, source_name, source)?;

    // 3. Deserialize into strongly typed BoardProofConfig (catching type/missing-field errors).
    let parsed: BoardProofConfig = toml::from_str(source).map_err(|err| {
        let span = err.span().unwrap_or(0..0);
        let (line, col) = byte_offset_to_line_col(source, span.start);
        make_diag(
            source_name,
            source,
            span,
            format!(
                "invalid configuration value at line {line}, column {col}: {}",
                err.message()
            ),
            err.message(),
            None,
        )
    })?;

    // 4. Validate semantic constraints (schema_version, profile IDs, waiver reasons/dates, ranges).
    validate_semantics(&parsed, source_name, source)?;

    Ok(parsed)
}
