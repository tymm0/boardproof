"""Score current diagnostics against independent, versioned review evidence."""
from __future__ import annotations

import argparse
import collections
import json
import re
import subprocess
from decimal import Decimal
from pathlib import Path

from mutations import run_seeds
from pins import ensure_cached, load_manifest

CORE = {f"{engine}-{i:03}" for engine, count in (("DFM", 12), ("EE", 12), ("THM", 5), ("RP", 4))
        for i in range(1, count + 1)}
# A separate source-level check of the two pinned standard JLCPCB 1 oz width limits.
# This four-layer design does not meet the pinned 1 oz profile assumptions.
UNMATCHED_STACKUPS = {"forrestrae/teensy-sound-sensor-pcb"}
WIDTHS = {"jlcpcb-2l-1oz": 127_000, "jlcpcb-4l-1oz": 90_000}


def width_audit(pcb, report):
    """Check routed primitives independently of BoardProof's IR, using source UUIDs."""
    profiles = report["project"]["fab_profiles"]
    if len(profiles) != 1 or profiles[0] not in WIDTHS:
        return None
    source = pcb.read_text(encoding="utf-8")
    limit = WIDTHS[profiles[0]]
    expected, seen = set(), set()
    # KiCad's native writer emits each top-level primitive at one tab of indentation.
    for match in re.finditer(r"(?m)^\t\((?:segment|arc)\s.*?(?=^\t\)|\Z)", source, re.S):
        body = match[0]
        width = re.search(r"\(width\s+([0-9.]+)\)", body)
        uid = re.search(r'\(uuid\s+"?([a-f0-9-]{36})"?\)', body)
        if not width or not uid or uid[1] in seen:
            raise ValueError(f"ambiguous routed primitive in {pcb}")
        seen.add(uid[1])
        if Decimal(width[1]) * 1_000_000 < limit:
            expected.add(uid[1])
    if not seen or len(seen) != len(re.findall(r"(?m)^\s*\(segment\s", source)) + len(
            re.findall(r"(?m)^\t\(arc\s", source)):
        raise ValueError(f"unsupported source layout in {pcb}")
    detected = set()
    for finding in report["diagnostics"]:
        if finding["rule_id"] == "DFM-001" and finding["subtype"] == "trace_width":
            ids = finding["kicad_uuids"]
            if len(ids) != 1 or ids[0] in detected or finding["severity"] != "error":
                raise ValueError(f"ambiguous width result in {pcb}")
            detected.add(ids[0])
    return {"opportunities": len(seen), "tp": sorted(expected & detected),
            "fp": sorted(detected - expected), "fn": sorted(expected - detected)}


def ratio(numerator, denominator):
    return numerator / denominator if denominator else None


def load_evidence(path, rows):
    """Expand frozen review decisions without consulting the current diagnostics."""
    labels = json.loads(path.read_bytes())
    if not labels["production"]:
        return labels
    review = json.loads(path.with_name("review_cohort.json").read_bytes())
    if (review["schema"] != 1 or review["manifest_sha256"] != labels["manifest_sha256"]
            or review["boards"].keys() != labels["production"].keys()):
        raise ValueError("production case inventory differs from review")
    by_repo = {row["repository"]: row for row in rows}
    for repo, proof in labels["production"].items():
        row = by_repo[repo]
        if (any(proof[k] != row[k] for k in ("entry", "revision", "sha256"))
                or proof["readme"].lower() != "readme.md"
                or row["notices"].get(proof["readme"]) != proof["readme_sha256"]
                or type(proof["readme_line"]) is not int or proof["readme_line"] < 1):
            raise ValueError(f"production evidence is stale for {repo}")
        groups = review["boards"][repo]
        if not groups or not all(groups.values()):
            raise ValueError(f"empty production review for {repo}")
        for group, cases in groups.items():
            rule, _ = group.split("/", 1)
            method = review["methods"][group]
            for locator, fingerprints in cases.items():
                keys = fingerprints.split()
                if (not locator.strip() or not keys
                        or any(not re.fullmatch("[0-9a-f]{16}", fp) for fp in keys)):
                    raise ValueError(f"invalid production case for {repo} {group}")
                labels["cases"].append({
                    "repository": repo, "rule": rule, "defect": f"{group} {locator}",
                    "reviewer": proof["reviewer"], "evidence": method["evidence"],
                    "kind": method["kind"], "fingerprints": keys,
                    "regression": method.get("regression", False),
                })
    return labels


