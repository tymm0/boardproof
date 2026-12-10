import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  archiveFileName,
  computeFileSha256,
  parseSha256Sums,
  resolveTarget,
  verifyFileSha256,
} from "../scripts/checksum.mjs";
import { installBinary, resolveVersion } from "../scripts/install.mjs";
import { buildCommentMarker, renderActionMarkdown } from "../scripts/markdown.mjs";
import { upsertPrComment } from "../scripts/pr-comment.mjs";
import { buildCheckArgs, defaultArtifactName, parseBool, runCheck } from "../scripts/run.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ACTION_YML_PATH = path.resolve(__dirname, "..", "action.yml");

function locateBoardproofBin() {
  if (process.env.BOARDPROOF_BINARY_PATH && fs.existsSync(process.env.BOARDPROOF_BINARY_PATH)) {
    return path.resolve(process.env.BOARDPROOF_BINARY_PATH);
  }
  const exe = process.platform === "win32" ? "boardproof.exe" : "boardproof";
  const candidates = [
    path.join(REPO_ROOT, "target", "debug", exe),
    path.join(REPO_ROOT, "target", "release", exe),
  ];
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  return null;
}

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function parseGitHubOutputFile(filePath) {
  const map = {};
  const lines = fs.readFileSync(filePath, "utf8").split(/\r?\n/);
  for (const line of lines) {
    if (!line) continue;
    const eq = line.indexOf("=");
    if (eq > 0) {
      map[line.slice(0, eq)] = line.slice(eq + 1);
    }
  }
  return map;
}

// ---------------------------------------------------------------------------
// 1. action.yml contract & runner-local defaults
// ---------------------------------------------------------------------------

test("action.yml declares all 16 spec inputs (all publishing flags default false) and 7 outputs", () => {
  const yml = fs.readFileSync(ACTION_YML_PATH, "utf8");
  const versionBlock = yml.slice(yml.indexOf("  version:"), yml.indexOf("  log-findings:"));
  assert.match(versionBlock, /default: "source"/);
  assert.doesNotMatch(yml.slice(yml.indexOf("id: install"), yml.indexOf("id: run")), /GITHUB_TOKEN/);
  assert.match(yml, /^        name: \$\{\{ steps.run.outputs.artifact-name \}\}/m);
  assert.match(yml, /^        INPUT_ARTIFACT_NAME: \$\{\{ steps.run.outputs.artifact-name \}\}/m);
  const expectedInputs = [
    "target",
    "config",
    "fab",
    "silkscreen",
    "fab-profile",
    "engines",
    "variant",
    "as-of",
    "fail-on",
    "version",
    "log-findings",
    "write-step-summary",
    "post-pr-comment",
    "upload-sarif",
    "upload-html-artifact",
    "artifact-name",
  ];
  for (const name of expectedInputs) {
    assert.match(yml, new RegExp(`^  ${name}:`, "m"), `missing input: ${name}`);
  }
  for (const flag of [
    "log-findings",
    "write-step-summary",
    "post-pr-comment",
    "upload-sarif",
    "upload-html-artifact",
  ]) {
    const block = new RegExp(`^  ${flag}:[\\s\\S]*?^    default:\\s*"false"`, "m");
    assert.match(yml, block, `publishing input ${flag} must default to "false"`);
  }
  const expectedOutputs = [
    "status",
    "errors",
    "warnings",
    "waived",
    "json-path",
    "sarif-path",
    "html-path",
  ];
  for (const name of expectedOutputs) {
    assert.match(yml, new RegExp(`^  ${name}:`, "m"), `missing output: ${name}`);
  }
});

// ---------------------------------------------------------------------------
// 2. Target resolution & SHA-256 checksum verification
// ---------------------------------------------------------------------------

test("resolveTarget maps all 6 supported platforms and rejects unknown targets", () => {
  assert.equal(resolveTarget("Linux", "X64").triple, "x86_64-unknown-linux-musl");
  assert.equal(resolveTarget("Linux", "ARM64").triple, "aarch64-unknown-linux-musl");
  assert.equal(resolveTarget("macOS", "X64").triple, "x86_64-apple-darwin");
  assert.equal(resolveTarget("macOS", "ARM64").triple, "aarch64-apple-darwin");
  assert.equal(resolveTarget("Windows", "X64").triple, "x86_64-pc-windows-msvc");
  assert.equal(resolveTarget("Windows", "ARM64").triple, "aarch64-pc-windows-msvc");
  assert.equal(resolveTarget("Windows", "X64").ext, "zip");
  assert.equal(resolveTarget("Linux", "X64").ext, "tar.gz");
  assert.throws(() => resolveTarget("FreeBSD", "X64"), /Unsupported runner OS/);
  assert.throws(() => resolveTarget("Linux", "riscv64"), /Unsupported runner architecture/);
});

