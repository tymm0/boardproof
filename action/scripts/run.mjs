import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { writeGitHubOutput } from "./install.mjs";
import { normalizeMarkerToken, renderActionMarkdown } from "./markdown.mjs";

export function defaultArtifactName(target, variant) {
  const entry = normalizeMarkerToken(target, ".");
  const label = entry === "." ? "project" : path.posix.basename(entry);
  const slug = (s) => s.replace(/[^a-zA-Z0-9._-]+/g, "-").slice(0, 60);
  // Retain identity when paths share a basename or sanitization merges two labels.
  const hash = createHash("sha256").update(JSON.stringify([entry, variant])).digest("hex");
  return `boardproof-report-${slug(label)}-${slug(variant)}-${hash.slice(0, 12)}`;
}

export function parseBool(raw, defaultValue = false) {
  if (raw === undefined || raw === null || String(raw).trim() === "") {
    return defaultValue;
  }
  const lower = String(raw).trim().toLowerCase();
  if (lower === "true" || lower === "1" || lower === "yes") return true;
  if (lower === "false" || lower === "0" || lower === "no") return false;
  throw new Error(`Invalid boolean input value: "${raw}"`);
}

/**
 * Construct safe `argv` array for `boardproof check` without shell interpolation.
 */
export function buildCheckArgs(inputs, outPaths) {
  const target = (inputs.target || ".").trim() || ".";
  const args = [
    "check",
    target,
    "--color",
    "never",
    "--format",
    "terminal",
    "--json-out",
    outPaths.jsonPath,
    "--sarif-out",
    outPaths.sarifPath,
    "--html-out",
    outPaths.htmlPath,
  ];

  if (inputs.reportRoot) {
    args.push("--report-root", inputs.reportRoot);
  }
  if (inputs.config) {
    args.push("--config", inputs.config);
  }
  if (inputs.fab) {
    args.push("--fab", inputs.fab);
  }
  if (inputs.silkscreen) {
    args.push("--silkscreen", inputs.silkscreen);
  }
  if (inputs.fabProfile) {
    args.push("--fab-profile", inputs.fabProfile);
  }
  if (inputs.engines) {
    args.push("--engines", inputs.engines);
  }
  if (inputs.variant) {
    args.push("--variant", inputs.variant);
  }
  if (inputs.asOf) {
    args.push("--as-of", inputs.asOf);
  }
  if (inputs.failOn) {
    args.push("--fail-on", inputs.failOn);
  }
  return args;
}

/**
 * Execute `boardproof check` in strict runner-local mode by default, emitting
 * outputs to `GITHUB_OUTPUT` and only logging/publishing when explicitly opted in.
 */
