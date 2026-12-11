"""Measure the pinned corpus with a stable invocation and a verified offline cache."""
from __future__ import annotations

import argparse
import collections
import concurrent.futures
import json
import math
import os
import subprocess
import time
import zipfile
from pathlib import Path

from pins import MANIFEST, ensure_cached, load_manifest

DEFAULT_AS_OF = "2026-12-01"


def percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, math.ceil(pct / 100.0 * len(ordered)) - 1))
    return ordered[idx]


def run_board(binary, row, folder, timeout, determinism, reports):
    cmd = [str(binary.resolve()), "check", row["entry"], "--format", "json",
           "--color", "never", "--as-of", DEFAULT_AS_OF, "--fab", "jlcpcb"]
    first = None
    for threads in ((1, 8) if determinism else (1,)):
        env = {**os.environ, "RAYON_NUM_THREADS": str(threads)}
        start = time.perf_counter()
        try:
            proc = subprocess.run(cmd, cwd=folder, capture_output=True, timeout=timeout, env=env)
        except subprocess.TimeoutExpired:
            return {"status": "timeout", "threads": threads, "error": f"exceeded {timeout}s"}
        elapsed = (time.perf_counter() - start) * 1000
        if proc.returncode not in (0, 1) or b"panicked" in proc.stderr:
            error = proc.stderr.decode("utf8", "replace")
            status = {2: "invalid_run", 3: "parse_error"}.get(proc.returncode, "crash")
            if "panicked" in error or "stack overflow" in error:
                status = "crash"
            elif first is not None and status == "parse_error":
                status = "nondeterministic"
            return {"status": status, "exit_code": proc.returncode, "threads": threads, "error": error[:600]}
        if first is None:
            first = proc
            runtime = elapsed
        elif (first.returncode, first.stdout) != (proc.returncode, proc.stdout):
            return {"status": "nondeterministic", "error": "exit code or JSON bytes differ"}
    report = json.loads(first.stdout)
    if report["schema"] != "boardproof.report.v1":
        raise ValueError("unexpected CLI report schema")
    project = report["project"]
    if (project["entry"] != Path(row["entry"]).with_suffix(".kicad_pcb").as_posix()
            or int(project["kicad_version_detected"]) != row["version"]
            or project["copper_layers"] != row["layers"]):
        raise ValueError("entry, KiCad version or copper layer count disagrees with manifest")
    findings = report["diagnostics"]
    if not isinstance(findings, list) or not all(isinstance(d, dict) and "severity" in d and "rule_id" in d
                                                 for d in findings):
        raise ValueError("invalid diagnostic list")
    if reports:
        dest = reports / (row["sha256"] + ".json")
        dest.write_bytes(first.stdout)
    return {
        "status": "ok", "exit_code": first.returncode, "runtime_ms": round(runtime, 3),
        "copper_layers": project["copper_layers"], "kicad_version": project["kicad_version_detected"],
        "total_diagnostics": len(findings),
        "by_severity": dict(sorted(collections.Counter(d["severity"] for d in findings).items())),
        "by_rule": dict(sorted(collections.Counter(d["rule_id"] for d in findings).items())),
        "engine_coverage": project.get("engine_coverage", {}),
    }


def evaluate(row, args):
    try:
        ensure_cached(row, args.cache, offline=args.offline)
    except (ValueError, OSError, RuntimeError, zipfile.BadZipFile) as exc:
        return {**row, "status": "fetch_error", "error": str(exc)}
    try:
        folder = args.cache / row["repository"] / row["revision"]
        result = run_board(args.bin, row, folder, args.timeout, args.determinism, args.reports)
    except (OSError, ValueError, KeyError, TypeError) as exc:
        result = {"status": "invalid_run", "error": str(exc)}
    return {**row, **result}


