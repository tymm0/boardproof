"""Compare KiCad's XML export and BoardProof pin assignments on each supplied project.

Build the independent reader with cargo build -p boardproof-kicad --example netlist.
The default comparison uses the compatibility fixtures. To include all pinned
permissive real-board projects, run python tests/parity/check.py --reader PATH --corpus-cache CACHE.
Pass a matching kicad-cli via --kicad when it is outside PATH.
"""
import argparse
import collections
import json
import os
import io
import urllib.request
import zipfile
import shutil
from pathlib import Path, PurePosixPath
import subprocess
import tempfile
import xml.etree.ElementTree as ET


def signature(nets, exact_names):
    # Multiple pins may share a reference in a flat export. Keep every net
    # membership, including unnamed groups with the same size.
    return collections.Counter(
        (None if not exact_names and name.startswith(("Net-(", "unconnected-(")) else name,
         tuple(sorted(pins))) for name, pins in nets.items()
    )


def compare(project, kicad, reader, out, exact_names=False):
    data = json.loads(subprocess.check_output([reader, project], text=True, encoding="utf-8"))
    actual = collections.defaultdict(set)
    for ref, pins in data["pins"].items():
        for number, names in pins.items():
            for name in names:
                actual[name].add((ref, number))

    # KiCad can write .kicad_prl beside the input. Export a disposable copy,
    # preserving relative paths even for subsheets outside the root directory.
    schematic = project.with_suffix(".kicad_sch").resolve()
    files = {Path(f).resolve() for f in data["sheets"]}
    files.add(schematic)
    pro = schematic.with_suffix(".kicad_pro")
    if pro.is_file():
        files.add(pro)
    base = Path(os.path.commonpath([f.parent for f in files]))
    # Include sibling and nested schematics independently of the reader's
    # reported hierarchy so an omitted sheet can still fail comparison.
    files.update(base.rglob("*.kicad_sch"))
    with tempfile.TemporaryDirectory() as tmp:
        for path in sorted(files):
            dest = Path(tmp) / path.relative_to(base)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, dest)
        subprocess.run([kicad, "sch", "export", "netlist", "--format", "kicadxml",
                        "-o", out, Path(tmp) / schematic.relative_to(base)],
                       check=True, capture_output=True)
    expected = collections.defaultdict(set)
    for net in ET.parse(out).findall(".//nets/net"):
        for node in net.findall("node"):
            expected[net.attrib["name"]].add((node.attrib["ref"], node.attrib["pin"]))
    if not expected:
        raise ValueError(f"{project}: exporter returned no board pins")
    want, got = signature(expected, exact_names), signature(actual, exact_names)
    if want != got:
        for label, diff in [("missing", want - got), ("unexpected", got - want)]:
            for (name, pins), count in list(diff.items())[:5]:
                print(f"  {label} {name}: {len(pins)} pins, {pins[:3]} ({count} groups)")
        print(f"{project}: pin map differs")
        return False
    print(f"{project}: {sum(map(len, expected.values()))} pins match")
    return True


def _fetch(url):
    headers = {"User-Agent": "boardproof-parity-check"}
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(req, timeout=90) as response:
        return response.read()


PERMISSIVE_LICENSES = {
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "CC0-1.0",
    "CERN-OHL-P-2.0",
}


def corpus_projects(cache):
    rows = json.loads(Path(__file__).with_name("corpus.json").read_text(encoding="utf-8"))
    for row in rows:
        lic = row.get("license")
        if lic not in PERMISSIVE_LICENSES:
            raise ValueError(
                f"{row.get('repository')}: license {lic!r} is not in permissive allowlist"
            )
        revision = row["revision"]
        repo = row["repository"]
        folder = cache / repo / revision
        project = folder / row["entry"]
        if not project.is_file():
            with tempfile.TemporaryDirectory(dir=cache) as tmp:
                staging = Path(tmp) / "sources"
                if "files" in row:
                    for rel in row["files"]:
                        dest = staging / rel
                        dest.parent.mkdir(parents=True, exist_ok=True)
                        url = f"https://raw.githubusercontent.com/{repo}/{revision}/{rel}"
                        dest.write_bytes(_fetch(url))
                else:
                    url = f"https://codeload.github.com/{repo}/zip/{revision}"
                    archive = zipfile.ZipFile(io.BytesIO(_fetch(url)))
                    with archive:
                        for member in archive.infolist():
                            rel = PurePosixPath(*PurePosixPath(member.filename).parts[1:])
                            if rel.suffix not in (".kicad_pro", ".kicad_sch"):
                                continue
                            dest = (staging / rel).resolve()
                            if not dest.is_relative_to(staging.resolve()):
                                raise ValueError(f"unsafe archive member in {repo}")
                            dest.parent.mkdir(parents=True, exist_ok=True)
                            dest.write_bytes(archive.read(member))
                folder.parent.mkdir(parents=True, exist_ok=True)
                staging.rename(folder)
        yield project


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("projects", nargs="*", type=Path)
    parser.add_argument("--kicad", default="kicad-cli")
    parser.add_argument("--corpus-cache", type=Path, help="fetch and verify the pinned real-board corpus in this directory")
    parser.add_argument("--exact-names", action="store_true", help="also compare KiCad-generated net names")
    parser.add_argument("--reader", required=True)
    args = parser.parse_args()
    if not args.projects:
        fixtures = Path(__file__).resolve().parents[1] / "fixtures" / "compat"
        args.projects = sorted(fixtures.glob("*/main.kicad_sch"))
    if args.corpus_cache:
        args.corpus_cache.mkdir(parents=True, exist_ok=True)
        args.projects.extend(corpus_projects(args.corpus_cache))
    if not args.projects:
        parser.error("no compatibility schematics found")
    passed = 0
    with tempfile.TemporaryDirectory() as tmp:
        for project in args.projects:
            try:
                passed += compare(project, args.kicad, args.reader, Path(tmp) / "export.xml", args.exact_names)
            except (subprocess.CalledProcessError, ValueError, OSError, ET.ParseError) as exc:
                print(f"{project}: {exc}")
                if isinstance(exc, subprocess.CalledProcessError) and exc.stderr:
                    print(exc.stderr.decode(errors="replace"))
    print(f"{passed}/{len(args.projects)} projects matched")
    return passed != len(args.projects)


if __name__ == "__main__":
    raise SystemExit(main())
