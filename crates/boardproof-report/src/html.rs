//! Standalone zero-CDN offline HTML summary report stub (full interactive SVG viewer lands in Phase 9).

use std::fmt::Write as _;

use boardproof_rules::Severity;

use crate::{ReportV1, RunStatus};

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn finding_detail(d: &boardproof_rules::Diagnostic) -> String {
    let mut text = format!("<strong>{}</strong>", escape_html(&d.title));
    if !d.message.is_empty() {
        text.push(' ');
        text.push_str(&escape_html(&d.message));
    }
    text
}

/// Render a deterministic, strictly offline (zero external CDN links) HTML summary report.
#[must_use]
pub fn render_html_stub(report: &ReportV1) -> String {
    let status_label = match report.summary.status {
        RunStatus::Pass => "PASS",
        RunStatus::Fail => "FAIL",
    };
    let status_class = match report.summary.status {
        RunStatus::Pass => "pass",
        RunStatus::Fail => "fail",
    };

    let mut rows = String::new();
    if report.diagnostics.is_empty() {
        rows.push_str("<tr><td colspan=\"5\">No active issues found.</td></tr>");
    } else {
        for diag in &report.diagnostics {
            let sev = match diag.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            let loc = match diag.location.line {
                Some(line) => format!("{}:{line} ({})", diag.location.file, diag.location.scope),
                None => format!("{} ({})", diag.location.file, diag.location.scope),
            };
            let tooltip = boardproof_rules::find_rule_catalog(&diag.rule_id)
                .filter(|entry| entry.engine == "thm")
                .map(|entry| format!(" title=\"{}\"", escape_html(entry.thresholds_and_equations)))
                .unwrap_or_default();
            let _ = writeln!(
                rows,
                "<tr><td><span class=\"badge {sev}\">{sev}</span></td><td><code{tooltip}>{}</code></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&diag.rule_id),
                escape_html(&loc),
                finding_detail(diag),
                escape_html(&diag.remediation),
            );
        }
    }

    let mut waived_section = String::new();
    if !report.waived_diagnostics.is_empty() {
        waived_section.push_str("<h2>Waived Findings Audit</h2><table><thead><tr><th>Rule</th><th>Scope</th><th>Detail</th><th>Reason</th><th>Expires</th></tr></thead><tbody>");
        for diag in &report.waived_diagnostics {
            if let Some(w) = &diag.waiver {
                let _ = writeln!(
                    waived_section,
                    "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    escape_html(&diag.rule_id),
                    escape_html(&diag.location.scope),
                    finding_detail(diag),
                    escape_html(&w.reason),
                    escape_html(w.expires.as_deref().unwrap_or("—")),
                );
            }
        }
        waived_section.push_str("</tbody></table>");
    }

    format!(
        "<!DOCTYPE html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n\
<title>BoardProof Report — {entry}</title>\n\
<style>\n\
body{{font-family:system-ui,-apple-system,sans-serif;margin:2rem;color:#111827;background:#f9fafb;}}\n\
header{{display:flex;align-items:center;gap:1rem;margin-bottom:1.5rem;}}\n\
.badge{{display:inline-block;padding:0.15rem 0.5rem;border-radius:4px;font-weight:600;font-size:0.8rem;text-transform:uppercase;}}\n\
.pass{{background:#dcfce7;color:#166534;}}.fail{{background:#fee2e2;color:#991b1b;}}\n\
.error{{background:#fee2e2;color:#991b1b;}}.warning{{background:#fef3c7;color:#92400e;}}.info{{background:#e0f2fe;color:#075985;}}\n\
table{{width:100%;border-collapse:collapse;background:#fff;margin:1rem 0;}}\n\
th,td{{border:1px solid #e5e7eb;padding:0.5rem 0.75rem;text-align:left;vertical-align:top;}}\n\
th{{background:#f3f4f6;}}\n\
footer{{margin-top:2rem;font-size:0.85rem;color:#4b5563;}}\n\
</style>\n\
</head>\n\
<body>\n\
<header><h1>BoardProof v{version}</h1><span class=\"badge {status_class}\">{status_label}</span></header>\n\
<p><strong>Project:</strong> <code>{entry}</code> | <strong>KiCad:</strong> {kicad} | <strong>Layers:</strong> {layers} | <strong>Variant:</strong> {variant} | <strong>Fabs:</strong> {fabs}</p>\n\
<p><strong>Summary:</strong> {errors} errors, {warnings} warnings, {info} info ({waived} waived)</p>\n\
<h2>Findings</h2>\n\
<table><thead><tr><th>Severity</th><th>Rule</th><th>Location</th><th>Detail</th><th>Fix</th></tr></thead><tbody>\n\
{rows}</tbody></table>\n\
{waived_section}\n\
<footer>{disclaimer}</footer>\n\
</body>\n\
</html>\n",
        entry = escape_html(&report.project.entry),
        version = escape_html(&report.tool.version),
        status_class = status_class,
        status_label = status_label,
        kicad = escape_html(&report.project.kicad_version_detected),
        layers = report.project.copper_layers,
        variant = escape_html(&report.project.variant),
        fabs = escape_html(&report.project.fab_profiles.join(", ")),
        errors = report.summary.errors,
        warnings = report.summary.warnings,
        info = report.summary.info,
        waived = report.summary.waived,
        rows = rows,
        waived_section = waived_section,
        disclaimer = escape_html(&report.disclaimer),
    )
}
