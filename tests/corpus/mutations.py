"""Paired controls and seeded defects on immutable real-board snapshots."""
from __future__ import annotations

import json
import re
import subprocess
import tempfile
from decimal import Decimal
from pathlib import Path

# Three independent projects and writer generations, one fault per run.
BOARDS = ("klein0r/pcb-knx-busankoppler", "ai03-2725/muon", "klein0r/pcb-cololight-custom")


def variants(text):
    segment = re.search(r"(?ms)^\t\(segment\s.*?^\t\)", text)
    if not segment:
        raise ValueError("missing routed track")
    uid = re.search(r'\(uuid "([^"]+)"', segment[0])[1]
    narrow = re.sub(r"\(width [0-9.]+\)", "(width 0.05)", segment[0], count=1)
    yield "DFM-001", uid, text[:segment.start()] + narrow + text[segment.end():]
    for line in re.finditer(r"(?ms)^\t\(gr_line\s.*?^\t\)", text):
        if '(layer "Edge.Cuts")' in line[0]:
            uid = re.search(r'\(uuid "([^"]+)"', line[0])[1]
            yield "DFM-012", uid, text[:line.start()] + text[line.end():]
            break
    else:
        raise ValueError("missing straight board edge")


# These flat KiCad 10 hosts accept named nets and have rectangular outlines.
HOSTS = ("FForzano/xgsail-e1", "siddhipatel911/memory-game-pcb", "VorosEgyes/ArcDice")
FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"
# Inject only the relevant electrical objects. Keep the host board, components,
# schematic, and routing. Match a new diagnostic at the injected location.
BLOCKS = {
    "DFM-002": ("dfm/dfm002_arc_within_5um_threshold/board", "copper_spacing"),
    "DFM-003": ("dfm/dfm003_round_and_slotted_drills/board", "via"),
    "DFM-004": ("dfm/dfm004_jlcpcb_1oz_pth_0_16mm_fail/board", "pth_pad"),
    "DFM-006": ("dfm/dfm006_rotated_slot_vs_round/board", "hole_spacing"),
    "DFM-007": ("dfm/dfm007_mask_dams/board", "mask_dam"),
    "DFM-008": ("dfm/dfm008_silkscreen/board", "text_height"),
    "DFM-009": ("dfm/dfm009_acute_junctions/near_endpoint", "acute_junction"),
    "DFM-010": ("dfm/dfm010_0402_tombstone/board", "thermal_asymmetry"),
    "DFM-011": ("dfm/dfm011_via_in_pad/board", "via_in_pad"),
    "EE-001": ("ee/ee001_dnp_bypass/main", "missing_decoupling"),
    "EE-002": ("ee/ee002_beyond_search/main", "decoupling_placement"),
    "EE-003": ("ee/ee003_usbc_shared_cc/main", "shared_cc"),
    "EE-004": ("ee/ee004_no_protection/main", "missing_esd_clamp"),
    "EE-005": ("ee/ee005_missing_pullup/main", "missing_pullup"),
    "EE-006": ("ee/ee006_parallel_domain/main", "voltage_domain_mismatch"),
    "EE-007": ("ee/ee007_reverse_diode/main", "missing_flyback_path"),
    "EE-008": ("ee/ee008_missing_load/main", "missing_load_cap"),
    "EE-009": ("ee/ee009_buck_output/main", "missing_output_bypass"),
    "EE-010": ("ee/ee010_floating_reset/main", "floating_input"),
    "EE-011": ("ee/ee011_fixed_margin/main", "low_voltage_margin"),
    "EE-012": ("ee/ee012_drift/main", "pad_net_mismatch"),
    "THM-001": ("thm/thm001_2a_thin_trace/board", "series_established"),
    "THM-002": ("thm/thm002_coincident_pour/bare", "nodal_effective"),
    "THM-003": ("thm/thm003_unknown_curr_split_neck/board", "series_established"),
    "THM-004": ("thm/thm004_single_via_3a/board", "series_established"),
    "RP-001": ("rp/rp001_usb_crosses_bcu_split/split", "trace_cut"),
    "RP-002": ("rp/rp002_long_slot_detour/board", "exact"),
    "RP-003": ("rp/rp004_pair_asymmetry/board", "insufficient_coverage"),
    "RP-004": ("rp/rp004_pair_asymmetry/board", "asymmetric_split"),
}


def findings(binary, pcb, sch=None, engine="dfm"):
    # Write each generated case once, never edit a KiCad file or the cache.
    with tempfile.TemporaryDirectory() as tmp:
        for suffix, source in (("pcb", pcb), ("sch", sch)):
            if source:
                with (Path(tmp) / f"main.kicad_{suffix}").open("x", encoding="utf8", newline="\n") as f:
                    f.write(source)
        proc = subprocess.run([str(binary.resolve()), "check", "main.kicad_pcb", "--format", "json",
                               "--engines", engine, "--fab", "jlcpcb", "--as-of", "2026-12-01"],
                              cwd=tmp, capture_output=True, timeout=30)
        if proc.returncode not in (0, 1):
            raise RuntimeError(proc.stderr.decode(errors="replace"))
        return json.loads(proc.stdout)["diagnostics"]


def append_objects(host, objects):
    if not host.rstrip().endswith(")") or not objects.strip():
        raise ValueError("invalid injection")
    return host.rstrip()[:-1] + "\n" + objects + "\n)\n"


