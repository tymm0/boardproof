"""Run BoardProof across the pinned real-world open-source KiCad corpus.

Fetches `.kicad_pro`, `.kicad_sch`, `.kicad_pcb`, and `.kicad_dru` files from
the pinned GitHub revisions in `tests/parity/corpus.json` into a reusable cache
directory, runs `boardproof check` on every project, and reports parse success
rate, timeouts/panics, latency (p50/p95/max), and per-rule hit distribution.

Usage:
  python tests/corpus/run_corpus.py --bin target/release/boardproof --cache .corpus-cache
"""

from __future__ import annotations

import argparse
import collections
import io
import json
import math
import os
import subprocess
import sys
import tempfile
import time
import urllib.request
import zipfile
from pathlib import Path, PurePosixPath

KICAD_SUFFIXES = (".kicad_pro", ".kicad_sch", ".kicad_pcb", ".kicad_dru")
DEFAULT_AS_OF = "2026-12-01"
PERMISSIVE_LICENSES = {
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "CC0-1.0",
    "CERN-OHL-P-2.0",
}


def github_headers() -> dict[str, str]:
    headers = {"User-Agent": "boardproof-corpus-runner"}
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    return headers


def fetch_bytes(url: str, timeout: int = 90) -> bytes:
    req = urllib.request.Request(url, headers=github_headers())
    with urllib.request.urlopen(req, timeout=timeout) as response:
        return response.read()


def ensure_cached(row: dict, cache: Path) -> Path:
    repo = row["repository"]
    revision = row["revision"]
    entry = row["entry"]
    folder = cache / repo / revision
    project = folder / entry
    marker = folder / ".corpus_v2_with_pcb"
    if project.is_file() and marker.is_file():
        return project

    folder.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache) as tmp:
        staging = Path(tmp) / "sources"
        staging.mkdir(parents=True, exist_ok=True)
        if "files" in row:
            files = list(row["files"])
            # Also grab sibling .kicad_pcb / .kicad_dru if entry is a .kicad_pro
            pcb_rel = str(PurePosixPath(entry).with_suffix(".kicad_pcb"))
            if pcb_rel not in files:
                files.append(pcb_rel)
            for rel in files:
                dest = staging / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                url = f"https://raw.githubusercontent.com/{repo}/{revision}/{rel}"
                try:
                    dest.write_bytes(fetch_bytes(url))
                except Exception:
                    if rel in row["files"]:
                        raise
        else:
            url = f"https://codeload.github.com/{repo}/zip/{revision}"
            archive = zipfile.ZipFile(io.BytesIO(fetch_bytes(url)))
            with archive:
                staging_resolved = staging.resolve()
                for member in archive.infolist():
                    if member.is_dir():
                        continue
                    parts = PurePosixPath(member.filename).parts[1:]
                    if not parts:
                        continue
                    rel = PurePosixPath(*parts)
                    if rel.suffix not in KICAD_SUFFIXES:
                        continue
                    dest = (staging / rel).resolve()
                    if not dest.is_relative_to(staging_resolved):
                        raise ValueError(f"unsafe archive member in {repo}: {member.filename}")
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(archive.read(member))

        (staging / ".corpus_v2_with_pcb").write_text("ok\n", encoding="utf-8")
        if folder.exists():
            import shutil

            shutil.rmtree(folder)
        staging.rename(folder)

    return project


def percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, math.ceil(pct / 100.0 * len(ordered)) - 1))
    return ordered[idx]


def run_board(
    bin_path: Path,
    project: Path,
    timeout: int,
    check_determinism: bool,
) -> dict:
    cmd = [
        str(bin_path),
        "check",
        str(project),
        "--format",
        "json",
        "--as-of",
        DEFAULT_AS_OF,
    ]
    env1 = {**os.environ, "RAYON_NUM_THREADS": "1"}
    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=timeout,
            env=env1,
        )
    except subprocess.TimeoutExpired:
        return {
            "status": "timeout",
            "exit_code": None,
            "runtime_ms": round((time.perf_counter() - t0) * 1000.0, 1),
            "error": f"timed out after {timeout}s",
        }

    elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 1)
    if proc.returncode not in (0, 1):
        return {
            "status": "parse_or_crash",
            "exit_code": proc.returncode,
            "runtime_ms": elapsed_ms,
            "error": (proc.stderr or proc.stdout).strip()[:600],
        }

    report = json.loads(proc.stdout)
    determinism_ok = True
    if check_determinism:
        env8 = {**os.environ, "RAYON_NUM_THREADS": "8"}
        proc8 = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=timeout,
            env=env8,
        )
        determinism_ok = proc8.returncode == proc.returncode and proc8.stdout == proc.stdout

    by_rule = collections.Counter(d["rule_id"] for d in report.get("diagnostics", []))
    by_sev = collections.Counter(d["severity"] for d in report.get("diagnostics", []))
    proj = report.get("project", {})
    return {
        "status": "ok" if determinism_ok else "nondeterministic",
        "exit_code": proc.returncode,
        "runtime_ms": elapsed_ms,
        "copper_layers": proj.get("copper_layers"),
        "kicad_version": proj.get("kicad_version_detected"),
        "total_diagnostics": len(report.get("diagnostics", [])),
        "by_severity": dict(sorted(by_sev.items())),
        "by_rule": dict(sorted(by_rule.items())),
        "determinism_ok": determinism_ok,
    }