def summarize(results, digest, determinism):
    statuses = collections.Counter(r["status"] for r in results)
    times = [r["runtime_ms"] for r in results if r["status"] == "ok"]
    totals, boards = collections.Counter(), collections.Counter()
    for result in results:
        totals.update(result.get("by_rule", {}))
        boards.update(result.get("by_rule", {}).keys())
    return {
        "schema": 1, "manifest_sha256": digest, "as_of": DEFAULT_AS_OF,
        "threads": [1, 8] if determinism else [1], "fab": "jlcpcb",
        "total_boards": len(results), "ok_boards": len(times), "statuses": dict(sorted(statuses.items())),
        "parse_rate_pct": 100 * len(times) / len(results) if results else 0,
        "latency_ms": {"p50": percentile(times, 50), "p95": percentile(times, 95), "max": max(times, default=0)},
        "rule_distribution": {rule: {"boards": boards[rule], "total": totals[rule]} for rule in sorted(totals)},
        "boards": results,
    }


def passes(summary, minimum):
    # Infrastructure failures, invalid reports, crashes and byte differences are never tolerated.
    return (summary["total_boards"] > 0 and set(summary["statuses"]) <= {"ok", "parse_error"}
            and summary["ok_boards"] / summary["total_boards"] >= minimum)


def render_markdown(summary: dict) -> str:
    lines = [
        "# BoardProof Real-Board Corpus Report",
        "",
        f"- **Boards evaluated:** {summary['total_boards']}",
        f"- **Clean parse & run:** {summary['ok_boards']} / {summary['total_boards']} ({summary['parse_rate_pct']:.1f}%)",
        f"- **Manifest SHA-256** `{summary['manifest_sha256']}`",
        f"- **Outcomes** `{summary['statuses']}`",
        f"- **Latency (ms):** p50 = `{summary['latency_ms']['p50']}`, p95 = `{summary['latency_ms']['p95']}`, max = `{summary['latency_ms']['max']}`",
        "",
        "## Per-Rule Hit Distribution",
        "",
        "| Rule ID | Boards Hit | Total Diagnostics |",
        "| :--- | ---: | ---: |",
    ]
    for rule_id, stats in sorted(summary["rule_distribution"].items()):
        lines.append(f"| `{rule_id}` | {stats['boards']} | {stats['total']} |")

    failures = [b for b in summary.get("boards", []) if b["status"] != "ok"]
    if failures:
        lines.extend(["", "## Failures", ""])
        for b in failures:
            lines.append(
                f"- **{b['repository']}** (`{b['entry']}`): `{b['status']}` (exit={b.get('exit_code')}, {b.get('runtime_ms', '-')} ms) — `{b.get('error', '')}`"
            )
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, required=True, help="Path to boardproof executable")
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--aggregate-only", action="store_true", help="omit project details from published output")
    parser.add_argument("--reports", type=Path, help="Private per-board JSON for calibration")
    parser.add_argument("--jobs", type=int, default=1)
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
        default=0.995,
        help="Minimum clean parse & execution rate required for exit code 0",
    )
    parser.add_argument("--json-out", type=Path, help="Optional JSON summary output path")
    parser.add_argument("--markdown-out", type=Path, help="Optional Markdown summary output path")
    args = parser.parse_args()

    if not 0 < args.min_parse_rate <= 1 or args.limit < 0 or args.jobs < 1 or args.timeout < 1:
        parser.error("invalid threshold, limit, job count or timeout")
    rows, digest = load_manifest(args.manifest, full=not args.limit)
    if args.limit:
        rows = rows[:args.limit]
    if args.reports:
        args.reports.mkdir(parents=True, exist_ok=True)
    results = []
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for result in pool.map(lambda row: evaluate(row, args), rows):
            results.append(result)
            if not args.aggregate_only:
                print(f"[{result['status']}] {result['repository']} {result.get('error', '')}", flush=True)
    summary = summarize(results, digest, args.determinism)
    summary["limited"] = bool(args.limit)
    if args.aggregate_only:
        del summary["boards"]
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(render_markdown(summary), encoding="utf-8")

    print(f"{summary['ok_boards']}/{len(rows)} successful, latency (ms) {summary['latency_ms']}")
    return 0 if passes(summary, args.min_parse_rate) else 1


if __name__ == "__main__":
    raise SystemExit(main())
