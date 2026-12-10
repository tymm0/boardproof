import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import {
  archiveFileName,
  parseSha256Sums,
  resolveTarget,
  verifyFileSha256,
} from "./checksum.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_MANIFEST_PATH = path.resolve(__dirname, "..", "release-manifest.json");

export function loadReleaseManifest(manifestPath = DEFAULT_MANIFEST_PATH) {
  const raw = fs.readFileSync(manifestPath, "utf8");
  return JSON.parse(raw);
}

/**
 * Resolve requested version (e.g. `v1` -> `v1.0.0` via manifest aliases) and
 * validate tag syntax to prevent URL/path traversal.
 */
export function resolveVersion(requested, manifest) {
  const raw = (requested || "").trim();
  const aliased = manifest?.aliases?.[raw] || raw;
  if (!/^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$/.test(aliased)) {
    throw new Error(
      `Invalid BoardProof release version "${requested}". Use "source" or a tag pinned in the Action manifest.`,
    );
  }
  return aliased;
}

async function fetchBuffer(url) {
  const headers = { "User-Agent": "boardproof-github-action" };
  const res = await fetch(url, { headers, redirect: "follow" });
  if (!res.ok) {
    throw new Error(`Failed to download ${url}: HTTP ${res.status} ${res.statusText}`);
  }
  return Buffer.from(await res.arrayBuffer());
}

/**
 * Extract `.tar.gz` or `.zip` archive safely after checking entry names for
 * path traversal (`..` or absolute paths).
 */
export function extractArchiveSafely(archivePath, destDir, ext) {
  fs.mkdirSync(destDir, { recursive: true });
  if (ext === "tar.gz") {
    const list = spawnSync("tar", ["-tzf", archivePath], { encoding: "utf8" });
    if (list.status !== 0) {
      throw new Error(`Failed to inspect archive ${archivePath}: ${list.stderr || list.error}`);
    }
    for (const entry of list.stdout.split(/\r?\n/)) {
      const trimmed = entry.trim();
      if (!trimmed) continue;
      if (
        path.isAbsolute(trimmed) ||
        trimmed.startsWith("\\") ||
        trimmed.split(/[\\/]/).includes("..")
      ) {
        throw new Error(`Unsafe archive entry rejected: ${trimmed}`);
      }
    }
    const extract = spawnSync("tar", ["-xzf", archivePath, "-C", destDir], {
      encoding: "utf8",
    });
    if (extract.status !== 0) {
      throw new Error(`Failed to extract archive ${archivePath}: ${extract.stderr || extract.error}`);
    }
    return;
  }

  if (ext === "zip") {
    const list = spawnSync("tar", ["-tf", archivePath], { encoding: "utf8" });
    if (list.status === 0) {
      for (const entry of list.stdout.split(/\r?\n/)) {
        const trimmed = entry.trim();
        if (!trimmed) continue;
        if (
          path.isAbsolute(trimmed) ||
          trimmed.startsWith("\\") ||
          trimmed.split(/[\\/]/).includes("..")
        ) {
          throw new Error(`Unsafe archive entry rejected: ${trimmed}`);
        }
      }
      const extract = spawnSync("tar", ["-xf", archivePath, "-C", destDir], {
        encoding: "utf8",
      });
      if (extract.status !== 0) {
        throw new Error(`Failed to extract zip ${archivePath}: ${extract.stderr || extract.error}`);
      }
      return;
    }
    // Fallback on older Windows hosts without bsdtar zip support.
    const ps = spawnSync(
      "powershell",
      [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Expand-Archive -LiteralPath $env:BP_ARCHIVE -DestinationPath $env:BP_DEST -Force",
      ],
      {
        encoding: "utf8",
        env: { ...process.env, BP_ARCHIVE: archivePath, BP_DEST: destDir },
      },
    );
    if (ps.status !== 0) {
      throw new Error(`Failed to extract zip ${archivePath}: ${ps.stderr || ps.error}`);
    }
    return;
  }

  throw new Error(`Unsupported archive extension: ${ext}`);
}

function findBinaryRecursive(rootDir, exeName) {
  const entries = fs.readdirSync(rootDir, { withFileTypes: true });
  for (const entry of entries) {
    const full = path.join(rootDir, entry.name);
    if (entry.isFile() && entry.name === exeName) {
      return full;
    }
    if (entry.isDirectory()) {
      const nested = findBinaryRecursive(full, exeName);
      if (nested) return nested;
    }
  }
  return null;
}

/**
 * Install or locate a verified `boardproof` binary and return its path plus
 * whether it came from cache/override.
 */
