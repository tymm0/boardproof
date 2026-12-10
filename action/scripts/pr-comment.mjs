import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { buildCommentMarker, renderActionMarkdown } from "./markdown.mjs";

async function githubRequest(url, options) {
  const res = await fetch(url, options);
  if (!res.ok) {
    const body = await res.text().catch(() => "");
    throw new Error(`GitHub API ${options.method || "GET"} ${url} failed (${res.status}): ${body}`);
  }
  return res;
}

/**
 * Find an existing PR comment matching the exact variant-scoped HTML marker,
 * paginating across all comment pages.
 */
async function findExistingComment(apiBase, repo, prNumber, marker, headers) {
  for (let page = 1; page <= 20; page++) {
    const url = `${apiBase}/repos/${repo}/issues/${prNumber}/comments?per_page=100&page=${page}`;
    const res = await githubRequest(url, { method: "GET", headers });
    const comments = await res.json();
    if (!Array.isArray(comments) || comments.length === 0) {
      return null;
    }
    const found = comments.find(
      (c) => typeof c.body === "string" && c.body.includes(marker),
    );
    if (found) {
      return found;
    }
    if (comments.length < 100) {
      return null;
    }
  }
  return null;
}

/**
 * Idempotently create or update the variant-scoped BoardProof PR summary comment.
 */
export async function upsertPrComment(options = {}) {
  const env = options.env || process.env;
  const eventName = (env.GITHUB_EVENT_NAME || "").trim();
  if (eventName !== "pull_request" && eventName !== "pull_request_target") {
    return { skipped: true, reason: `event_name=${eventName || "(empty)"}` };
  }

  const eventPath = env.GITHUB_EVENT_PATH;
  const payload = eventPath && fs.existsSync(eventPath)
    ? JSON.parse(fs.readFileSync(eventPath, "utf8"))
    : {};
  const pr = payload.pull_request;
  const prNumber = options.prNumber ?? pr?.number ?? payload.number;
  if (!Number.isInteger(prNumber) || prNumber <= 0) {
    return { skipped: true, reason: "no pull_request number in event payload" };
  }

  const repo = (env.GITHUB_REPOSITORY || "").trim();
  const head = pr?.head?.repo;
  const baseName = pr?.base?.repo?.full_name || repo;
  const fromFork = head?.full_name
    ? head.full_name.toLowerCase() !== baseName.toLowerCase()
    : head?.fork || head === null;
  if (eventName === "pull_request" && fromFork) {
    return { skipped: true, reason: "read-only fork pull request" };
  }
  if (env.GITHUB_ACTOR === "dependabot[bot]" || pr?.user?.login === "dependabot[bot]") {
    return { skipped: true, reason: "read-only Dependabot pull request" };
  }

  const token = (env.GITHUB_TOKEN || "").trim();
  if (!token) {
    throw new Error("GITHUB_TOKEN is required when post-pr-comment is enabled");
  }

  if (!repo || !repo.includes("/")) {
    throw new Error(`Invalid GITHUB_REPOSITORY: "${repo}"`);
  }

  const jsonPath = (options.jsonPath || env.BOARDPROOF_JSON_PATH || "").trim();
  if (!jsonPath || !fs.existsSync(jsonPath)) {
    throw new Error(`BoardProof JSON report not found at "${jsonPath}"`);
  }

  const report = JSON.parse(fs.readFileSync(jsonPath, "utf8"));
  const target = (env.INPUT_TARGET || report.project?.entry || ".").trim() || ".";
  const variant =
    (env.BOARDPROOF_RESOLVED_VARIANT || env.INPUT_VARIANT || report.project?.variant || "default").trim() ||
    "default";

  const marker = buildCommentMarker(target, variant);
  const serverUrl = (env.GITHUB_SERVER_URL || "").replace(/\/+$/, "");
  const runId = (env.GITHUB_RUN_ID || "").trim();
  const runUrl =
    serverUrl && repo && runId ? `${serverUrl}/${repo}/actions/runs/${runId}` : "";
  const uploadArtifact =
    String(env.INPUT_UPLOAD_HTML_ARTIFACT || "").trim().toLowerCase() === "true";

  const body = renderActionMarkdown(report, {
    target,
    variant,
    artifactName: uploadArtifact ? (env.INPUT_ARTIFACT_NAME || "boardproof-report").trim() : "",
    artifactUrl: (env.BOARDPROOF_ARTIFACT_URL || "").trim(),
    runUrl,
  });

  const apiBase = (env.GITHUB_API_URL || "https://api.github.com").replace(/\/+$/, "");
  const headers = {
    Accept: "application/vnd.github+json",
    Authorization: `Bearer ${token}`,
    "Content-Type": "application/json",
    "User-Agent": "boardproof-github-action",
    "X-GitHub-Api-Version": "2022-11-28",
  };

  const existing = await findExistingComment(apiBase, repo, prNumber, marker, headers);
  if (existing) {
    const patchUrl = `${apiBase}/repos/${repo}/issues/comments/${existing.id}`;
    const res = await githubRequest(patchUrl, {
      method: "PATCH",
      headers,
      body: JSON.stringify({ body }),
    });
    const updated = await res.json();
    return { action: "updated", commentId: updated.id ?? existing.id, marker };
  }

  const createUrl = `${apiBase}/repos/${repo}/issues/${prNumber}/comments`;
  const res = await githubRequest(createUrl, {
    method: "POST",
    headers,
    body: JSON.stringify({ body }),
  });
  const created = await res.json();
  return { action: "created", commentId: created.id, marker };
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  upsertPrComment()
    .then((res) => {
      if (res.skipped) {
        console.log(`BoardProof PR comment skipped (${res.reason}).`);
      } else {
        console.log(`BoardProof PR comment ${res.action} (id: ${res.commentId}).`);
      }
    })
    .catch((err) => {
      console.error(`BoardProof PR comment failed: ${err.message}`);
      process.exit(1);
    });
}