test("parseSha256Sums and verifyFileSha256 validate good digests and reject tampering", () => {
  const dir = makeTempDir("bp-sha-");
  try {
    const file = path.join(dir, "sample.bin");
    fs.writeFileSync(file, "deterministic-boardproof-binary");
    const actual = computeFileSha256(file);
    const sums = parseSha256Sums(
      `# comment\n${actual}  ./boardproof-v1.0.0-x86_64-unknown-linux-musl.tar.gz\n${actual} *boardproof-v1.0.0-x86_64-pc-windows-msvc.zip\n`,
    );
    assert.equal(
      sums.get("boardproof-v1.0.0-x86_64-unknown-linux-musl.tar.gz"),
      actual,
    );
    assert.equal(
      sums.get("boardproof-v1.0.0-x86_64-pc-windows-msvc.zip"),
      actual,
    );

    assert.equal(verifyFileSha256(file, actual), actual);
    const tampered = (actual[0] === "0" ? "1" : "0") + actual.slice(1);
    assert.throws(() => verifyFileSha256(file, tampered), /checksum mismatch/);
    assert.throws(() => verifyFileSha256(file, "not-a-sha"), /Invalid expected SHA-256/);
    assert.throws(() => parseSha256Sums("bad line"), /Malformed SHA256SUMS/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("resolveVersion resolves manifest aliases and blocks path traversal tags", () => {
  const manifest = { aliases: { v1: "v1.0.0" } };
  assert.equal(resolveVersion("v1", manifest), "v1.0.0");
  assert.equal(resolveVersion("v1.2.3-rc.1", manifest), "v1.2.3-rc.1");
  assert.throws(() => resolveVersion("../evil", manifest), /Invalid BoardProof release version/);
  assert.throws(() => resolveVersion("v1; rm -rf /", manifest), /Invalid BoardProof release version/);
});

// ---------------------------------------------------------------------------
// 3. Binary install: download, SHA-256 verification, cache hit, tamper reject
// ---------------------------------------------------------------------------

test("release mirrors receive no GitHub credentials, even over HTTPS", async (t) => {
  const target = resolveTarget(process.platform, process.arch);
  const tmp = makeTempDir("bp-mirror-");
  const requests = [];
  t.mock.method(globalThis, "fetch", async (url, { headers }) => {
    requests.push({ url, headers: new Headers(headers) });
    return new Response("", { status: 404 });
  });
  try {
    const pins = { sha256: "a".repeat(64), binary_sha256: "b".repeat(64) };
    await assert.rejects(installBinary({
      env: {
        INPUT_VERSION: "v1.0.0",
        RUNNER_TOOL_CACHE: tmp,
        GITHUB_TOKEN: "secret",
        BOARDPROOF_RELEASE_BASE_URL: "https://mirror.example",
      },
      manifest: { releases: { "v1.0.0": { [target.triple]: pins } } },
    }), /HTTP 404/);
    assert.equal(requests.length, 2);
    for (const { url, headers } of requests) {
      assert.equal(new URL(url).origin, "https://mirror.example");
      assert.equal(headers.has("authorization"), false);
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("installBinary verifies SHA-256 over HTTP, caches in RUNNER_TOOL_CACHE, and rejects tampering", async () => {
  const tmp = makeTempDir("bp-install-");
  const target = resolveTarget(process.platform, process.arch);
  const version = "v1.0.0";
  const asset = archiveFileName(version, target);

  // Build a real archive containing a dummy boardproof executable.
  const srcDir = path.join(tmp, "src");
  fs.mkdirSync(srcDir, { recursive: true });
  const dummyExe = path.join(srcDir, target.exe);
  fs.writeFileSync(dummyExe, "boardproof-dummy-binary-payload", "utf8");

  const archivePath = path.join(tmp, asset);
  if (target.ext === "tar.gz") {
    const r = spawnSync("tar", ["-czf", archivePath, "-C", srcDir, target.exe], {
      encoding: "utf8",
    });
    assert.equal(r.status, 0, r.stderr);
  } else {
    const r = spawnSync(
      "powershell",
      [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Compress-Archive -LiteralPath $env:BP_SRC -DestinationPath $env:BP_DST -Force",
      ],
      {
        encoding: "utf8",
        env: { ...process.env, BP_SRC: dummyExe, BP_DST: archivePath },
      },
    );
    assert.equal(r.status, 0, r.stderr);
  }

  const archiveBytes = fs.readFileSync(archivePath);
  const goodSha = computeFileSha256(archivePath);
  const binarySha = computeFileSha256(dummyExe);
  let serveTampered = false;
  let downloads = 0;

  const server = http.createServer((req, res) => {
    if (req.url === `/releases/${version}/SHA256SUMS.txt`) {
      res.writeHead(200, { "Content-Type": "text/plain" });
      res.end(`${goodSha}  ${asset}\n`);
      return;
    }
    if (req.url === `/releases/${version}/${asset}`) {
      downloads++;
      res.writeHead(200, { "Content-Type": "application/octet-stream" });
      if (serveTampered) {
        const bad = Buffer.from(archiveBytes);
        bad[bad.length - 1] ^= 0xff;
        res.end(bad);
      } else {
        res.end(archiveBytes);
      }
      return;
    }
    res.writeHead(404);
    res.end("not found");
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const baseUrl = `http://127.0.0.1:${port}/releases/${version}`;
  const toolCache = path.join(tmp, "tool-cache");
  const runnerTemp = path.join(tmp, "runner-temp");
  fs.mkdirSync(runnerTemp, { recursive: true });

  try {
    const manifest = {
      aliases: { v1: version },
      releases: {
        [version]: {
          [target.triple]: { asset, sha256: goodSha, binary_sha256: binarySha },
        },
      },
    };
    const env = {
      INPUT_VERSION: "v1",
      RUNNER_OS: process.platform,
      RUNNER_ARCH: process.arch,
      RUNNER_TOOL_CACHE: toolCache,
      RUNNER_TEMP: runnerTemp,
      BOARDPROOF_RELEASE_BASE_URL: baseUrl,
    };

    const withPins = (pins) => ({
      aliases: manifest.aliases,
      releases: { [version]: { [target.triple]: pins } },
    });
    for (const pins of [undefined, { sha256: goodSha }, { binary_sha256: binarySha },
      { sha256: "invalid", binary_sha256: binarySha }]) {
      await assert.rejects(installBinary({ env, manifest: withPins(pins) }), /Missing pinned/);
    }
    assert.equal(downloads, 0);

    // 1. Tampered archive MUST be rejected before extraction/caching.
    serveTampered = true;
    await assert.rejects(
      () => installBinary({ env, manifest }),
      /SHA-256 checksum mismatch/,
    );
    assert.equal(downloads, 1);

    // 2. Pinned manifest mismatch MUST be rejected.
    serveTampered = false;
    const badManifest = withPins({ sha256: "0".repeat(64), binary_sha256: binarySha });
    await assert.rejects(
      () => installBinary({ env, manifest: badManifest }),
      /does not match Action pinned manifest/,
    );
    const wrongBinary = withPins({ sha256: goodSha, binary_sha256: "0".repeat(64) });
    await assert.rejects(installBinary({ env, manifest: wrongBinary }), /checksum mismatch/);

    // 3. Valid download succeeds and populates cache.
    const first = await installBinary({ env, manifest });
    assert.equal(first.cached, false);
    assert.equal(first.version, version);
    assert.equal(first.verifiedSha256, binarySha);
    assert.equal(fs.existsSync(first.binaryPath), true);
    const downloadsAfterFirst = downloads;

    // 4. Second call hits RUNNER_TOOL_CACHE with zero HTTP downloads.
    const second = await installBinary({ env, manifest });
    assert.equal(second.cached, true);
    assert.equal(second.binaryPath, first.binaryPath);
    await assert.rejects(installBinary({ env, manifest: withPins({}) }), /Missing pinned/);
    await assert.rejects(installBinary({ env, manifest: wrongBinary }), /checksum mismatch/);
    fs.writeFileSync(first.binaryPath, "replaced after verification");
    fs.writeFileSync(path.join(path.dirname(first.binaryPath), ".verified.sha256"),
      computeFileSha256(first.binaryPath));
    await assert.rejects(installBinary({ env, manifest }), /checksum mismatch/);
    assert.equal(downloads, downloadsAfterFirst);
  } finally {
    server.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

// ---------------------------------------------------------------------------
// 4. Markdown PR comment / step summary formatting
// ---------------------------------------------------------------------------

test("renderActionMarkdown emits variant marker, top-25 + <details>, waivers, and respects 65 KB ceiling", () => {
  assert.equal(
    buildCommentMarker(".\\hardware\\controller.kicad_pro", "prod"),
    "<!-- boardproof-ci-report:hardware/controller.kicad_pro:prod -->",
  );

  const diagnostics = Array.from({ length: 30 }, (_, i) => ({
    rule_id: `DFM-${String((i % 12) + 1).padStart(3, "0")}`,
    severity: i < 2 ? "error" : "warning",
    engine: "dfm",
    title: `Rule title #${i + 1}`,
    message: `Measured value | pipe <tag> \`code\` #${i + 1}`,
    remediation: `Fix finding #${i + 1}`,
    location: { file: "board.kicad_pcb", scope: "F.Cu", x_mm: 10 + i, y_mm: 20.5 },
    refs: [`U${i + 1}`],
    nets: [`NET_${i + 1}`],
  }));

  const report = {
    project: {
      entry: "hardware/controller.kicad_pro",
      kicad_version_detected: "10",
      variant: "prod",
      copper_layers: 2,
      fab_profiles: ["jlcpcb-2l-1oz"],
    },
    summary: {
      status: "fail",
      errors: 2,
      warnings: 28,
      info: 0,
      waived: 1,
      by_engine: {
        ee: { errors: 0, warnings: 0, info: 0 },
        dfm: { errors: 2, warnings: 28, info: 0 },
        thm: { errors: 0, warnings: 0, info: 0 },
        rp: { errors: 0, warnings: 0, info: 0 },
      },
    },
    diagnostics,
    waived_diagnostics: [
      {
        rule_id: "DFM-011",
        location: { scope: "F.Cu" },
        waiver: {
          source: "config_file",
          reason: "QFN thermal vias approved by fab",
          author: "hw-lead",
          expires: "2027-06-01",
        },
      },
    ],
    disclaimer: "Engineering screening aid disclaimer.",
  };

  const md = renderActionMarkdown(report, {
    target: "hardware/controller.kicad_pro",
    variant: "prod",
    artifactName: "boardproof-report",
    artifactUrl: "https://github.com/example/repo/actions/runs/1/artifacts/2",
  });

  assert.ok(md.startsWith("<!-- boardproof-ci-report:hardware/controller.kicad_pro:prod -->\n"));
  assert.ok(md.includes("❌ **BoardProof Verification Failed** (variant: `prod`) — 2 errors, 28 warnings (1 waived)"));
  assert.ok(md.includes("Show all 30 findings (5 more)"));
  assert.ok(md.includes("Waived Findings Audit (1)"));
  assert.ok(md.includes("QFN thermal vias approved by fab"));
  assert.ok(md.includes("[boardproof-report](https://github.com/example/repo/actions/runs/1/artifacts/2)"));
  assert.ok(md.includes("Engineering screening aid disclaimer."));
  assert.doesNotMatch(md, /\*\*PASS\*\*/); // Older reports lack engine coverage.
  assert.ok(md.includes("&#124; pipe &lt;tag&gt; &#96;code&#96;"));

  // Stress-test GitHub 65 KB ceiling with 1,200 verbose findings.
  const huge = {
    ...report,
    diagnostics: Array.from({ length: 1200 }, (_, i) => ({
      ...diagnostics[0],
      message: `Long finding ${i}: ${"x".repeat(120)}`,
    })),
  };
  const truncated = renderActionMarkdown(huge, { target: "board.kicad_pro", variant: "default" });
  assert.ok(truncated.length <= 65_000);
  assert.ok(truncated.includes("Additional findings were truncated"));
  assert.equal(
    (truncated.match(/<details>/g) || []).length,
    (truncated.match(/<\/details>/g) || []).length,
  );
});

// ---------------------------------------------------------------------------
// 5. Idempotent variant-scoped PR comment upsert against live local HTTP mock
// ---------------------------------------------------------------------------

test("upsertPrComment updates same (target, variant) in place and isolates distinct variants", async () => {
  const tmp = makeTempDir("bp-pr-");
  const comments = [];
  let nextId = 100;
  const requests = [];

  const server = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const bodyText = Buffer.concat(chunks).toString("utf8");
    requests.push({ method: req.method, url: req.url });

    const listMatch = /^\/repos\/acme\/hw\/issues\/42\/comments(?:\?.*)?$/.exec(req.url);
    if (req.method === "GET" && listMatch) {
      const urlObj = new URL(req.url, "http://127.0.0.1");
      const page = Number(urlObj.searchParams.get("page") || "1");
      const perPage = Number(urlObj.searchParams.get("per_page") || "100");
      const slice = comments.slice((page - 1) * perPage, page * perPage);
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(slice));
      return;
    }

    if (req.method === "POST" && req.url === "/repos/acme/hw/issues/42/comments") {
      const parsed = JSON.parse(bodyText);
      const created = { id: nextId++, body: parsed.body };
      comments.push(created);
      res.writeHead(201, { "Content-Type": "application/json" });
      res.end(JSON.stringify(created));
      return;
    }

    const patchMatch = /^\/repos\/acme\/hw\/issues\/comments\/(\d+)$/.exec(req.url);
    if (req.method === "PATCH" && patchMatch) {
      const id = Number(patchMatch[1]);
      const parsed = JSON.parse(bodyText);
      const targetComment = comments.find((c) => c.id === id);
      assert.ok(targetComment, `comment ${id} not found`);
      targetComment.body = parsed.body;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(targetComment));
      return;
    }

    res.writeHead(404);
    res.end("not found");
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const apiBase = `http://127.0.0.1:${port}`;

  try {
    const eventPath = path.join(tmp, "event.json");
    fs.writeFileSync(eventPath, JSON.stringify({ pull_request: { number: 42 } }));

    const writeReport = (name, variant, errors) => {
      const p = path.join(tmp, name);
      fs.writeFileSync(
        p,
        JSON.stringify({
          project: {
            entry: "hardware/controller.kicad_pro",
            kicad_version_detected: "10",
            variant,
            copper_layers: 2,
            fab_profiles: ["jlcpcb-2l-1oz"],
          },
          summary: {
            status: errors > 0 ? "fail" : "pass",
            errors,
            warnings: 0,
            info: 0,
            waived: 0,
            by_engine: {},
          },
          diagnostics: [],
          waived_diagnostics: [],
          disclaimer: "Test disclaimer.",
        }),
      );
      return p;
    };

    const defaultReport1 = writeReport("default1.json", "default", 2);
    const defaultReport2 = writeReport("default2.json", "default", 0);
    const prodReport = writeReport("prod.json", "prod", 1);

    const baseEnv = {
      GITHUB_EVENT_NAME: "pull_request",
      GITHUB_EVENT_PATH: eventPath,
      GITHUB_TOKEN: "test-token",
      GITHUB_REPOSITORY: "acme/hw",
      GITHUB_API_URL: apiBase,
      INPUT_TARGET: "hardware/controller.kicad_pro",
    };

    // 1. Push event skips cleanly without making any API call.
    const skipped = await upsertPrComment({
      env: { ...baseEnv, GITHUB_EVENT_NAME: "push", BOARDPROOF_JSON_PATH: defaultReport1 },
    });
    assert.equal(skipped.skipped, true);
    assert.equal(requests.length, 0);

    for (const pr of [
      { head: { repo: { full_name: "contributor/hw" } } },
      { user: { login: "dependabot[bot]" } },
    ]) {
      fs.writeFileSync(eventPath, JSON.stringify({ pull_request: { number: 42, ...pr } }));
      const result = await upsertPrComment({ env: { ...baseEnv, GITHUB_TOKEN: "" } });
      assert.equal(result.skipped, true);
      assert.match(result.reason, /read-only/);
      assert.equal(requests.length, 0);
    }
    fs.writeFileSync(eventPath, JSON.stringify({
      pull_request: { number: 42, head: { repo: { full_name: "acme/hw" } } },
    }));

    // 2. First run for `default` creates comment #100.
    const r1 = await upsertPrComment({
      env: {
        ...baseEnv,
        BOARDPROOF_JSON_PATH: defaultReport1,
        BOARDPROOF_RESOLVED_VARIANT: "default",
      },
    });
    assert.equal(r1.action, "created");
    assert.equal(comments.length, 1);
    assert.ok(comments[0].body.includes("<!-- boardproof-ci-report:hardware/controller.kicad_pro:default -->"));
    assert.ok(comments[0].body.includes("2 errors"));

    // 3. Second run for `prod` creates a SEPARATE comment #101 without clobbering `default`.
    const r2 = await upsertPrComment({
      env: {
        ...baseEnv,
        BOARDPROOF_JSON_PATH: prodReport,
        BOARDPROOF_RESOLVED_VARIANT: "prod",
      },
    });
    assert.equal(r2.action, "created");
    assert.equal(comments.length, 2);
    assert.ok(comments[1].body.includes("<!-- boardproof-ci-report:hardware/controller.kicad_pro:prod -->"));
    assert.ok(comments[0].body.includes("<!-- boardproof-ci-report:hardware/controller.kicad_pro:default -->"));

    // 4. Subsequent commit for `default` updates comment #100 IN PLACE (still 2 comments total!).
    const r3 = await upsertPrComment({
      env: {
        ...baseEnv,
        BOARDPROOF_JSON_PATH: defaultReport2,
        BOARDPROOF_RESOLVED_VARIANT: "default",
      },
    });
    assert.equal(r3.action, "updated");
    assert.equal(r3.commentId, r1.commentId);
    assert.equal(comments.length, 2);
    assert.ok(comments[0].body.includes("BoardProof Passed"));
    assert.ok(comments[1].body.includes("BoardProof Verification Failed"));
  } finally {
    server.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

// ---------------------------------------------------------------------------
// 6. End-to-end run.mjs execution against real compiled `boardproof` binary
// ---------------------------------------------------------------------------

test("matrix artifact names distinguish variants, paths and sanitized labels", () => {
  const name = defaultArtifactName("hardware/main.kicad_pro", "A:B");
  assert.equal(name, defaultArtifactName(".\\hardware\\main.kicad_pro", "A:B"));
  assert.match(name, /^boardproof-report-main\.kicad_pro-A-B-[a-f0-9]{12}$/);
  assert.notEqual(name, defaultArtifactName("hardware/main.kicad_pro", "A/B"));
  assert.notEqual(name, defaultArtifactName("other/main.kicad_pro", "A:B"));
});

test("variant jobs use each resolved artifact name in both outputs and summaries", (t) => {
  const bin = locateBoardproofBin();
  if (!bin) return t.skip("Build boardproof to run CLI integration tests");
  const tmp = makeTempDir("bp-variants-");
  const target = "tests/fixtures/compat/kicad10_variants_dnp_board/main.kicad_pro";
  try {
    const names = new Set();
    for (const variant of ["default", "Prototype"]) {
      const env = {
        RUNNER_TEMP: tmp,
        GITHUB_OUTPUT: path.join(tmp, variant + ".txt"),
        GITHUB_STEP_SUMMARY: path.join(tmp, variant + ".md"),
        GITHUB_SERVER_URL: "https://github.com",
        GITHUB_REPOSITORY: "acme/hw",
        GITHUB_RUN_ID: "123",
        INPUT_TARGET: target,
        INPUT_VARIANT: variant,
        INPUT_FAIL_ON: "none",
        INPUT_WRITE_STEP_SUMMARY: "true",
        INPUT_UPLOAD_HTML_ARTIFACT: "true",
      };
      const result = runCheck({ binaryPath: bin, cwd: REPO_ROOT, env });
      assert.equal(result.exitCode, 0);
      const name = parseGitHubOutputFile(env.GITHUB_OUTPUT)["artifact-name"];
      assert.equal(name, defaultArtifactName(target, variant));
      assert.ok(fs.readFileSync(env.GITHUB_STEP_SUMMARY, "utf8").includes(name));
      names.add(name);
    }
    assert.equal(names.size, 2);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("runCheck reports checkout paths and distinguishes disabled, skipped and partial engines", (t) => {
  const bin = locateBoardproofBin();
  if (!bin) return t.skip("Build boardproof to run CLI integration tests");
  const tmp = makeTempDir("bp-coverage-");
  try {
    const run = (target, engines) => {
      const result = runCheck({
        binaryPath: bin,
        cwd: path.join(REPO_ROOT, "tests"),
        env: {
          GITHUB_WORKSPACE: REPO_ROOT,
          RUNNER_TEMP: tmp,
          INPUT_TARGET: target,
          INPUT_ENGINES: engines,
          INPUT_FAIL_ON: "none",
        },
      });
      assert.equal(result.exitCode, 0);
      const report = JSON.parse(fs.readFileSync(result.outPaths.jsonPath, "utf8"));
      const sarif = JSON.parse(fs.readFileSync(result.outPaths.sarifPath, "utf8"));
      return { report, sarif, md: renderActionMarkdown(report) };
    };
    const file = "fixtures/ee/ee003_pd_controller_cc_short/main.kicad_sch";
    const sch = run(file, "ee");
    assert.equal(sch.report.project.entry, "tests/" + file);
    assert.equal(sch.sarif.runs[0].results[0].locations[0].physicalLocation.artifactLocation.uri,
      "tests/" + file);
    assert.match(sch.md, /Semantic EE .*\(PARTIAL\)/);
    assert.match(sch.md, /Multi-Fab DFM .*\*\*DISABLED\*\*/);
    assert.doesNotMatch(sch.md, /\*\*PASS\*\*/);

    const pcb = run("fixtures/dfm/jlcpcb_4l/board.kicad_pcb", "dfm,rp");
    assert.match(pcb.md, /Multi-Fab DFM .*\*\*PARTIAL\*\*/);
    assert.match(pcb.md, /2L Return Path .*\*\*SKIPPED\*\*/);
    assert.match(pcb.md, /Thermal .*\*\*DISABLED\*\*/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("runCheck enforces strict runner-local privacy by default and opt-in publishing when enabled", (t) => {
  const bin = locateBoardproofBin();
  if (!bin) {
    t.skip("boardproof binary not built yet (build with `cargo build --bin boardproof`)");
    return;
  }

  assert.equal(parseBool("", false), false);
  assert.equal(parseBool("true", false), true);
  assert.equal(parseBool("false", true), false);
  assert.throws(() => parseBool("maybe"), /Invalid boolean/);

  const selected = buildCheckArgs({ fab: "jlcpcb", silkscreen: "high-precision" }, {});
  assert.deepEqual(selected.slice(-4), ["--fab", "jlcpcb", "--silkscreen", "high-precision"]);
  const args = buildCheckArgs(
    {
      target: "board.kicad_pro",
      config: "boardproof.toml",
      fabProfile: "jlcpcb-2l-1oz",
      engines: "ee,dfm",
      variant: "prod",
      asOf: "2026-12-01",
      failOn: "warning",
    },
    { jsonPath: "a.json", sarifPath: "a.sarif", htmlPath: "a.html" },
  );
  assert.deepEqual(args, [
    "check",
    "board.kicad_pro",
    "--color",
    "never",
    "--format",
    "terminal",
    "--json-out",
    "a.json",
    "--sarif-out",
    "a.sarif",
    "--html-out",
    "a.html",
    "--config",
    "boardproof.toml",
    "--fab-profile",
    "jlcpcb-2l-1oz",
    "--engines",
    "ee,dfm",
    "--variant",
    "prod",
    "--as-of",
    "2026-12-01",
    "--fail-on",
    "warning",
  ]);

  const tmp = makeTempDir("bp-run-e2e-");
  try {
    // A. Failing board in STRICT RUNNER-LOCAL MODE (all publishing flags false).
    const ghOutFail = path.join(tmp, "out-fail.txt");
    const ghSumFail = path.join(tmp, "summary-fail.md");
    fs.writeFileSync(ghOutFail, "");
    fs.writeFileSync(ghSumFail, "");

    const failingFixture = path.join(
      REPO_ROOT,
      "tests",
      "fixtures",
      "rp",
      "rp002_long_slot_detour",
      "board.kicad_pcb",
    );
    const runnerLocalRes = runCheck({
      binaryPath: bin,
      cwd: REPO_ROOT,
      env: {
        RUNNER_TEMP: tmp,
        GITHUB_OUTPUT: ghOutFail,
        GITHUB_STEP_SUMMARY: ghSumFail,
        INPUT_TARGET: failingFixture,
        INPUT_ENGINES: "rp",
        INPUT_FAIL_ON: "error",
        INPUT_LOG_FINDINGS: "false",
        INPUT_WRITE_STEP_SUMMARY: "false",
        INPUT_POST_PR_COMMENT: "false",
        INPUT_UPLOAD_HTML_ARTIFACT: "false",
      },
    });

    assert.equal(runnerLocalRes.exitCode, 1);
    assert.equal(runnerLocalRes.status, "fail");
    assert.ok(runnerLocalRes.errors >= 1);

    // Privacy invariant 1: $GITHUB_STEP_SUMMARY remains strictly empty (0 bytes).
    assert.equal(fs.readFileSync(ghSumFail, "utf8"), "");

    // Privacy invariant 2: runner logs contain ONLY summary counts (no Rule IDs, nets, refs, coords).
    const logged = runnerLocalRes.stdoutLines.join("\n");
    assert.match(logged, /^BoardProof: FAIL \(\d+ errors, \d+ warnings, \d+ waived\)$/);
    assert.ok(!logged.includes("RP-002"));
    assert.ok(!logged.includes("USB"));
    assert.ok(!logged.includes("mm"));

    // Runner-local outputs exist and are valid JSON v1, SARIF 2.1.0, and offline HTML/SVG.
    const outputs = parseGitHubOutputFile(ghOutFail);
    assert.equal(outputs.status, "fail");
    assert.equal(outputs["exit-code"], "1");
    assert.ok(fs.existsSync(outputs["json-path"]));
    assert.ok(fs.existsSync(outputs["sarif-path"]));
    assert.ok(fs.existsSync(outputs["html-path"]));
    const sarif = JSON.parse(fs.readFileSync(outputs["sarif-path"], "utf8"));
    assert.equal(sarif.version, "2.1.0");
    assert.equal(sarif.runs[0].results[0].locations[0].physicalLocation.artifactLocation.uri,
      "tests/fixtures/rp/rp002_long_slot_detour/board.kicad_pcb");
    assert.equal(outputs["artifact-name"], defaultArtifactName(failingFixture, outputs["resolved-variant"]));
    const html = fs.readFileSync(outputs["html-path"], "utf8");
    assert.ok(html.includes('<svg id="bp-svg"'));

    // B. Same failing board with opt-in `write-step-summary: true` and `log-findings: true`.
    const ghOutOpt = path.join(tmp, "out-opt.txt");
    const ghSumOpt = path.join(tmp, "summary-opt.md");
    fs.writeFileSync(ghOutOpt, "");
    fs.writeFileSync(ghSumOpt, "");
    const optRes = runCheck({
      binaryPath: bin,
      cwd: REPO_ROOT,
      env: {
        RUNNER_TEMP: tmp,
        GITHUB_OUTPUT: ghOutOpt,
        GITHUB_STEP_SUMMARY: ghSumOpt,
        GITHUB_SERVER_URL: "https://github.com",
        GITHUB_REPOSITORY: "acme/hw",
        GITHUB_RUN_ID: "123",
        INPUT_UPLOAD_HTML_ARTIFACT: "true",
        INPUT_ARTIFACT_NAME: "custom-report",
        INPUT_TARGET: failingFixture,
        INPUT_ENGINES: "rp",
        INPUT_FAIL_ON: "error",
        INPUT_LOG_FINDINGS: "true",
        INPUT_WRITE_STEP_SUMMARY: "true",
      },
    });
    assert.equal(optRes.exitCode, 1);
    const summaryMd = fs.readFileSync(ghSumOpt, "utf8");
    assert.equal(parseGitHubOutputFile(ghOutOpt)["artifact-name"], "custom-report");
    assert.ok(summaryMd.includes("custom-report"));
    assert.ok(summaryMd.includes("<!-- boardproof-ci-report:"));
    assert.ok(summaryMd.includes("RP-002"));
    assert.ok(optRes.stdoutLines.join("\n").includes("RP-002"));

    // C. Passing board (`fail-on: error` on clean pass fixture -> exit code 0, status pass).
    const ghOutPass = path.join(tmp, "out-pass.txt");
    fs.writeFileSync(ghOutPass, "");
    const passingFixture = path.join(
      REPO_ROOT,
      "tests",
      "fixtures",
      "rp",
      "rp001_external_fillet_not_stale",
      "fillet.kicad_pro",
    );
    const passRes = runCheck({
      binaryPath: bin,
      cwd: REPO_ROOT,
      env: {
        RUNNER_TEMP: tmp,
        GITHUB_OUTPUT: ghOutPass,
        INPUT_TARGET: passingFixture,
        INPUT_ENGINES: "rp",
        INPUT_FAIL_ON: "error",
        INPUT_LOG_FINDINGS: "false",
        INPUT_WRITE_STEP_SUMMARY: "false",
      },
    });
    assert.equal(passRes.exitCode, 0);
    assert.equal(passRes.status, "pass");
    assert.equal(passRes.errors, 0);
    const clean = JSON.parse(fs.readFileSync(passRes.outPaths.jsonPath, "utf8"));
    assert.match(renderActionMarkdown(clean), /2L Return Path .*\*\*PASS\*\*/);

    // D. Missing target returns exit code 3 cleanly.
    const ghOutMissing = path.join(tmp, "out-missing.txt");
    fs.writeFileSync(ghOutMissing, "");
    const missingRes = runCheck({
      binaryPath: bin,
      cwd: REPO_ROOT,
      env: {
        RUNNER_TEMP: tmp,
        GITHUB_OUTPUT: ghOutMissing,
        INPUT_TARGET: path.join(tmp, "does-not-exist.kicad_pro"),
        INPUT_LOG_FINDINGS: "false",
      },
    });
    assert.equal(missingRes.exitCode, 3);
    assert.equal(missingRes.status, "fail");
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
