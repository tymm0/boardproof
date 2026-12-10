const MAX_INLINE_FINDINGS = 25;
const MAX_COMMENT_CHARS = 64_000;

/**
 * Normalize a target path to forward slashes and strip leading `./` so
 * variant-scoped PR comment markers match identically across OSes.
 */
export function normalizeMarkerToken(raw, fallback) {
  const cleaned = String(raw || "")
    .trim()
    .replace(/\\/g, "/")
    .replace(/^\.\//, "")
    .replace(/-->/g, "--")
    .replace(/[\r\n]/g, " ");
  return cleaned || fallback;
}

/**
 * Build the variant-scoped HTML comment marker embedded at the top of every
 * PR comment so multi-variant matrix jobs update their own comment in place.
 */
export function buildCommentMarker(target, variant) {
  const t = normalizeMarkerToken(target, ".");
  const v = normalizeMarkerToken(variant, "default");
  return `<!-- boardproof-ci-report:${t}:${v} -->`;
}

export function escapeMdCell(raw) {
  return String(raw ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\r?\n/g, " ")
    .replace(/\|/g, "&#124;")
    .replace(/`/g, "&#96;");
}

function plural(n, singular, pluralForm = `${singular}s`) {
  return `${n} ${n === 1 ? singular : pluralForm}`;
}

function engineLabel(id) {
  switch (id) {
    case "ee":
      return "Semantic EE (`ee`)";
    case "dfm":
      return "Multi-Fab DFM (`dfm`)";
    case "thm":
      return "Thermal (`thm`)";
    case "rp":
      return "2L Return Path (`rp`)";
    case "config":
      return "Waiver Audit (`config`)";
    default:
      return escapeMdCell(id);
  }
}

function formatLocation(loc) {
  if (!loc) return "—";
  const scope = escapeMdCell(loc.scope || loc.file || "board");
  if (typeof loc.x_mm === "number" && typeof loc.y_mm === "number") {
    return `${scope} @ ${loc.x_mm.toFixed(2)}, ${loc.y_mm.toFixed(2)} mm`;
  }
  if (typeof loc.line === "number" && loc.file) {
    return `<code>${escapeMdCell(loc.file)}:${loc.line}</code> (${scope})`;
  }
  return scope;
}

function formatRefsNets(diag) {
  const parts = [];
  if (Array.isArray(diag.refs) && diag.refs.length > 0) {
    parts.push(diag.refs.join(", "));
  }
  if (Array.isArray(diag.nets) && diag.nets.length > 0) {
    parts.push(diag.nets.join(", "));
  }
  return parts.length > 0 ? escapeMdCell(parts.join(" / ")) : "—";
}

function renderFindingRow(diag) {
  const sev = String(diag.severity || "info").toUpperCase();
  const rule = `<code>${escapeMdCell(diag.rule_id)}</code>`;
  const loc = formatLocation(diag.location);
  const refsNets = formatRefsNets(diag);
  const summary = diag.message
    ? `${diag.title}: ${diag.message}`
    : diag.title || "";
  const fix = diag.remediation ? ` <em>Fix:</em> ${escapeMdCell(diag.remediation)}` : "";
  return `| ${rule} | **${sev}** | ${loc} | ${refsNets} | ${escapeMdCell(summary)}${fix} |`;
}

/**
 * Render the GitHub Action PR Comment / Step Summary Markdown body from a
 * parsed `boardproof.report.v1` JSON object.
 */
export function renderActionMarkdown(report, options = {}) {
  const project = report.project || {};
  const summary = report.summary || {};
  const diagnostics = Array.isArray(report.diagnostics) ? report.diagnostics : [];
  const waivedDiagnostics = Array.isArray(report.waived_diagnostics)
    ? report.waived_diagnostics
    : [];

  const target = options.target || project.entry || ".";
  const variant = options.variant || project.variant || "default";
  const marker = buildCommentMarker(target, variant);

  const errors = Number(summary.errors || 0);
  const warnings = Number(summary.warnings || 0);
  const waived = Number(summary.waived || 0);
  const passed = String(summary.status || "").toLowerCase() === "pass";

  const headline = passed
    ? `✅ **BoardProof Passed** (variant: \`${variant}\`) — ${plural(errors, "error")}, ${plural(warnings, "warning")} (${waived} waived)`
    : `❌ **BoardProof Verification Failed** (variant: \`${variant}\`) — ${plural(errors, "error")}, ${plural(warnings, "warning")} (${waived} waived)`;

  const fabs =
    Array.isArray(project.fab_profiles) && project.fab_profiles.length > 0
      ? project.fab_profiles.map((f) => `\`${escapeMdCell(f)}\``).join(", ")
      : "—";

  const lines = [
    marker,
    `## ${headline}`,
    "",
    "| Project | Variant | KiCad | Layers | Fab Profile(s) |",
    "| :--- | :---: | :---: | :---: | :--- |",
    `| \`${escapeMdCell(project.entry || target)}\` | \`${escapeMdCell(variant)}\` | \`${escapeMdCell(project.kicad_version_detected || "—")}\` | \`${project.copper_layers ?? 0}L\` | ${fabs} |`,
    "",
  ];

  if (project.silkscreen) {
    lines.push(`Silkscreen: ${escapeMdCell(project.silkscreen)}`, "");
  }
  if (project.fab_note) {
    lines.push(escapeMdCell(project.fab_note), "");
  }
  if (project.return_path_skip_reason) {
    lines.push(`> **Note:** ${escapeMdCell(project.return_path_skip_reason)}`, "");
  }
  if (Array.isArray(project.stale_zones) && project.stale_zones.length > 0) {
    lines.push(
      `> **Warning:** Stale copper zones detected: ${escapeMdCell(project.stale_zones.join(", "))}`,
      "",
    );
  }
  if (Array.isArray(project.unfilled_zones) && project.unfilled_zones.length > 0) {
    lines.push(
      `> **Warning:** Unfilled copper zones detected: ${escapeMdCell(project.unfilled_zones.join(", "))}`,
      "",
    );
  }

  // Engine Breakdown Table (canonical order: ee, dfm, thm, rp, plus any extra keys).
  const byEngine = summary.by_engine || {};
  const orderedEngines = ["ee", "dfm", "thm", "rp"];
  for (const k of Object.keys(byEngine).sort()) {
    if (!orderedEngines.includes(k)) orderedEngines.push(k);
  }

  lines.push(
    "### Engine Breakdown",
    "",
    "| Engine | Errors | Warnings | Info | Status |",
    "| :--- | :---: | :---: | :---: | :---: |",
  );
  for (const eng of orderedEngines) {
    const counts = byEngine[eng] || { errors: 0, warnings: 0, info: 0 };
    const coverage = project.engine_coverage?.[eng];
    let status = "—";
    if (counts.errors > 0) status = "FAIL";
    else if (counts.warnings > 0) status = "WARN";
    else if (coverage === "executed") status = "PASS";
    if (["disabled", "skipped", "partial"].includes(coverage)) {
      const label = coverage.toUpperCase();
      status = status === "—" ? label : `${status} (${label})`;
    }
    lines.push(
      `| ${engineLabel(eng)} | ${counts.errors} | ${counts.warnings} | ${counts.info} | **${status}** |`,
    );
  }
  lines.push("");

  // Findings Table (top 25 inline; remaining collapsed in <details>).
  lines.push("### Findings", "");
  if (diagnostics.length === 0) {
    lines.push("No active issues found.", "");
  } else {
    const header = [
      "| Rule | Severity | Location | Refs / Nets | Message & Fix |",
      "| :---: | :---: | :--- | :--- | :--- |",
    ];
    const inlineRows = diagnostics.slice(0, MAX_INLINE_FINDINGS).map(renderFindingRow);
    lines.push(...header, ...inlineRows, "");

    if (diagnostics.length > MAX_INLINE_FINDINGS) {
      const remaining = diagnostics.slice(MAX_INLINE_FINDINGS);
      lines.push(
        `<details>`,
        `<summary>Show all ${diagnostics.length} findings (${remaining.length} more)</summary>`,
        "",
        ...header,
        ...remaining.map(renderFindingRow),
        "",
        `</details>`,
        "",
      );
    }
  }

  // Waived Findings Collapsible Audit Block.
  if (waivedDiagnostics.length > 0) {
    lines.push(
      "<details>",
      `<summary>Waived Findings Audit (${waivedDiagnostics.length})</summary>`,
      "",
      "| Rule | Scope | Reason | Author / Source | Expires |",
      "| :---: | :--- | :--- | :--- | :---: |",
    );
    for (const diag of waivedDiagnostics) {
      const w = diag.waiver || {};
      const source =
        w.source === "inline_property" ? "BoardProof_Ignore" : "boardproof.toml";
      const author = w.author ? `${w.author} (${source})` : source;
      lines.push(
        `| <code>${escapeMdCell(diag.rule_id)}</code> | ${escapeMdCell(diag.location?.scope || "—")} | ${escapeMdCell(w.reason || "—")} | ${escapeMdCell(author)} | ${escapeMdCell(w.expires || "—")} |`,
      );
    }
    lines.push("", "</details>", "");
  }

  // Footer: artifact link + engineering disclaimer.
  const footerLines = ["---"];
  if (options.artifactName) {
    if (options.artifactUrl) {
      footerLines.push(
        `Interactive HTML/SVG Board Report: [${escapeMdCell(options.artifactName)}](${options.artifactUrl})`,
      );
    } else if (options.runUrl) {
      footerLines.push(
        `Interactive HTML/SVG Board Report: download artifact \`${escapeMdCell(options.artifactName)}\` from the [workflow run](${options.runUrl})`,
      );
    }
  }
  const disclaimer =
    report.disclaimer ||
    "BoardProof is a deterministic engineering screening aid and does not replace qualified electrical engineering review, physical prototyping, or regulatory compliance testing.";
  footerLines.push(`<sub>${escapeMdCell(disclaimer)}</sub>`);

  let body = [...lines, ...footerLines].join("\n") + "\n";

  // Respect GitHub's 65,536-character PR comment body ceiling cleanly.
  if (body.length > MAX_COMMENT_CHARS) {
    const footerBlock = "\n" + footerLines.join("\n") + "\n";
    const notice =
      "\n\n> **Note:** Additional findings were truncated to stay within GitHub's comment size limit. Download the JSON or HTML/SVG report artifact for the complete list.\n";
    const budget = MAX_COMMENT_CHARS - footerBlock.length - notice.length;
    let truncated = body.slice(0, Math.max(512, budget));
    const lastNl = truncated.lastIndexOf("\n");
    if (lastNl > 0) truncated = truncated.slice(0, lastNl);
    // Close any open <details> block cleanly before appending notice + footer.
    const opens = (truncated.match(/<details>/g) || []).length;
    const closes = (truncated.match(/<\/details>/g) || []).length;
    if (opens > closes) {
      truncated += "\n\n</details>".repeat(opens - closes);
    }
    body = truncated + notice + footerBlock;
  }

  return body;
}
