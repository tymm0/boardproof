"""Build once, replay regressions, and require completed libFuzzer iterations."""
import argparse
import concurrent.futures
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
FIXTURES = ROOT.parent / "tests" / "fixtures"
SEEDS = {
    "sexpr": b'(root (label "a\\\"b") (at -0.000001 3.3))',
    "pcb": (FIXTURES / "dfm/jlcpcb_4l/board.kicad_pcb").read_bytes(),
    "schematic": (FIXTURES / "compat/kicad10_multi_unit_generated/main.kicad_sch").read_bytes(),
    "edges": bytes.fromhex("00000000ff000000ff000000ff00ff00ff00ff0000000000"),
    "polygon_padstack": (b'(pad "1" thru_hole circle (at 0 0) (size 1 1) (drill 0.4) '
                         b'(layers "*.Cu" "*.Mask") (padstack (mode custom) '
                         b'(layer "B.Cu" (shape circle) (size 0.7 0.7))))'),
}


def run(target, directory, runs, index):
    corpus = ROOT / "corpus" / target / str(index)
    corpus.mkdir(parents=True, exist_ok=True)
    (corpus / "seed").write_bytes(SEEDS[target])
    artifacts = ROOT / "artifacts" / target / str(index)
    artifacts.mkdir(parents=True, exist_ok=True)
    command = [str(directory / target), "-timeout=10", "-rss_limit_mb=1536", "-max_len=4096",
               f"-seed={42 + index}", "-print_final_stats=1", f"-artifact_prefix={artifacts}/"]
    regressions = sorted((ROOT / "regressions" / target).glob("*"))
    with (artifacts / "run.log").open("wb") as log:
        if index == 0 and regressions:
            subprocess.run([*command, *regressions], stdout=log, stderr=subprocess.STDOUT, check=True)
        proc = subprocess.run([*command, f"-runs={runs}", str(corpus)], stdout=log, stderr=subprocess.STDOUT)
    text = (artifacts / "run.log").read_text(errors="replace")
    stats = re.findall(r"stat::number_of_executed_units:\s*(\d+)", text)
    count = int(stats[-1]) if stats else 0
    passed = proc.returncode == 0 and count >= runs
    print(f"{target}[{index}] {count}/{runs} exit {proc.returncode}", flush=True)
    if not passed:
        print(text[-2500:])
    return {"target": target, "seed": 42 + index, "runs": count, "exit_code": proc.returncode, "passed": passed}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=2_000_000, help="iterations per target")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--target", choices=SEEDS, action="append")
    args = parser.parse_args()
    if args.runs <= 0 or args.jobs <= 0:
        parser.error("runs and jobs must be positive")
    os.chdir(ROOT)
    host = re.search(r"host: (\S+)", subprocess.check_output(["rustc", "-vV"], text=True))[1]
    subprocess.run(["cargo", "fetch", "--locked"], check=True)
    subprocess.run(["cargo", "fuzz", "build", "--sanitizer", "none", "--target-dir", "target"], check=True)
    # Independent seeds prevent a single slow input from monopolizing the run.
    # Keep the total budget exact, including smoke runs.
    work = []
    for target in args.target or SEEDS:
        shards = min(8, max(1, args.runs // 250_000)) if target in ("pcb", "polygon_padstack") else 1
        base, remainder = divmod(args.runs, shards)
        work.extend((target, ROOT / "target" / host / "release", base + (i < remainder), i)
                    for i in range(shards))
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda task: run(*task), work))
    (ROOT / "artifacts/summary.json").write_text(json.dumps(results, indent=2) + "\n")
    return int(any(not r["passed"] for r in results))


if __name__ == "__main__":
    raise SystemExit(main())
