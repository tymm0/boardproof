//! `rustc`/`ruff`-inspired deterministic terminal report renderer.
//!
//! Wall-clock timings are strictly excluded from stdout to guarantee byte-for-byte
//! reproducibility across runs.

use std::fmt::Write as _;

use boardproof_rules::{Diagnostic, Severity};

use crate::{BoardStats, ReportV1, display_name_for_tool};

/// Rendering options for [`render_terminal`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalOptions {
    /// Emit ANSI escape sequences (resolved from `--color` + TTY + `NO_COLOR` in CLI).
    pub color: bool,
    /// Suppress non-error output (`-q`/`--quiet`).
    pub quiet: bool,
    /// Optional parsed board item counts shown in the header subtitle.
    pub stats: Option<BoardStats>,
    /// Optional copper weight label (e.g. `"1oz"`, `"2oz"`).
    pub copper_oz: Option<String>,
    /// Optional display title override (defaults to [`display_name_for_tool`]).
    pub display_name: Option<String>,
}

struct Ansi {
    reset: &'static str,
    bold: &'static str,
    dim: &'static str,
    red_bold: &'static str,
    yellow_bold: &'static str,
    cyan_bold: &'static str,
    cyan: &'static str,
    green_bold: &'static str,
}

impl Ansi {
    const fn new(enabled: bool) -> Self {
        if enabled {
            Self {
                reset: "\x1b[0m",
                bold: "\x1b[1m",
                dim: "\x1b[2m",
                red_bold: "\x1b[1;31m",
                yellow_bold: "\x1b[1;33m",
                cyan_bold: "\x1b[1;36m",
                cyan: "\x1b[36m",
                green_bold: "\x1b[1;32m",
            }
        } else {
            Self {
                reset: "",
                bold: "",
                dim: "",
                red_bold: "",
                yellow_bold: "",
                cyan_bold: "",
                cyan: "",
                green_bold: "",
            }
        }
    }
}

/// Render a [`ReportV1`] for terminal stdout with optional ANSI color and quiet filtering.
#[must_use]
pub fn render_terminal(report: &ReportV1, opts: &TerminalOptions) -> String {
    let ansi = Ansi::new(opts.color);
    let mut out = String::new();

    if !opts.quiet {
        let mut meta_parts = Vec::new();
        meta_parts.push(format!("KiCad {}", report.project.kicad_version_detected));
        if report.project.copper_layers > 0 {
            meta_parts.push(format!("{}L", report.project.copper_layers));
        }
        if let Some(oz) = opts.copper_oz.as_deref() {
            meta_parts.push(oz.to_owned());
        }
        let fabrication = report.project.fabrication_summary();
        if !fabrication.is_empty() {
            meta_parts.push(format!("Fab: {fabrication}"));
        }
        if report.project.variant != "default" && !report.project.variant.is_empty() {
            meta_parts.push(format!("Variant: {}", report.project.variant));
        }

        let brand = opts
            .display_name
            .as_deref()
            .unwrap_or_else(|| display_name_for_tool(&report.tool));
        let _ = writeln!(
            out,
            "{}{} v{}{} — {} ({})",
            ansi.bold,
            brand,
            report.tool.version,
            ansi.reset,
            report.project.entry,
            meta_parts.join(" | "),
        );

        if let Some(stats) = &opts.stats {
            let _ = writeln!(
                out,
                "{}Parsed {} footprints, {} tracks, {} vias, {} zones{}",
                ansi.dim, stats.footprints, stats.tracks, stats.vias, stats.zones, ansi.reset,
            );
        }

        if let Some(reason) = &report.project.return_path_skip_reason {
            let _ = writeln!(out, "{}note:{} {reason}", ansi.cyan_bold, ansi.reset);
        }
    }

    let visible: Vec<&Diagnostic> = report
        .diagnostics
        .iter()
        .filter(|d| !opts.quiet || d.severity == Severity::Error)
        .collect();

    for diag in &visible {
        if !out.is_empty() {
            out.push('\n');
        }
        write_diagnostic(&mut out, diag, &ansi);
    }

    if !opts.quiet {
        if !out.is_empty() {
            out.push('\n');
        }
        let err_word = if report.summary.errors == 1 {
            "error"
        } else {
            "errors"
        };
        let warn_word = if report.summary.warnings == 1 {
            "warning"
        } else {
            "warnings"
        };
        let summary_color = if report.summary.errors > 0 {
            ansi.red_bold
        } else if report.summary.warnings > 0 {
            ansi.yellow_bold
        } else {
            ansi.green_bold
        };
        let _ = writeln!(
            out,
            "{summary_color}Summary:{reset} {} {err_word}, {} {warn_word}, {} info ({} waived)",
            report.summary.errors,
            report.summary.warnings,
            report.summary.info,
            report.summary.waived,
            reset = ansi.reset,
        );
        let _ = writeln!(
            out,
            "{}Note: Engineering verification aid; does not replace qualified review or certified lab testing.{}",
            ansi.dim, ansi.reset,
        );
    }

    out
}