def render_markdown(summary: dict) -> str:
    lines = [
        "# BoardProof Real-Board Corpus Report",
        "",
        f"- **Boards evaluated:** {summary['total_boards']}",
        f"- **Clean parse & run:** {summary['ok_boards']} / {summary['total_boards']} ({summary['parse_rate_pct']:.1f}%)",
        f"- **Parse/crash failures:** {summary['parse_or_crash']}",
        f"- **Timeouts:** {summary['timeouts']}",
        f"- **Nondeterministic runs:** {summary['nondeterministic']}",
        f"- **Latency (ms):** p50 = `{summary['latency_ms']['p50']}`, p95 = `{summary['latency_ms']['p95']}`, max = `{summary['latency_ms']['max']}`",
        "",
        "## Per-Rule Hit Distribution",
        "",
        "| Rule ID | Boards Hit | Total Diagnostics |",
        "| :--- | ---: | ---: |",
    ]
    for rule_id, stats in sorted(summary["rule_distribution"].items()):
        lines.append(f"| `{rule_id}` | {stats['boards']} | {stats['total']} |")

    failures = [b for b in summary["boards"] if b["status"] != "ok"]
    if failures:
        lines.extend(["", "## Failures", ""])
        for b in failures:
            lines.append(
                f"- **{b['repository']}** (`{b['entry']}`): `{b['status']}` (exit={b['exit_code']}, {b['runtime_ms']} ms) — `{b.get('error', '')}`"
            )
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, required=True, help="Path to boardproof executable")
    parser.add_argument(
        "--manifest",
        type=Path,
        default=Path(__file__).resolve().parents[1] / "parity" / "corpus.json",
        help="Path to pinned corpus manifest JSON",
    )
    parser.add_argument("--cache", type=Path, required=True, help="Directory for cached repositories")
    parser.add_argument("--timeout", type=int, default=30, help="Per-board timeout in seconds")
    parser.add_argument("--limit", type=int, default=0, help="Optional limit on number of boards")
    parser.add_argument(
        "--determinism",
        action="store_true",
        help="Also verify RAYON_NUM_THREADS=1 vs 8 byte-for-byte determinism per board",
    )
    parser.add_argument(
        "--min-parse-rate",
        type=float,
        default=0.95,
        help="Minimum clean parse & execution rate required for exit code 0",
    )
    parser.add_argument("--json-out", type=Path, help="Optional JSON summary output path")
    parser.add_argument("--markdown-out", type=Path, help="Optional Markdown summary output path")
    args = parser.parse_args()

    rows = json.loads(args.manifest.read_text(encoding="utf-8"))
    for row in rows:
        lic = row.get("license")
        if lic not in PERMISSIVE_LICENSES:
            raise SystemExit(
                f"Refusing to fetch {row.get('repository')}: license {lic!r} is not in "
                f"permissive allowlist {sorted(PERMISSIVE_LICENSES)}"
            )
    if args.limit > 0:
        rows = rows[: args.limit]
    args.cache.mkdir(parents=True, exist_ok=True)

    results = []
    rule_boards: collections.Counter[str] = collections.Counter()
    rule_totals: collections.Counter[str] = collections.Counter()
    runtimes: list[float] = []

    for row in rows:
        repo = row["repository"]
        entry = row["entry"]
        try:
            project = ensure_cached(row, args.cache)
            res = run_board(args.bin, project, args.timeout, args.determinism)
        except Exception as exc:
            res = {
                "status": "fetch_error",
                "exit_code": None,
                "runtime_ms": 0.0,
                "error": str(exc),
            }
        res["repository"] = repo
        res["revision"] = row["revision"]
        res["entry"] = entry
        results.append(res)

        if res["status"] == "ok":
            runtimes.append(res["runtime_ms"])
            for rule_id, count in res["by_rule"].items():
                rule_boards[rule_id] += 1
                rule_totals[rule_id] += count
        print(
            f"[{res['status']:15}] {repo:45} | {res['runtime_ms']:7.1f} ms | "
            f"layers={res.get('copper_layers')} | diags={res.get('total_diagnostics', '-')}",
            flush=True,
        )

    total = len(results)
    ok = sum(1 for r in results if r["status"] == "ok")
    parse_or_crash = sum(1 for r in results if r["status"] == "parse_or_crash")
    timeouts = sum(1 for r in results if r["status"] == "timeout")
    nondet = sum(1 for r in results if r["status"] == "nondeterministic")
    parse_rate = (ok / total) if total else 0.0

    summary = {
        "total_boards": total,
        "ok_boards": ok,
        "parse_or_crash": parse_or_crash,
        "timeouts": timeouts,
        "nondeterministic": nondet,
        "parse_rate_pct": round(parse_rate * 100.0, 2),
        "latency_ms": {
            "p50": round(percentile(runtimes, 50), 1),
            "p95": round(percentile(runtimes, 95), 1),
            "max": round(max(runtimes) if runtimes else 0.0, 1),
        },
        "rule_distribution": {
            rule_id: {"boards": rule_boards[rule_id], "total": rule_totals[rule_id]}
            for rule_id in sorted(rule_totals)
        },
        "boards": results,
    }

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(render_markdown(summary), encoding="utf-8")

    print(
        f"\nCorpus summary: {ok}/{total} ok ({summary['parse_rate_pct']:.1f}%), "
        f"p50={summary['latency_ms']['p50']} ms, p95={summary['latency_ms']['p95']} ms, "
        f"max={summary['latency_ms']['max']} ms",
        flush=True,
    )

    if nondet > 0 or timeouts > 0 or parse_rate < args.min_parse_rate:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