export function runCheck(options = {}) {
  const env = options.env || process.env;
  const binaryPath = options.binaryPath || (env.BOARDPROOF_BIN || "").trim();
  if (!binaryPath) {
    throw new Error("Missing BoardProof binary path (BOARDPROOF_BIN)");
  }

  const inputs = {
    target: (env.INPUT_TARGET || ".").trim() || ".",
    reportRoot: env.GITHUB_WORKSPACE || ".",
    config: (env.INPUT_CONFIG || "").trim(),
    fab: (env.INPUT_FAB || "").trim(),
    silkscreen: (env.INPUT_SILKSCREEN || "").trim(),
    fabProfile: (env.INPUT_FAB_PROFILE || "").trim(),
    engines: (env.INPUT_ENGINES || "ee,dfm,thm,rp").trim(),
    variant: (env.INPUT_VARIANT || "").trim(),
    asOf: (env.INPUT_AS_OF || "").trim(),
    failOn: (env.INPUT_FAIL_ON || "error").trim() || "error",
    logFindings: parseBool(env.INPUT_LOG_FINDINGS, false),
    writeStepSummary: parseBool(env.INPUT_WRITE_STEP_SUMMARY, false),
    postPrComment: parseBool(env.INPUT_POST_PR_COMMENT, false),
    uploadHtmlArtifact: parseBool(env.INPUT_UPLOAD_HTML_ARTIFACT, false),
    artifactName: (env.INPUT_ARTIFACT_NAME || "").trim(),
  };

  const tempBase = (env.RUNNER_TEMP || "").trim() || os.tmpdir();
  const reportDir = fs.mkdtempSync(path.join(tempBase, "boardproof-out-"));
  const outPaths = {
    jsonPath: path.join(reportDir, "boardproof-report.json"),
    sarifPath: path.join(reportDir, "boardproof-report.sarif"),
    htmlPath: path.join(reportDir, "boardproof-report.html"),
  };

  const args = buildCheckArgs(inputs, outPaths);
  const proc = spawnSync(binaryPath, args, {
    cwd: options.cwd || process.cwd(),
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });

  if (proc.error) {
    throw new Error(`Failed to execute boardproof binary: ${proc.error.message}`);
  }

  const exitCode = typeof proc.status === "number" ? proc.status : 3;
  const stdoutLines = [];

  if (exitCode !== 0 && exitCode !== 1) {
    if (inputs.logFindings) {
      if (proc.stdout) process.stdout.write(proc.stdout);
      if (proc.stderr) process.stderr.write(proc.stderr);
    } else {
      console.error(
        `BoardProof exited with code ${exitCode} (config, usage, or parse error). Set log-findings: true to inspect detailed diagnostics.`,
      );
    }
    writeGitHubOutput(env.GITHUB_OUTPUT, {
      status: "fail",
      errors: 0,
      warnings: 0,
      waived: 0,
      "json-path": "",
      "sarif-path": "",
      "html-path": "",
      "exit-code": exitCode,
    });
    return { exitCode, status: "fail", errors: 0, warnings: 0, waived: 0, outPaths, stdoutLines };
  }

  const report = JSON.parse(fs.readFileSync(outPaths.jsonPath, "utf8"));
  const summary = report.summary || {};
  const status = String(summary.status || (exitCode === 0 ? "pass" : "fail")).toLowerCase();
  const errors = Number(summary.errors || 0);
  const warnings = Number(summary.warnings || 0);
  const waived = Number(summary.waived || 0);
  const resolvedVariant = report.project?.variant || inputs.variant || "default";
  const artifactName = inputs.artifactName || defaultArtifactName(inputs.target, resolvedVariant);

  // Strict runner-local logging: when log-findings is false, emit ONLY concise counts.
  const summaryLine = `BoardProof: ${status.toUpperCase()} (${errors} errors, ${warnings} warnings, ${waived} waived)`;
  stdoutLines.push(summaryLine);
  if (inputs.logFindings) {
    if (proc.stdout) {
      process.stdout.write(proc.stdout);
      stdoutLines.push(proc.stdout);
    }
    if (proc.stderr) {
      process.stderr.write(proc.stderr);
    }
  } else {
    console.log(summaryLine);
  }

  const serverUrl = (env.GITHUB_SERVER_URL || "").replace(/\/+$/, "");
  const repository = (env.GITHUB_REPOSITORY || "").trim();
  const runId = (env.GITHUB_RUN_ID || "").trim();
  const runUrl =
    serverUrl && repository && runId
      ? `${serverUrl}/${repository}/actions/runs/${runId}`
      : "";

  // Write step summary ONLY when explicitly opted in (`write-step-summary: true`).
  const summaryPath = (env.BOARDPROOF_STEP_SUMMARY_FILE || env.GITHUB_STEP_SUMMARY || "").trim();
  if (inputs.writeStepSummary && summaryPath) {
    const md = renderActionMarkdown(report, {
      target: inputs.target,
      variant: resolvedVariant,
      artifactName: inputs.uploadHtmlArtifact ? artifactName : "",
      runUrl,
    });
    fs.appendFileSync(summaryPath, md, "utf8");
  }

  writeGitHubOutput(env.GITHUB_OUTPUT, {
    status,
    errors,
    warnings,
    waived,
    "json-path": outPaths.jsonPath,
    "sarif-path": outPaths.sarifPath,
    "html-path": outPaths.htmlPath,
    "resolved-variant": resolvedVariant,
    "artifact-name": artifactName,
    "exit-code": exitCode,
  });

  return {
    exitCode,
    status,
    errors,
    warnings,
    waived,
    resolvedVariant,
    outPaths,
    stdoutLines,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    const res = runCheck();
    // Propagate usage/config/parse errors (2/3) immediately; exit code 1 is enforced
    // after optional artifact/SARIF/PR-comment publishing steps complete.
    if (res.exitCode !== 0 && res.exitCode !== 1) {
      process.exit(res.exitCode);
    }
  } catch (err) {
    console.error(`BoardProof action error: ${err.message}`);
    process.exit(2);
  }
}