def rename_refs(text, index):
    # Preserve the component prefix used for role inference.
    return re.sub(r'(\((?:property "Reference"|reference) ")([A-Z]+)(\d+)"',
                  rf'\g<1>\g<2>90{index}\g<3>"', text)


def inject(pcb, sch, block, index):
    template = FIXTURES / block
    board = template.with_suffix(".kicad_pcb")
    sheet = template.with_suffix(".kicad_sch")
    if board.exists():
        # The authored fixtures have one header, then two-space-indented
        # top-level objects. Never splice another board header or outline.
        text = rename_refs(board.read_text(encoding="utf8"), index).rstrip()[:-1]
        # Supply an explicit load for the neckdown and widen the reference
        # slot enough to breach the default coverage threshold.
        if block.startswith("thm/thm003"):
            text = text.replace("MOTORBUS", "MOTORBUS_3A")
        if block.startswith("rp/rp004"):
            text = text.replace("(xy 14 ", "(xy 11 ").replace("(xy 16 ", "(xy 19 ")
        objects = [s for s in re.split(r"(?m)(?=^  \()", text)
                   if re.match(r"  \((footprint|via|segment|arc|zone|gr_text|gr_line)\s", s)]
        pcb = append_objects(pcb, "".join(objects))
    boundary = len(sch.splitlines())
    if sheet.exists():
        text = rename_refs(sheet.read_text(encoding="utf8"), index)
        lib, tail = text.split("  (lib_symbols\n", 1)[1].split("\n  )\n", 1)
        root = re.search(r'\(uuid "([^"]+)"\)', sch)[1]
        objects = tail.split("  (sheet_instances", 1)[0].replace("9e65958f-aa6e-524c-8a89-4f726b587a68", root)
        sch = append_objects(sch.replace("(lib_symbols\n", "(lib_symbols\n" + lib + "\n", 1), objects)
        boundary += len(lib.splitlines())
    return pcb, sch, boundary


def host_cases(repo, binary, pcb, sch):
    index = HOSTS.index(repo)
    edge = next(x[0] for x in re.finditer(r"(?ms)^\t\(gr_rect\s.*?^\t\)", pcb) if '"Edge.Cuts"' in x[0])
    x, y = map(Decimal, re.search(r"\(start ([\d.]+) ([\d.]+)\)", edge).groups())
    track = (f'(segment (start {x+5} {y+Decimal("0.15")}) (end {x+10} {y+Decimal("0.15")}) '
             '(width 0.2) (layer "F.Cu") (net "BP_EDGE"))')
    # Reserve board area around the origin for the fault blocks. Keep the
    # original edge for the board-edge case and use the same outline in
    # each control and its corresponding mutation.
    extension = re.sub(r"\(start [\d.]+ [\d.]+\)", "(start -10 -10)", edge, count=1)
    extended = pcb.replace(edge, extension, 1)
    if extended == pcb:
        raise ValueError("missing host edge")
    cases = {**BLOCKS, "DFM-005": ("edge", "board_edge_clearance")}
    baselines = {}
    for rule, (block, subtype) in cases.items():
        engine = rule.split("-")[0].lower()
        host = pcb if block == "edge" else extended
        key = engine, block == "edge"
        if key not in baselines:
            baselines[key] = {d["fingerprint"] for d in findings(binary, host, sch, engine)}
        if block == "edge":
            board, sheet, sch_boundary = append_objects(pcb, track), sch, len(sch.splitlines())
        else:
            board, sheet, sch_boundary = inject(host, sch, block, index)
        hits = []
        for d in findings(binary, board, sheet, engine):
            if d["rule_id"] != rule or d["subtype"] != subtype or d["fingerprint"] in baselines[key]:
                continue
            location = d["location"]
            if location["file"].endswith(".kicad_sch"):
                # Inserting library symbols also shifts pre-existing line numbers.
                boundary = sch_boundary
            else:
                boundary = len(host.splitlines())
            if location["line"] and location["line"] > boundary:
                hits.append(d["fingerprint"])
        yield {"repository": repo, "rule": rule, "feature": block, "subtype": subtype,
               "kind": "seeded_real_board", "detected": bool(hits), "hits": hits}


def run_seeds(binary, rows, cache):
    evidence = []
    for row in rows:
        repo = row["repository"]
        if repo not in BOARDS + HOSTS:
            continue
        pcb = (cache / repo / row["revision"] / row["entry"]).with_suffix(".kicad_pcb")
        original = pcb.read_text(encoding="utf8")
        if repo in HOSTS:
            sch = pcb.with_suffix(".kicad_sch").read_text(encoding="utf8")
            evidence.extend(host_cases(repo, binary, original, sch))
            continue
        clean = findings(binary, original)
        for rule, uid, source in variants(original):
            def matches(d):
                if d["rule_id"] != rule:
                    return False
                if rule == "DFM-001":
                    return uid in d["kicad_uuids"] and d["subtype"] == "trace_width"
                return d["subtype"] == "open_outline"

            if source == original or any(matches(d) for d in clean):
                raise ValueError(f"invalid baseline for {repo} {rule}")
            hits = [d["fingerprint"] for d in findings(binary, source) if matches(d)]
            evidence.append({"repository": repo, "rule": rule, "feature": uid,
                             "kind": "seeded_real_board", "detected": bool(hits), "hits": hits})
    if len(evidence) != len(BOARDS) * 2 + len(HOSTS) * (len(BLOCKS) + 1):
        raise ValueError("seeded benchmark incomplete")
    return evidence
