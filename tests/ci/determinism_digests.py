"""Generate and compare cross-OS, cross-thread SHA-256 report digests.

Used in CI to enforce bit-for-bit identical Terminal, JSON, SARIF, HTML, and
Markdown outputs across Linux x86_64, macOS ARM64, Windows x86_64, and
RAYON_NUM_THREADS=1 vs 8, plus SARIF 2.1.0 and JSON Schema validation.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

DEFAULT_AS_OF = "2026-12-01"

FORMATS = ("terminal", "json", "sarif", "html", "markdown")
CASES = [
    ("dated_waiver", "tests/fixtures/waivers/nearby_clearance_no_collision/board.kicad_pcb",
     ["--config", "tests/fixtures/waivers/nearby_clearance_no_collision/dated.toml", "--engines", "rp"]),
    ("compat_kicad9_buses", "tests/fixtures/compat/kicad9_harness_buses/main.kicad_sch", []),
    ("compat_kicad10_roots", "tests/fixtures/compat/kicad10_multi_root_sheets/main.kicad_sch", []),
    ("dfm_near_endpoint", "tests/fixtures/dfm/dfm009_acute_junctions/near_endpoint.kicad_pcb", []),
    ("compat_kicad9_crossing", "tests/fixtures/compat/v01_same_board_kicad9_vs_10/kicad9/board.kicad_pcb", []),
    ("dfm_4l_precision", "tests/fixtures/dfm/jlcpcb_4l/board.kicad_pcb", ["--fab", "jlcpcb", "--silkscreen", "high-precision"]),
    ("dfm_multifab", "tests/fixtures/dfm/dfm004_multifab_independent/board.kicad_pcb", ["--fab-profile", "jlcpcb-2l-1oz,eurocircuits-2l-class6"]),
    ("thm_parallel_drop", "tests/fixtures/thm/thm002_parallel_nodal_drop/parallel.kicad_pcb", []),
    ("ee_usbc_shared_cc", "tests/fixtures/ee/ee003_usbc_shared_cc/main.kicad_sch", []),
    ("real_plant133", "tests/corpus/smoke/plant133/Plant1337.kicad_pro", []),
    ("real_spdif_mixer", "tests/corpus/smoke/asynchronous_spdif_mixer/MIxer_SPDIF_V1.0.kicad_pro", []),
]


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def validate_sarif_structural(sarif_bytes: bytes, label: str) -> None:
    doc = json.loads(sarif_bytes.decode("utf-8"))
    assert doc.get("version") == "2.1.0", f"{label}: unexpected SARIF version {doc.get('version')}"
    runs = doc.get("runs")
    assert isinstance(runs, list) and len(runs) == 1, f"{label}: expected 1 SARIF run"
    run = runs[0]
    rules = run["tool"]["driver"]["rules"]
    for res in run["results"]:
        rule_id = res["ruleId"]
        idx = res["ruleIndex"]
        assert rules[idx]["id"] == rule_id, f"{label}: ruleIndex {idx} != {rule_id}"
        for loc in res.get("locations", []):
            phys = loc["physicalLocation"]
            uri = phys["artifactLocation"]["uri"]
            assert "\\" not in uri, f"{label}: backslash in SARIF URI: {uri}"
            region = phys.get("region")
            if region is not None and "startLine" in region:
                assert region["startLine"] >= 1, f"{label}: startLine < 1"


def generate(bin_path: Path, repo_root: Path, out_path: Path, sarif_schema: Path | None) -> int:
    validator = None
    if sarif_schema:
        import jsonschema  # type: ignore

        schema_doc = json.loads(sarif_schema.read_text(encoding="utf-8"))
        validator = jsonschema.Draft7Validator(schema_doc)

    # Also verify `boardproof schema` output is deterministic and valid JSON Schema.
    schema_proc = subprocess.run(
        [str(bin_path), "schema"],
        cwd=repo_root,
        capture_output=True,
        check=True,
    )
    schema_doc = json.loads(schema_proc.stdout.decode("utf-8"))
    assert "2020-12" in schema_doc.get("$schema", ""), "expected Draft 2020-12 schema"

    digests: dict[str, str] = {"boardproof_schema_json": sha256_bytes(schema_proc.stdout)}

    for name, rel_target, extra in CASES:
        with tempfile.TemporaryDirectory() as tmp:
            t1_dir = Path(tmp) / "t1"
            t8_dir = Path(tmp) / "t8"
            t1_dir.mkdir()
            t8_dir.mkdir()

            snapshots: list[dict[str, bytes]] = []
            codes: list[int] = []
            for threads, out_dir in [("1", t1_dir), ("8", t8_dir)]:
                env = {**os.environ, "RAYON_NUM_THREADS": threads}
                proc = subprocess.run(
                    [
                        str(bin_path),
                        "check",
                        rel_target,
                        "--format",
                        "terminal",
                        "--color",
                        "never",
                        "--as-of",
                        DEFAULT_AS_OF,
                        "--json-out",
                        str(out_dir / "report.json"),
                        "--sarif-out",
                        str(out_dir / "report.sarif"),
                        "--html-out",
                        str(out_dir / "report.html"),
                        "--markdown-out",
                        str(out_dir / "report.md"),
                        *extra,
                    ],
                    cwd=repo_root,
                    capture_output=True,
                    env=env,
                )
                if proc.returncode not in (0, 1):
                    print(
                        f"ERROR {name} (threads={threads}): exit={proc.returncode}\n"
                        f"{proc.stderr.decode(errors='replace')}",
                        file=sys.stderr,
                    )
                    return 1
                codes.append(proc.returncode)
                snapshots.append(
                    {
                        "terminal": proc.stdout,
                        "json": (out_dir / "report.json").read_bytes(),
                        "sarif": (out_dir / "report.sarif").read_bytes(),
                        "html": (out_dir / "report.html").read_bytes(),
                        "markdown": (out_dir / "report.md").read_bytes(),
                    }
                )

            if codes[0] != codes[1]:
                print(f"NONDETERMINISM {name}: exit codes differ {codes}", file=sys.stderr)
                return 1
            for fmt in FORMATS:
                if not snapshots[0][fmt] or snapshots[0][fmt] != snapshots[1][fmt]:
                    print(f"NONDETERMINISM {name}/{fmt}: 1-thread != 8-thread", file=sys.stderr)
                    return 1
                digests[f"{name}/{fmt}"] = sha256_bytes(snapshots[0][fmt])

            if name == "dated_waiver" and len(json.loads(snapshots[0]["json"])["waived_diagnostics"]) != 1:
                print("Expected one active dated waiver", file=sys.stderr)
                return 1
            validate_sarif_structural(snapshots[0]["sarif"], name)
            if validator is not None:
                sarif_doc = json.loads(snapshots[0]["sarif"].decode("utf-8"))
                errors = sorted(validator.iter_errors(sarif_doc), key=lambda e: list(e.path))
                if errors:
                    first = errors[0]
                    print(
                        f"SARIF SCHEMA ERROR {name} at {list(first.path)}: {first.message}",
                        file=sys.stderr,
                    )
                    return 1

    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(digests, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Wrote {len(digests)} verified digests to {out_path}")
    return 0


def compare(paths: list[Path]) -> int:
    if len(paths) < 2:
        print("Need at least 2 digest files to compare", file=sys.stderr)
        return 2
    loaded = [(p.name, json.loads(p.read_text(encoding="utf-8"))) for p in paths]
    expected = {"boardproof_schema_json"} | {f"{name}/{fmt}" for name, _, _ in CASES for fmt in FORMATS}
    for name, data in loaded:
        if (not isinstance(data, dict) or data.keys() != expected or
                any(not isinstance(v, str) or not re.fullmatch("[0-9a-f]{64}", v) for v in data.values())):
            print(f"Invalid or incomplete digest set in {name}", file=sys.stderr)
            return 1
    ref_name, ref = loaded[0]
    mismatches = 0
    for other_name, other in loaded[1:]:
        all_keys = sorted(set(ref) | set(other))
        for key in all_keys:
            if ref.get(key) != other.get(key):
                print(
                    f"MISMATCH {key}: {ref_name}={ref.get(key)} != {other_name}={other.get(key)}",
                    file=sys.stderr,
                )
                mismatches += 1
    if mismatches:
        print(f"FAILED: {mismatches} cross-OS digest mismatches", file=sys.stderr)
        return 1
    print(f"OK: {len(ref)} digests match bit-for-bit across {[n for n, _ in loaded]}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    g = sub.add_parser("generate")
    g.add_argument("--bin", type=Path, required=True)
    g.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parents[2])
    g.add_argument("--out", type=Path, required=True)
    g.add_argument("--sarif-schema", type=Path, default=None)

    c = sub.add_parser("compare")
    c.add_argument("files", nargs="+", type=Path)

    args = parser.parse_args()
    if args.cmd == "generate":
        return generate(args.bin, args.repo_root, args.out, args.sarif_schema)
    return compare(args.files)


if __name__ == "__main__":
    raise SystemExit(main())