export async function installBinary(options = {}) {
  const env = options.env || process.env;

  // Explicit prebuilt binary override (used by local E2E workflows and air-gapped runners).
  const overridePath = (env.BOARDPROOF_BINARY_PATH || "").trim();
  if (overridePath) {
    const resolved = path.resolve(overridePath);
    if (!fs.existsSync(resolved)) {
      throw new Error(`BOARDPROOF_BINARY_PATH does not exist: ${resolved}`);
    }
    return { binaryPath: resolved, cached: true, version: "local", verifiedSha256: null };
  }

  const target = resolveTarget(
    env.RUNNER_OS || process.platform,
    env.RUNNER_ARCH || process.arch,
  );
  const requested = (env.INPUT_VERSION || "").trim() || "source";
  if (requested === "source") {
    // Build from the Action revision, independent of the consumer's checkout.
    const root = path.resolve(__dirname, "../..");
    const targetDir = path.join(root, "target");
    const build = spawnSync(
      "cargo",
      ["build", "--locked", "--release", "--bin", "boardproof", "--target-dir", targetDir],
      { cwd: root, stdio: "inherit" },
    );
    const binaryPath = path.join(targetDir, "release", target.exe);
    if (build.status !== 0 || !fs.existsSync(binaryPath)) {
      throw new Error(`BoardProof source build failed. ${build.error || "See Cargo output above."}`);
    }
    return { binaryPath, cached: false, version: "source", verifiedSha256: null };
  }

  const manifest = options.manifest || loadReleaseManifest(options.manifestPath);
  const version = resolveVersion(requested, manifest);
  const pins = manifest.releases?.[version]?.[target.triple];
  const validDigest = (value) => typeof value === "string" && /^[a-f0-9]{64}$/i.test(value);
  if (!validDigest(pins?.sha256) || !validDigest(pins?.binary_sha256)) {
    throw new Error(
      `Missing pinned archive or binary SHA-256 for ${version} (${target.triple}). ` +
      "Use version: source or an Action revision with release pins.",
    );
  }
  const cacheRoot =
    (env.RUNNER_TOOL_CACHE || "").trim() || path.join(os.tmpdir(), "boardproof-tool-cache");
  const cacheDir = path.join(cacheRoot, "boardproof", version, target.triple);
  const cachedBin = path.join(cacheDir, target.exe);
  if (fs.existsSync(cachedBin)) {
    return {
      binaryPath: cachedBin,
      cached: true,
      version,
      verifiedSha256: verifyFileSha256(cachedBin, pins.binary_sha256),
    };
  }

  const repo = (env.BOARDPROOF_RELEASE_REPO || manifest.default_repository || "tymm0/boardproof").trim();
  const baseUrl = (
    env.BOARDPROOF_RELEASE_BASE_URL ||
    `https://github.com/${repo}/releases/download/${version}`
  ).replace(/\/+$/, "");
  const asset = archiveFileName(version, target);
  const archiveUrl = `${baseUrl}/${asset}`;
  const sumsUrl = `${baseUrl}/SHA256SUMS.txt`;

  const tempRoot = fs.mkdtempSync(
    path.join((env.RUNNER_TEMP || "").trim() || os.tmpdir(), "boardproof-dl-"),
  );
  try {
    const [sumsBuf, archiveBuf] = await Promise.all([
      fetchBuffer(sumsUrl),
      fetchBuffer(archiveUrl),
    ]);
    const sums = parseSha256Sums(sumsBuf.toString("utf8"));
    const releaseExpected = sums.get(asset);
    if (!releaseExpected) {
      throw new Error(`SHA256SUMS.txt does not contain an entry for ${asset}`);
    }

    const pinnedExpected = pins.sha256.toLowerCase();
    if (pinnedExpected !== releaseExpected) {
      throw new Error(
        `Release SHA256SUMS.txt digest for ${asset} (${releaseExpected}) does not match Action pinned manifest (${pinnedExpected})`,
      );
    }

    const archivePath = path.join(tempRoot, asset);
    fs.writeFileSync(archivePath, archiveBuf);
    verifyFileSha256(archivePath, pinnedExpected, asset);

    const extractDir = path.join(tempRoot, "extracted");
    extractArchiveSafely(archivePath, extractDir, target.ext);
    const extractedBin = findBinaryRecursive(extractDir, target.exe);
    if (!extractedBin) {
      throw new Error(`Expected executable "${target.exe}" not found inside ${asset}`);
    }

    fs.mkdirSync(cacheDir, { recursive: true });
    // Stage on the cache volume so concurrent readers only see complete binaries.
    const stage = fs.mkdtempSync(path.join(cacheDir, "install-"));
    try {
      const stagedBin = path.join(stage, target.exe);
      fs.copyFileSync(extractedBin, stagedBin);
      verifyFileSha256(stagedBin, pins.binary_sha256);
      if (target.ext !== "zip") fs.chmodSync(stagedBin, 0o755);
      try {
        fs.renameSync(stagedBin, cachedBin);
      } catch (err) {
        // Windows may deny replacement of a running binary installed by another job.
        if (!fs.existsSync(cachedBin)) throw err;
      }
    } finally {
      fs.rmSync(stage, { recursive: true, force: true });
    }

    return {
      binaryPath: cachedBin,
      cached: false,
      version,
      verifiedSha256: verifyFileSha256(cachedBin, pins.binary_sha256),
    };
  } finally {
    fs.rmSync(tempRoot, { recursive: true, force: true });
  }
}

export function writeGitHubOutput(outputFile, pairs) {
  if (!outputFile) return;
  const lines = [];
  for (const [key, value] of Object.entries(pairs)) {
    const str = String(value ?? "");
    if (str.includes("\n") || str.includes("\r")) {
      const delim = "BP_EOF_8f4c2a91";
      lines.push(`${key}<<${delim}\n${str}\n${delim}`);
    } else {
      lines.push(`${key}=${str}`);
    }
  }
  fs.appendFileSync(outputFile, `${lines.join("\n")}\n`, "utf8");
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  installBinary()
    .then((res) => {
      writeGitHubOutput(process.env.GITHUB_OUTPUT, {
        "binary-path": res.binaryPath,
        "resolved-version": res.version,
      });
      console.log(`BoardProof binary ready (${res.version})`);
    })
    .catch((err) => {
      console.error(`BoardProof install failed: ${err.message}`);
      process.exit(2);
    });
}
