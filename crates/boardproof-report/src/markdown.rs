//! Deterministic GitHub-Flavored Markdown (GFM) summary report renderer.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use boardproof_rules::{Severity, WaiverSource};

use crate::{ReportV1, RunStatus, display_name_for_tool};

/// Options customizing Markdown report rendering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkdownOptions {
    /// Optional display title override (defaults to [`display_name_for_tool`]).
    pub display_name: Option<String>,
    /// Optional map of engine ID -> human-readable engine display name for additional engines.
    pub engine_names: BTreeMap<String, String>,
}

fn escape_md_cell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut previous = None;
    while let Some(c) = chars.next() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => {
                let _ = chars.next_if_eq(&'\n');
                out.push(' ');
            }
            '\n' => out.push(' '),
            '_' if previous.is_some_and(char::is_alphanumeric)
                && chars.peek().is_some_and(|v| v.is_alphanumeric()) =>
            {
                out.push(c)
            }
            '\\' | '|' | '\x60' | '[' | ']' | '*' | '_' | '~' => {
                write!(out, "&#{};", u32::from(c)).expect("writing to a String");
            }
            _ => out.push(c),
        }
        previous = Some(c);
    }
    out
}

fn code_span(raw: &str) -> String {
    if raw.is_empty() || raw.contains(['\x60', '|', '\n', '\r']) || raw.trim() != raw {
        format!("<code>{}</code>", escape_md_cell(raw))
    } else {
        format!("\x60{raw}\x60")
    }
}

fn severity_badge(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "ERROR",
        Severity::Warning => "WARNING",
        Severity::Info => "INFO",
    }
}

fn engine_display_name(id: &str, engine_names: &BTreeMap<String, String>) -> String {
    match id {
        "ee" => "Semantic EE (`ee`)".to_owned(),
        "dfm" => "Multi-Fab DFM (`dfm`)".to_owned(),
        "thm" => "Thermal (`thm`)".to_owned(),
        "rp" => "2L Return Path (`rp`)".to_owned(),
        "config" => "Waiver Audit (`config`)".to_owned(),
        other => match engine_names.get(other) {
            Some(display) => format!("{} ({})", escape_md_cell(display), code_span(other)),
            None => escape_md_cell(other),
        },
    }
}

/// Render a [`ReportV1`] as deterministic GitHub-Flavored Markdown with default options.
#[must_use]
pub fn render_markdown(report: &ReportV1) -> String {
    render_markdown_with_options(report, &MarkdownOptions::default())
}