def score(catalog, reports, evidence, digest, seeds=()):
    if evidence["schema"] != 1 or evidence["manifest_sha256"] != digest:
        raise ValueError("labels must match the corpus revision")
    rules = {r["id"]: r for r in catalog if r["id"] in CORE}
    if rules.keys() != CORE:
        raise ValueError("expected the complete 33-rule catalog")
    if not reports or not set(evidence["production"]).issubset(reports):
        raise ValueError("missing reports for audited boards")
    problems = []
    reviewed = set()
    defects = set()
    counts = {r: collections.Counter() for r in rules}
    by_severity = collections.defaultdict(collections.Counter)
    production = evidence["production"]
    if len(production) < 25:
        problems.append(f"production evidence for {len(production)}/25 boards")
    for repo, proof in production.items():
        if not proof["reviewer"].strip() or not proof["evidence"].strip():
            raise ValueError(f"missing production evidence for {repo}")
    active = {}
    for repo, report in reports.items():
        for finding in report["diagnostics"]:
            if finding["rule_id"] in CORE:
                key = repo, finding["fingerprint"]
                if key in active:
                    raise ValueError(f"duplicate diagnostic {key}")
                active[key] = finding
    decisions = []
    for seed in seeds:
        identity = seed["repository"], seed["rule"], seed["feature"]
        if (identity in defects or identity[0] not in reports or seed["kind"] != "seeded_real_board"
                or type(seed["detected"]) is not bool or seed["detected"] != bool(seed["hits"])):
            raise ValueError("duplicate or unknown seed")
        defects.add(identity)
        counts[seed["rule"]]["seed_tp" if seed["detected"] else "seed_fn"] += 1
    for case in evidence["cases"]:
        rule, repo, kind = case["rule"], case["repository"], case["kind"]
        identity = repo, rule, case["defect"]
        if (rule not in rules or repo not in reports or identity in defects
                or not all(case[k].strip() for k in ("reviewer", "evidence", "defect"))
                or kind not in ("real_issue", "clean")):
            raise ValueError(f"ambiguous or incomplete label {identity}")
        defects.add(identity)
        # All fingerprints for one physical defect count once. Absence of a
        # known positive is a false negative, never a reason to drop a label.
        keys = [(repo, fp) for fp in case["fingerprints"]]
        if not keys or len(set(keys)) != len(keys) or reviewed.intersection(keys):
            raise ValueError(f"missing or reused fingerprint for {identity}")
        reviewed.update(keys)
        hits = [active[key] for key in keys if key in active
                and active[key]["severity"] in ("warning", "error")]
        if any(h["rule_id"] != rule for h in hits):
            raise ValueError("label matches the wrong rule")
        verdict = ("fp" if hits else "tn") if kind == "clean" else ("tp" if hits else "fn")
        counts[rule][verdict] += 1
        decisions.append({**case, "verdict": verdict})
        if hits and repo in production:
            severity = max((h["severity"] for h in hits), key=("info", "warning", "error").index)
            by_severity[severity][verdict] += 1
    outstanding = [key for key, d in active.items() if key[0] in production and key not in reviewed
                   and d["severity"] in ("error", "warning")]
    if outstanding:
        problems.append(f"{len(outstanding)} unreviewed production findings")
    rates = {}
    for severity, ceiling in (("error", .05), ("warning", .15)):
        items = by_severity[severity]
        rate = ratio(items["fp"], items["tp"] + items["fp"])
        rates[severity] = {"tp": items["tp"], "fp": items["fp"], "false_fraction": rate}
        if rate is None or rate >= ceiling:
            problems.append(f"{severity} false-positive fraction missing or >= {ceiling}")
    per_rule = {}
    for rule, meta in sorted(rules.items()):
        c = counts[rule]
        n = c["tp"] + c["fn"]
        recall = ratio(c["tp"], n)
        per_rule[rule] = {**{k: c[k] for k in ("tp", "fp", "tn", "fn", "seed_tp", "seed_fn")},
                          "recall": recall, "precision": ratio(c["tp"], c["tp"] + c["fp"])}
        if (n and not c["tp"]) or (n >= 5 and recall < (.85 if meta["confidence"] == "medium" else .90)):
            problems.append(f"{rule} recall below threshold")
        if n < 5 and meta["default_severity"] in ("error", "warning") and (c["seed_tp"] < 3 or c["seed_fn"]):
            problems.append(f"{rule} needs three passing seeded cases or demotion")
    return {"manifest_sha256": digest, "rules": per_rule, "production": rates, "blockers": problems,
            "cases": decisions, "production_boards": sorted(production),
            "production_summary": {
                "boards": len(production), "unreviewed": len(outstanding),
                "findings": sum(repo in production and d["severity"] in ("warning", "error")
                                for (repo, _), d in active.items()),
                **{v: sum(d["repository"] in production and d["verdict"] == v for d in decisions)
                   for v in ("tp", "fp", "tn", "fn")},
            }}


