"""Linux warm-cache end-to-end budgets on fixed, generated boards."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
import time

# Additional end-to-end checks on pinned, routed projects near the reference scales.
REAL = {"Pakequis/Chaos_papagali": ("small", 41, 362),
        "griffotron/MotionModuleSTM32R8": ("medium", 246, 2348)}

# footprint, track, zone counts, then strict parse ms, full ms and peak MiB ceilings
SCALES = {
    "small": (50, 400, 2, 40, 120, 35),
    "medium": (250, 2500, 8, 150, 500, 120),
    "large": (1000, 12000, 20, 600, 2500, 400),
}


def generate(folder, footprints, tracks, zones):
    """Create new synthetic inputs in an empty temporary directory only."""
    steps = tracks // footprints
    columns = 25
    pitch = steps + 3
    width = columns * pitch
    height = 4 * (footprints // columns)
    pcb = ['(kicad_pcb (version 20260206) (generator "boardproof_fixture")',
           '(layers (0 "F.Cu" signal) (2 "B.Cu" signal))',
           f'(gr_rect (start -1 -1) (end {width+1} {height+1}) (layer "Edge.Cuts") (stroke (width 0.05) (type default)))']
    sch = ['(kicad_sch (version 20260101) (generator "eeschema") (uuid 00000000-0000-4000-8000-000000000000)',
           '(lib_symbols (symbol "Bench:Probe" (symbol "Probe_1_1" (pin passive line (at 0 0 0) (length 0) (name "P") (number "1")))))']
    for i in range(footprints):
        x, y = 1 + i % columns * pitch, 2 + 4 * (i // columns)
        uid = f"00000000-0000-4000-8000-{i+1:012}"
        net = f"N{i}"
        pcb.append(f'(footprint "Bench:Probe" (layer "F.Cu") (at {x} {y}) (uuid "{uid}") '
                   f'(property "Reference" "TP{i}") (property "Value" "Probe") '
                   f'(pad "1" smd rect (at 0 0) (size 0.6 0.6) (layers "F.Cu" "F.Mask") (net "{net}")))')
        sch.append(f'(symbol (lib_id "Bench:Probe") (at {x} {y} 0) (unit 1) (uuid {uid}) '
                   f'(property "Reference" "TP{i}") (property "Value" "Probe")) '
                   f'(global_label "{net}" (at {x} {y} 0))')
        for j in range(steps):
            pcb.append(f'(segment (start {x+j} {y}) (end {x+j+1} {y}) (width 0.2) (layer "F.Cu") (net "{net}"))')
    for i in range(zones):
        x, end = i * width // zones, (i+1) * width // zones
        pts = f'(pts (xy {x} 0) (xy {end} 0) (xy {end} {height}) (xy {x} {height}))'
        pcb.append(f'(zone (net "GND") (layer "B.Cu") (min_thickness 0.25) (fill yes) '
                   f'(polygon {pts}) (filled_polygon (layer "B.Cu") {pts}))')
    for ext, document in (("kicad_pcb", pcb), ("kicad_sch", sch)):
        with (folder / f"bench.{ext}").open("x", encoding="utf8", newline="\n") as output:
            output.write("\n".join(document + [")"]))
    return folder / "bench.kicad_pcb"


def within(measurements, ceilings):
    return all(value < limit for value, limit in zip(measurements, ceilings, strict=True))


def measure(binary, reader, shape, repeats, *, project=None, expected=None):
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        entry = project if project else generate(folder, *shape[:3])
        cmd = ["/usr/bin/time", "-f", "%M", "-o", "rss", str(binary), "check", str(entry),
               "--fab", "jlcpcb", "--as-of", "2026-12-01", "--color", "never", "--format", "terminal",
               "--json-out", "result.json", "--html-out", "result.html", "--sarif-out", "result.sarif"]
        samples = []
        for _ in range(repeats + 1):
            model = json.loads(subprocess.check_output([reader, entry], cwd=folder, timeout=30))
            actual = model["footprints"], model["tracks"], model["zones"]
            if project and actual[:2] != expected:
                raise ValueError(f"unexpected real-board workload {actual}")
            if not project and (actual != shape[:3] or model["components"] != shape[0]):
                raise ValueError(f"wrong generated scale {model}")
            start = time.perf_counter_ns()
            proc = subprocess.run(cmd, cwd=folder, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=30,
                                  env={**os.environ, "RAYON_NUM_THREADS": "4"})
            elapsed = (time.perf_counter_ns() - start) / 1e6
            if proc.returncode not in (0, 1):
                raise RuntimeError(f"CLI exited {proc.returncode}")
            report = json.loads((folder / "result.json").read_bytes())
            coverage = report["project"]["engine_coverage"]
            engines = {"dfm": "executed", "ee": "executed", "rp": "executed", "thm": "executed"}
            if project and report["project"]["copper_layers"] > 2:
                engines["rp"] = "skipped"
            if any(coverage.get(k) != status for k, status in engines.items()):
                raise ValueError(f"incomplete engine coverage {coverage}")
            if not all((folder / ("result." + ext)).stat().st_size for ext in ("html", "sarif")):
                raise ValueError("empty report")
            peak = int((folder / "rss").read_text().splitlines()[-1]) / 1024
            samples.append((model["parse_ns"] / 1e6, elapsed, peak))
        samples = samples[1:]  # discard a complete warm-up
        parse, full, rss = zip(*samples)
        measurements = statistics.median(parse), statistics.median(full), max(rss)
        # Real layouts differ in complexity from the exact generated shapes.
        # Enforce end-to-end and RSS limits and report their ingestion times separately.
        start_at = 1 if project else 0
        limits = shape[3 + start_at:]
        return {"shape": actual, "parse_ms": measurements[0], "full_ms": measurements[1], "peak_mib": measurements[2],
                "samples": samples, "limits": limits, "passed": within(measurements[start_at:], limits)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, required=True)
    parser.add_argument("--reader", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--cache", type=Path, help="also gate the pinned small and medium projects")
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    results = {}
    for name, shape in SCALES.items():
        results[name] = measure(args.bin.resolve(), args.reader.resolve(), shape, 5)
        print(name, results[name], flush=True)
    if args.cache:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "corpus"))
        from pins import ensure_cached, load_manifest

        rows = {r["repository"]: r for r in load_manifest()[0]}
        for repo, (scale, footprints, tracks) in REAL.items():
            project = ensure_cached(rows[repo], args.cache, offline=args.offline)
            results[repo] = measure(args.bin.resolve(), args.reader.resolve(), SCALES[scale], 5,
                                    project=project.resolve(), expected=(footprints, tracks))
            print(repo, results[repo], flush=True)
    args.out.write_text(json.dumps({"host": platform.platform(), "scales": results}, indent=2) + "\n")
    return int(not all(r["passed"] for r in results.values()))


if __name__ == "__main__":
    raise SystemExit(main())