/// Render a [`ReportV1`] as deterministic GitHub-Flavored Markdown using explicit [`MarkdownOptions`].
#[must_use]
pub fn render_markdown_with_options(report: &ReportV1, options: &MarkdownOptions) -> String {
    let mut out = String::new();
    let brand = options
        .display_name
        .as_deref()
        .unwrap_or_else(|| display_name_for_tool(&report.tool));
    let brand_cell = escape_md_cell(brand);

    let status_text = match report.summary.status {
        RunStatus::Pass => "PASS",
        RunStatus::Fail => "FAIL",
    };

    let _ = writeln!(
        out,
        "## {brand_cell} Verification Report — **{status_text}**"
    );
    let _ = writeln!(out);

    let fabs = if report.project.fab_profiles.is_empty() {
        "—".to_owned()
    } else {
        report
            .project
            .fab_profiles
            .iter()
            .map(|f| code_span(f))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let _ = writeln!(out, "| Property | Value |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(
        out,
        "| **Project** | {} |",
        code_span(&report.project.entry)
    );
    let _ = writeln!(
        out,
        "| **KiCad Version** | {} |",
        code_span(&report.project.kicad_version_detected)
    );
    let _ = writeln!(
        out,
        "| **Copper Layers** | `{}` |",
        report.project.copper_layers
    );
    let _ = writeln!(
        out,
        "| **Variant** | {} |",
        code_span(&report.project.variant)
    );
    let _ = writeln!(out, "| **Fab Profiles** | {fabs} |");
    if let Some(process) = &report.project.silkscreen {
        let _ = writeln!(out, "| **Silkscreen** | {} |", code_span(process));
    }
    if let Some(note) = &report.project.fab_note {
        let _ = writeln!(out, "| **Fabrication settings** | {} |", code_span(note));
    }
    let _ = writeln!(
        out,
        "| **{brand_cell}** | {} ({}) |",
        code_span(&format!("v{}", report.tool.version)),
        code_span(&report.tool.license)
    );
    let _ = writeln!(out);

    if let Some(reason) = &report.project.return_path_skip_reason {
        let _ = writeln!(out, "> **Note:** {reason}");
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "### Summary");
    let _ = writeln!(out);
    let _ = writeln!(out, "| Errors | Warnings | Info | Waived |");
    let _ = writeln!(out, "| :---: | :---: | :---: | :---: |");
    let _ = writeln!(
        out,
        "| {} | {} | {} | {} |",
        report.summary.errors, report.summary.warnings, report.summary.info, report.summary.waived
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "### Breakdown by Engine");
    let _ = writeln!(out);
    let _ = writeln!(out, "| Engine | Errors | Warnings | Info |");
    let _ = writeln!(out, "| :--- | :---: | :---: | :---: |");
    for (engine_id, counts) in &report.summary.by_engine {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} |",
            engine_display_name(engine_id, &options.engine_names),
            counts.errors,
            counts.warnings,
            counts.info
        );
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "### Findings");
    let _ = writeln!(out);
    if report.diagnostics.is_empty() {
        let _ = writeln!(out, "No active issues found.");
    } else {
        let _ = writeln!(
            out,
            "| Severity | Rule | Location | Refs / Nets | Summary | Fix |"
        );
        let _ = writeln!(out, "| :---: | :---: | :--- | :--- | :--- | :--- |");
        for diag in &report.diagnostics {
            let file = match diag.location.line {
                Some(line) => format!("{}:{line}", diag.location.file),
                None => diag.location.file.clone(),
            };
            let scope = escape_md_cell(&diag.location.scope);
            let coords = match (diag.location.x_mm, diag.location.y_mm) {
                (Some(x), Some(y)) => format!(" @ {x:.2}, {y:.2} mm"),
                _ => String::new(),
            };
            let loc = format!("{} ({scope}{coords})", code_span(&file));
            let mut targets = Vec::new();
            if !diag.refs.is_empty() {
                targets.push(diag.refs.join(", "));
            }
            if !diag.nets.is_empty() {
                targets.push(diag.nets.join(", "));
            }
            let target_col = if targets.is_empty() {
                "—".to_owned()
            } else {
                escape_md_cell(&targets.join(" / "))
            };
            let summary = if diag.message.is_empty() {
                diag.title.clone()
            } else {
                format!("{}: {}", diag.title, diag.message)
            };
            let _ = writeln!(
                out,
                "| **{}** | {} | {} | {} | {} | {} |",
                severity_badge(diag.severity),
                code_span(&diag.rule_id),
                loc,
                target_col,
                escape_md_cell(&summary),
                escape_md_cell(&diag.remediation),
            );
        }
    }
    let _ = writeln!(out);

    if !report.waived_diagnostics.is_empty() {
        let _ = writeln!(
            out,
            "<details>\n<summary>Waived Findings Audit ({})</summary>\n",
            report.waived_diagnostics.len()
        );
        let _ = writeln!(
            out,
            "| Rule | Refs / Nets | Source | Author | Expires | Reason |"
        );
        let _ = writeln!(out, "| :---: | :--- | :---: | :--- | :---: | :--- |");
        for diag in &report.waived_diagnostics {
            let mut targets = Vec::new();
            if !diag.refs.is_empty() {
                targets.push(diag.refs.join(", "));
            }
            if !diag.nets.is_empty() {
                targets.push(diag.nets.join(", "));
            }
            let target_col = if targets.is_empty() {
                "—".to_owned()
            } else {
                escape_md_cell(&targets.join(" / "))
            };
            if let Some(waiver) = &diag.waiver {
                let src = match waiver.source {
                    WaiverSource::ConfigFile => "`boardproof.toml`",
                    WaiverSource::InlineProperty => "`BoardProof_Ignore`",
                };
                let author = waiver.author.as_deref().unwrap_or("—");
                let expires = waiver.expires.as_deref().unwrap_or("—");
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {} | {} |",
                    code_span(&diag.rule_id),
                    target_col,
                    src,
                    escape_md_cell(author),
                    escape_md_cell(expires),
                    escape_md_cell(&waiver.reason),
                );
            }
        }
        let _ = writeln!(out, "\n</details>\n");
    }

    let _ = writeln!(out, "---");
    let _ = writeln!(out, "*{}*", escape_md_cell(&report.disclaimer));

    out
}