def review_cohort(rows, reports, widths, cache, labels):
    """Attach pinned upstream build evidence and show changes requiring review."""
    by_repo = {r["repository"]: r for r in rows}
    reviewed = {(c["repository"], fp) for c in labels["cases"] for fp in c["fingerprints"]}
    cohort = {}
    for repo, proof in labels["production"].items():
        row = by_repo[repo]
        source = (cache / repo / row["revision"] / row["entry"]).with_suffix(".kicad_pcb")
        lines = source.read_text(encoding="utf8").splitlines()
        readme = cache / repo / row["revision"] / proof["readme"]
        if proof["readme_line"] > len(readme.read_text(encoding="utf8").splitlines()):
            raise ValueError(f"missing build evidence line for {repo}")
        url = f"https://github.com/{repo}/blob/{row['revision']}/{proof['readme']}#L{proof['readme_line']}"
        queue = collections.defaultdict(list)
        confirmed = []
        for d in reports[repo]["diagnostics"]:
            if d["rule_id"] not in CORE or d["severity"] not in ("error", "warning"):
                continue
            line = d["location"]["line"]
            if d["rule_id"] == "DFM-008" and line and silk_evidence(lines, line, d):
                confirmed.append(d["fingerprint"])
            if (repo, d["fingerprint"]) not in reviewed:
                queue[d["rule_id"]].append(d["fingerprint"])
        cohort[repo] = {"build_evidence": url, "note": proof["evidence"],
                        "production_reviewed": not queue,
                        "width_counts": {k: len(widths[repo][k]) for k in ("tp", "fp", "fn")} if repo in widths else None,
                        "silk_dimensions_confirmed": confirmed, "pending_review": dict(queue)}
    return cohort