fn write_diagnostic(out: &mut String, diag: &Diagnostic, ansi: &Ansi) {
    let (level_str, level_color) = match diag.severity {
        Severity::Error => ("error", ansi.red_bold),
        Severity::Warning => ("warning", ansi.yellow_bold),
        Severity::Info => ("info", ansi.cyan_bold),
    };

    let _ = writeln!(
        out,
        "{level_color}{level_str}[{}]{reset}: {bold}{}{reset}",
        diag.rule_id,
        diag.title,
        bold = ansi.bold,
        reset = ansi.reset,
    );

    // Location line
    let file_loc = match diag.location.line {
        Some(line) => format!("{}:{line}", diag.location.file),
        None => diag.location.file.clone(),
    };

    let scope_detail = format_scope_detail(diag);
    if scope_detail.is_empty() {
        let _ = writeln!(out, "  {}-->{} {file_loc}", ansi.cyan, ansi.reset);
    } else {
        let _ = writeln!(
            out,
            "  {}-->{} {file_loc}  ({scope_detail})",
            ansi.cyan, ansi.reset
        );
    }

    // Refs & Nets context line
    let mut context_parts = Vec::new();
    if !diag.refs.is_empty() {
        let label = if diag.refs.len() == 1 { "Ref" } else { "Refs" };
        context_parts.push(format!("{label}: {}", diag.refs.join(", ")));
    }
    if !diag.nets.is_empty() {
        let label = if diag.nets.len() == 1 { "Net" } else { "Nets" };
        context_parts.push(format!("{label}: {}", diag.nets.join(", ")));
    }
    if !context_parts.is_empty() {
        let _ = writeln!(
            out,
            "   {}|{} {}",
            ansi.cyan,
            ansi.reset,
            context_parts.join(" | ")
        );
    }

    if !diag.message.is_empty() && diag.message != diag.title {
        let _ = writeln!(
            out,
            "   {}|{} Detail: {}",
            ansi.cyan, ansi.reset, diag.message
        );
    }

    if !diag.remediation.is_empty() {
        let _ = writeln!(
            out,
            "   {}|{} {}Fix:{} {}",
            ansi.cyan, ansi.reset, ansi.green_bold, ansi.reset, diag.remediation
        );
    }
}

fn format_scope_detail(diag: &Diagnostic) -> String {
    let scope = diag.location.scope.as_str();
    let scope_label = if scope.is_empty() {
        String::new()
    } else if scope.starts_with('/') {
        format!("Sheet: {scope}")
    } else if scope == "waivers" {
        "Config: waivers".to_owned()
    } else {
        format!("Layer: {scope}")
    };

    match (
        scope_label.is_empty(),
        diag.location.x_mm,
        diag.location.y_mm,
    ) {
        (false, Some(x), Some(y)) => format!("{scope_label} @ {x:.2} mm, {y:.2} mm"),
        (false, _, _) => scope_label,
        (true, Some(x), Some(y)) => format!("{x:.2} mm, {y:.2} mm"),
        (true, _, _) => String::new(),
    }
}
