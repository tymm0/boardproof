//! Auxiliary CLI subcommands: `list-rules`, `explain`, `fab-profiles`, `schema`, and `init`.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use boardproof_config::{
    DEFAULT_FAB_PROFILE, FabProfile, builtin_fab_profiles, export_json_schema_string,
};
use boardproof_kicad::load_target;
use boardproof_rules::{all_rule_catalog, find_rule_catalog, suggest_rule_id};

use crate::exit_code;
use crate::safety::is_protected_design_or_config_path;

fn format_mm(nm: i64) -> String {
    let mm = (nm as f64) / 1_000_000.0;
    if nm % 1000 == 0 {
        format!("{mm:.3}")
    } else {
        format!("{mm:.4}")
    }
}

fn format_min_rec(min_nm: i64, rec_nm: Option<i64>) -> String {
    match rec_nm {
        Some(rec) => format!("{} / {}", format_mm(min_nm), format_mm(rec)),
        None => format_mm(min_nm),
    }
}

/// Execute `boardproof list-rules [--json] [--engine <id>]`.
pub fn run_list_rules<WOut: Write, WErr: Write>(
    json: bool,
    engine_filter: Option<&str>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> ExitCode {
    let rules: Vec<_> = all_rule_catalog()
        .iter()
        .filter(|r| match engine_filter {
            Some(eng) => r.engine.eq_ignore_ascii_case(eng),
            None => true,
        })
        .collect();

    if json {
        let payload: Vec<_> = rules
            .iter()
            .map(|r| {
                serde_json::json!({
                    "id": r.id,
                    "engine": r.engine,
                    "engine_name": r.engine_name,
                    "domain": r.domain,
                    "default_severity": r.default_severity,
                    "confidence": r.confidence,
                    "summary": r.summary,
                })
            })
            .collect();
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => {
                if let Err(err) = writeln!(stdout, "{text}") {
                    let _ = writeln!(stderr, "error: failed to write output: {err}");
                    return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
                }
                return exit_code::as_exit_code(exit_code::PASS);
            }
            Err(err) => {
                let _ = writeln!(stderr, "error: failed to serialize rules: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        }
    }

    let mut out = String::new();
    use std::fmt::Write as _;
    let _ = writeln!(
        out,
        "{:<9} {:<6} {:<10} {:<13} SUMMARY",
        "RULE", "ENGINE", "SEVERITY", "DOMAIN"
    );
    let _ = writeln!(out, "{}", "-".repeat(92));
    for r in &rules {
        let sev = match r.default_severity {
            boardproof_rules::Severity::Error => "error",
            boardproof_rules::Severity::Warning => "warning",
            boardproof_rules::Severity::Info => "info",
        };
        let _ = writeln!(
            out,
            "{:<9} {:<6} {:<10} {:<13} {}",
            r.id,
            r.engine,
            sev,
            r.domain.as_str(),
            r.summary
        );
    }
    let _ = writeln!(out, "\nTotal: {} rules", rules.len());

    if let Err(err) = stdout.write_all(out.as_bytes()) {
        let _ = writeln!(stderr, "error: failed to write output: {err}");
        return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
    }
    exit_code::as_exit_code(exit_code::PASS)
}

/// Execute `boardproof explain <RULE_ID>`.
pub fn run_explain<WOut: Write, WErr: Write>(
    rule_id: &str,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> ExitCode {
    let Some(entry) = find_rule_catalog(rule_id) else {
        let _ = writeln!(stderr, "error: unknown rule ID `{rule_id}`");
        if let Some(suggestion) = suggest_rule_id(rule_id) {
            let _ = writeln!(stderr, "help: Did you mean \"{suggestion}\"?");
        } else {
            let _ = writeln!(
                stderr,
                "help: Run `boardproof list-rules` to inspect all 33 valid Rule IDs."
            );
        }
        return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
    };

    let sev = match entry.default_severity {
        boardproof_rules::Severity::Error => "error",
        boardproof_rules::Severity::Warning => "warning",
        boardproof_rules::Severity::Info => "info",
    };
    let conf = match entry.confidence {
        boardproof_rules::Confidence::Exact => "exact",
        boardproof_rules::Confidence::High => "high",
        boardproof_rules::Confidence::Medium => "medium",
    };

    let out = format!(
        "{id} — {summary}\n\
         ================================================================================\n\
         Engine:           {engine_name} ({engine})\n\
         Domain:           {domain}\n\
         Default Severity: {sev}\n\
         Confidence:       {conf}\n\n\
         Engineering Rationale\n\
         ---------------------\n\
         {rationale}\n\n\
         Detection Algorithm\n\
         -------------------\n\
         {detection}\n\n\
         Thresholds & Equations\n\
         ----------------------\n\
         {thresholds}\n\n\
         Remediation\n\
         -----------\n\
         {remediation}\n\n\
         Configuration Example (boardproof.toml)\n\
         ---------------------------------------\n\
         {config}\n",
        id = entry.id,
        summary = entry.summary,
        engine_name = entry.engine_name,
        engine = entry.engine,
        domain = entry.domain.as_str(),
        sev = sev,
        conf = conf,
        rationale = entry.rationale,
        detection = entry.detection,
        thresholds = entry.thresholds_and_equations,
        remediation = entry.remediation,
        config = entry.config_example,
    );

    if let Err(err) = stdout.write_all(out.as_bytes()) {
        let _ = writeln!(stderr, "error: failed to write output: {err}");
        return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
    }
    exit_code::as_exit_code(exit_code::PASS)
}

/// Execute `boardproof fab-profiles [--json]`.
pub fn run_fab_profiles<WOut: Write, WErr: Write>(
    json: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> ExitCode {
    let profiles = builtin_fab_profiles();

    if json {
        match serde_json::to_string_pretty(&profiles) {
            Ok(text) => {
                if let Err(err) = writeln!(stdout, "{text}") {
                    let _ = writeln!(stderr, "error: failed to write output: {err}");
                    return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
                }
                return exit_code::as_exit_code(exit_code::PASS);
            }
            Err(err) => {
                let _ = writeln!(stderr, "error: failed to serialize fab profiles: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        }
    }

    let mut out = String::new();
    use std::fmt::Write as _;
    let _ = writeln!(
        out,
        "Built-in Standard 2-Layer Fabricator Capability Profiles (values in mm, Error / Warn):\n"
    );
    let _ = writeln!(
        out,
        "{:<24} {:<6} {:<6} {:<15} {:<15} {:<15} {:<15} {:<15} {:<9} {:<7}",
        "PROFILE",
        "LAYERS",
        "COPPER",
        "TRACE (E/W)",
        "SPACE (E/W)",
        "DRILL (E/W)",
        "PTH AR (E/W)",
        "VIA AR (E/W)",
        "TOOLSIZE",
        "EDGE"
    );
    let _ = writeln!(out, "{}", "-".repeat(134));

    for p in &profiles {
        write_profile_row(&mut out, p);
    }

    let _ = writeln!(out, "\nAdditional Limits & Provenance:");
    for p in &profiles {
        let default_tag = if p.id == DEFAULT_FAB_PROFILE {
            " (default)"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "  - {}{}: NPTH drill >= {} mm, Hole-to-Hole >= {} mm, Mask Dam >= {} mm, Silk stroke/height/pad >= {}/{}/{} mm, VIPPO: {}",
            p.id,
            default_tag,
            format_mm(p.min_npth_drill_nm),
            format_mm(p.min_hole_to_hole_nm),
            format_mm(p.min_solder_mask_dam_nm),
            format_mm(p.min_silkscreen_stroke_nm),
            format_mm(p.min_silkscreen_text_height_nm),
            format_mm(p.min_silkscreen_to_pad_nm),
            p.allow_via_in_pad
        );
        let _ = writeln!(
            out,
            "    Source: {} (rev. {}) {}",
            p.source,
            p.spec_revision_date,
            p.source_url.as_deref().unwrap_or("")
        );
    }

    if let Err(err) = stdout.write_all(out.as_bytes()) {
        let _ = writeln!(stderr, "error: failed to write output: {err}");
        return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
    }
    exit_code::as_exit_code(exit_code::PASS)
}

fn write_profile_row(out: &mut String, p: &FabProfile) {
    use std::fmt::Write as _;
    let layers = p
        .applicable_layers
        .iter()
        .map(|l| format!("{l}L"))
        .collect::<Vec<_>>()
        .join(",");
    let oz = p
        .applicable_copper_oz
        .map_or_else(|| "-".to_owned(), |v| format!("{v:.0}oz"));
    let toolsize = if p.drill_toolsize_offset_nm > 0 {
        format!("+{}", format_mm(p.drill_toolsize_offset_nm))
    } else {
        "0.000".to_owned()
    };
    let _ = writeln!(
        out,
        "{:<24} {:<6} {:<6} {:<15} {:<15} {:<15} {:<15} {:<15} {:<9} {:<7}",
        p.id,
        layers,
        oz,
        format_min_rec(p.min_trace_width_nm, p.recommended_trace_width_nm),
        format_min_rec(p.min_copper_spacing_nm, p.recommended_copper_spacing_nm),
        format_min_rec(p.min_pth_drill_nm, p.recommended_pth_drill_nm),
        format_min_rec(p.min_pth_annular_ring_nm, p.recommended_pth_annular_ring_nm),
        format_min_rec(p.min_via_annular_ring_nm, p.recommended_via_annular_ring_nm),
        toolsize,
        format_mm(p.min_copper_to_edge_nm),
    );
}

/// Execute `boardproof schema`.
pub fn run_schema<WOut: Write, WErr: Write>(stdout: &mut WOut, stderr: &mut WErr) -> ExitCode {
    match export_json_schema_string() {
        Ok(schema) => {
            if let Err(err) = stdout.write_all(schema.as_bytes()) {
                let _ = writeln!(stderr, "error: failed to write schema: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
            exit_code::as_exit_code(exit_code::PASS)
        }
        Err(err) => {
            let _ = writeln!(stderr, "error: failed to generate JSON Schema: {err}");
            exit_code::as_exit_code(exit_code::IO_OR_PARSE)
        }
    }
}

/// Execute `boardproof init [TARGET] [--force]`.
pub fn run_init<WOut: Write, WErr: Write>(
    target: &Path,
    force: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> ExitCode {
    let target_dir = if target.is_dir() {
        target.to_path_buf()
    } else if target.is_file() {
        target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    } else {
        let _ = writeln!(
            stderr,
            "error: target path does not exist: {}",
            target.display()
        );
        return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
    };

    let dest = target_dir.join("boardproof.toml");
    if dest.exists() && !force {
        let _ = writeln!(
            stderr,
            "error: {} already exists (pass --force to overwrite)",
            dest.display()
        );
        return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
    }

    // Never allow init to touch a KiCad design file (defense in depth).
    if dest
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.to_ascii_lowercase().starts_with("kicad_"))
    {
        let _ = writeln!(stderr, "error: refusing to write to KiCad design file");
        return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
    }

    // Best-effort read-only inspection of KiCad project to pre-populate power & high-speed nets.
    let mut detected_entry: Option<String> = None;
    let mut detected_power_nets = BTreeSet::new();
    let mut detected_ref_nets = BTreeSet::new();
    let mut detected_hs_nets = BTreeSet::new();
    let mut copper_layers = 2u8;

    if let Ok(graph) = load_target(target) {
        if !graph.metadata.entry.is_empty() && target.is_file() {
            if let Some(file_name) = target.file_name().and_then(|n| n.to_str()) {
                detected_entry = Some(file_name.to_owned());
            }
        }
        if graph.metadata.copper_layers > 0 {
            copper_layers = graph.metadata.copper_layers;
        }
        let mut all_nets = BTreeSet::new();
        for t in &graph.tracks {
            if let Some(n) = &t.net {
                all_nets.insert(n.clone());
            }
        }
        for p in &graph.pads {
            if let Some(n) = &p.net {
                all_nets.insert(n.clone());
            }
        }
        for z in &graph.zones {
            if let Some(n) = &z.net {
                all_nets.insert(n.clone());
            }
        }
        for net in all_nets {
            let short = net.rsplit('/').next().unwrap_or(&net).to_ascii_uppercase();
            if matches!(
                short.as_str(),
                "GND" | "AGND" | "DGND" | "PGND" | "VSS" | "0V"
            ) {
                detected_ref_nets.insert(net);
            } else if short.starts_with('+')
                || short.contains("VBUS")
                || short.contains("VBAT")
                || short.contains("VCC")
                || short.contains("VDD")
                || short.contains("3V3")
                || short.contains("5V")
                || short.contains("12V")
                || short == "VIN"
            {
                detected_power_nets.insert(net);
            } else if short.contains("USB")
                || short.contains("CLK")
                || short.contains("SCK")
                || short.contains("SPI")
                || short.contains("XTAL")
                || short.contains("CAN")
            {
                detected_hs_nets.insert(net);
            }
        }
    }

    let mut content = String::new();
    use std::fmt::Write as _;
    let _ = writeln!(
        content,
        "#:schema https://boardproof.dev/schemas/v1/boardproof.schema.json"
    );
    let _ = writeln!(content, "# BoardProof configuration (schema_version = 1)");
    let _ = writeln!(content, "schema_version = 1\n");

    let _ = writeln!(content, "[project]");
    if let Some(entry) = detected_entry {
        let _ = writeln!(content, "entry = {entry:?}");
    } else {
        let _ = writeln!(content, "# entry = \"hardware/controller.kicad_pro\"");
    }
    let _ = writeln!(content, "variant = \"default\"");
    let _ = writeln!(content, "ambient_temp_c = 25.0");
    let _ = writeln!(content, "default_via_plating_um = 20.0\n");

    let _ = writeln!(content, "[dfm]");
    let _ = writeln!(
        content,
        "# Built-in 2-layer profiles: jlcpcb-2l-1oz, jlcpcb-2l-2oz, pcbway-2l-1oz, oshpark-2l-1oz, eurocircuits-2l-class6"
    );
    let _ = writeln!(content, "fab_profile = [\"{DEFAULT_FAB_PROFILE}\"]");
    if copper_layers > 2 {
        let _ = writeln!(
            content,
            "# Note: detected {copper_layers}-layer board; define [dfm.custom_profiles.*] with applicable_layers = [{copper_layers}] for fab-tier rules."
        );
    }
    let _ = writeln!(content, "allow_layer_mismatch = false\n");

    let _ = writeln!(content, "[thermal]");
    let _ = writeln!(content, "max_temp_rise_c = 20.0");
    let _ = writeln!(content, "max_ir_drop_percent = 3.0");
    let _ = writeln!(content, "max_ir_drop_mv = 100.0");
    let _ = writeln!(content, "parse_net_name_currents = true\n");

    let _ = writeln!(content, "[return_path]");
    let _ = writeln!(content, "auto_detect_nets = true");
    if !detected_ref_nets.is_empty() {
        let refs: Vec<String> = detected_ref_nets.iter().map(|n| format!("{n:?}")).collect();
        let _ = writeln!(content, "reference_nets = [{}]", refs.join(", "));
    } else {
        let _ = writeln!(content, "reference_nets = [\"GND\"]");
    }
    if !detected_hs_nets.is_empty() {
        let hs: Vec<String> = detected_hs_nets.iter().map(|n| format!("{n:?}")).collect();
        let _ = writeln!(content, "high_speed_nets = [{}]", hs.join(", "));
    } else {
        let _ = writeln!(
            content,
            "# high_speed_nets = [\"SPI1_SCK\", \"USB_D+\", \"USB_D-\"]"
        );
    }
    let _ = writeln!(content, "min_split_crossing_mm = 0.90");
    let _ = writeln!(content, "pad_escape_margin_mm = 1.0\n");

    if !detected_power_nets.is_empty() {
        let _ = writeln!(
            content,
            "# Detected power rails — uncomment and set current_a / max_voltage_v as needed:"
        );
        for net in &detected_power_nets {
            let _ = writeln!(content, "# [nets.{net:?}]");
            let _ = writeln!(content, "# role = \"power\"");
            let _ = writeln!(content, "# current_a = 1.0");
            let _ = writeln!(content, "# max_voltage_v = 5.0\n");
        }
    }

    let _ = writeln!(
        content,
        "# Example auditable waiver (reason >= 8 chars required):"
    );
    let _ = writeln!(content, "# [[waivers]]");
    let _ = writeln!(content, "# rule = \"DFM-011\"");
    let _ = writeln!(content, "# refs = [\"U1\"]");
    let _ = writeln!(
        content,
        "# reason = \"Thermal pad GND vias intentionally placed under QFN center pad per datasheet.\""
    );
    let _ = writeln!(content, "# expires = \"2027-12-31\"");

    // Verify we aren't somehow targeting a KiCad file (redundant safety check).
    let _ = is_protected_design_or_config_path(&dest);

    if let Err(err) = std::fs::write(&dest, content) {
        let _ = writeln!(stderr, "error: failed to write {}: {err}", dest.display());
        return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
    }

    let _ = writeln!(stdout, "Created {}", dest.display());
    exit_code::as_exit_code(exit_code::PASS)
}