def silk_evidence(lines, line, finding):
    """Corroborate reported dimensions at the source. No inference about unreported text."""
    subtype = finding["subtype"]
    if subtype not in ("stroke_width", "text_height"):
        return False
    head = lines[line - 1]
    indent = head[:len(head) - len(head.lstrip())]
    body = []
    for i in range(line, len(lines)):
        s = lines[i]
        if s == indent + ")":
            break
        if not s.startswith(indent + "\t"):
            return False
        body.append(s.strip())
    else:
        return False
    metrics = finding["metrics"]
    if (metrics["layer"] not in ("F.SilkS", "B.SilkS")
            or not any(s.startswith(f'(layer "{metrics["layer"]}"') for s in body)
            or "(hide yes)" in body or "(hide)" in body):
        return False
    text = head.lstrip().startswith(("(property ", "(fp_text ", "(gr_text "))
    if subtype == "text_height":
        pattern, limit = r"\(size ([\d.]+) [\d.]+\)", Decimal("1")
    else:
        pattern = r"\(thickness ([\d.]+)\)" if text else r"\(width ([\d.]+)\)"
        limit = Decimal("0.15")
    values = [Decimal(m[1]) for s in body if (m := re.fullmatch(pattern, s))]
    return (len(values) == 1 and 0 < values[0] < limit and values[0] == Decimal(str(metrics["measured_mm"]))
            and Decimal(str(metrics["limit_mm"])) == limit)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("bin", "cache", "reports", "out"):
        parser.add_argument("--" + flag, type=Path, required=True)
    parser.add_argument("--labels", type=Path, default=Path(__file__).with_name("labels.json"))
    parser.add_argument("--require-release", action="store_true")
    parser.add_argument("--aggregate-only", action="store_true", help="omit project details from published output")
    args = parser.parse_args()
    rows, digest = load_manifest()
    reports, widths = {}, {}
    for row in rows:
        report = json.loads((args.reports / (row["sha256"] + ".json")).read_bytes())
        entry = ensure_cached(row, args.cache, offline=True)
        repo = row["repository"]
        project = report["project"]
        if (report["schema"] != "boardproof.report.v1" or project["fab"] != "jlcpcb"
                or project["silkscreen"] != "standard" or project["copper_layers"] != row["layers"]
                or int(project["kicad_version_detected"]) != row["version"]
                or project["entry"] != Path(row["entry"]).with_suffix(".kicad_pcb").as_posix()):
            raise ValueError(f"wrong report for {repo}")
        reports[repo] = report
        audit = width_audit(entry.with_suffix(".kicad_pcb"), report)
        if audit is not None:
            widths[repo] = audit
    labels = load_evidence(args.labels, rows)
    catalog = json.loads(subprocess.check_output([args.bin, "list-rules", "--json"]))
    seeds = run_seeds(args.bin, rows, args.cache)
    result = score(catalog, reports, labels, digest, seeds)
    result["review_cohort"] = review_cohort(rows, reports, widths, args.cache, labels)
    result["mutations"] = seeds
    result["trace_width"] = widths
    totals = {k: sum(len(a[k]) for a in widths.values()) for k in ("tp", "fp", "fn")}
    output = result
    if args.aggregate_only:
        output = {k: result[k] for k in ("manifest_sha256", "rules", "production", "production_summary", "blockers")}
        output["trace_width"] = {**totals, "boards": len(widths),
                                 "opportunities": sum(x["opportunities"] for x in widths.values())}
        output["mutations"] = {"detected": sum(s["detected"] for s in seeds), "total": len(seeds)}
    args.out.write_text(json.dumps(output, indent=2, sort_keys=True) + "\n", encoding="utf8")
    print(f"Trace width on {len(widths)} boards: {totals}")
    print(f"Seeded cases: {sum(s['detected'] for s in seeds)}/{len(seeds)}")
    print("Production:", result["production_summary"])
    for severity, counts in result["production"].items():
        print(severity, counts)
    if result["blockers"]:
        print("Release blockers:", *result["blockers"], sep="\n")
    return int(not all(s["detected"] for s in seeds) or totals["fp"] > 0 or totals["fn"] > 0
               or set(widths) != {r["repository"] for r in rows if r["layers"] in (2, 4)
                                  and r["repository"] not in UNMATCHED_STACKUPS}
               or any(d["verdict"] in ("fp", "fn") for d in result["cases"] if d.get("regression", False))
               or (args.require_release and bool(result["blockers"])))


if __name__ == "__main__":
    raise SystemExit(main())
