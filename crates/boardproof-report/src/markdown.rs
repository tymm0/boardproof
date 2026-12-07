//! Deterministic GitHub-Flavored Markdown (GFM) summary report renderer.

use std::fmt::Write as _;

use boardproof_rules::{Severity, WaiverSource};

use crate::{ReportV1, RunStatus};

fn escape_md_cell(raw: &str) -> String {
    raw.replace('|', "\\|").replace('\r', "").replace('\n', " ")
}

fn severity_badge(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "ERROR",
        Severity::Warning => "WARNING",
        Severity::Info => "INFO",
    }
}

fn engine_display_name(id: &str) -> &str {
    match id {
        "ee" => "Semantic EE (`ee`)",
        "dfm" => "Multi-Fab DFM (`dfm`)",
        "thm" => "Thermal (`thm`)",
        "rp" => "2L Return Path (`rp`)",
        "config" => "Waiver Audit (`config`)",
        other => other,
    }
}

/// Render a [`ReportV1`] as deterministic GitHub-Flavored Markdown.
#[must_use]
pub fn render_markdown(report: &ReportV1) -> String {
    let mut out = String::new();

    let status_text = match report.summary.status {
        RunStatus::Pass => "PASS",
        RunStatus::Fail => "FAIL",
    };

    let _ = writeln!(out, "## BoardProof Verification Report — **{status_text}**");
    let _ = writeln!(out);

    let fabs = if report.project.fab_profiles.is_empty() {
        "—".to_owned()
    } else {
        report
            .project
            .fab_profiles
            .iter()
            .map(|f| format!("`{}`", escape_md_cell(f)))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let _ = writeln!(out, "| Property | Value |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(
        out,
        "| **Project** | `{}` |",
        escape_md_cell(&report.project.entry)
    );
    let _ = writeln!(
        out,
        "| **KiCad Version** | `{}` |",
        escape_md_cell(&report.project.kicad_version_detected)
    );
    let _ = writeln!(
        out,
        "| **Copper Layers** | `{}` |",
        report.project.copper_layers
    );
    let _ = writeln!(
        out,
        "| **Variant** | `{}` |",
        escape_md_cell(&report.project.variant)
    );
    let _ = writeln!(out, "| **Fab Profiles** | {fabs} |");
    let _ = writeln!(
        out,
        "| **BoardProof** | `v{}` (`{}`) |",
        report.tool.version, report.tool.license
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
            engine_display_name(engine_id),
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
            let loc = match (diag.location.line, diag.location.x_mm, diag.location.y_mm) {
                (Some(line), Some(x), Some(y)) => {
                    format!(
                        "`{}:{line}` ({} @ {x:.2}, {y:.2} mm)",
                        diag.location.file, diag.location.scope
                    )
                }
                (Some(line), _, _) => {
                    format!("`{}:{line}` ({})", diag.location.file, diag.location.scope)
                }
                (None, Some(x), Some(y)) => {
                    format!(
                        "`{}` ({} @ {x:.2}, {y:.2} mm)",
                        diag.location.file, diag.location.scope
                    )
                }
                (None, _, _) => {
                    format!("`{}` ({})", diag.location.file, diag.location.scope)
                }
            };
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
                "| **{}** | `{}` | {} | {} | {} | {} |",
                severity_badge(diag.severity),
                escape_md_cell(&diag.rule_id),
                escape_md_cell(&loc),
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
                    "| `{}` | {} | {} | {} | {} | {} |",
                    escape_md_cell(&diag.rule_id),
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
    let _ = writeln!(out, "*{}*", report.disclaimer);

    out
}
