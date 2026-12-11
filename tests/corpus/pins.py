"""Content-addressed KiCad snapshots. Only benchmark tooling may access the network."""
from __future__ import annotations

import hashlib
import io
import json
import stat
import re
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
import zipfile
from pathlib import Path, PurePosixPath

MANIFEST = Path(__file__).with_name("corpus.toml")
LICENSES = {"MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "CC0-1.0", "CERN-OHL-P-2.0"}
MAX_BYTES = 96 * 1024 * 1024


def validate_path(name):
    parts = name.split("/")
    if any(not part or part.endswith((".", " ")) or re.search(r'[\\:*?"<>|\x00-\x1f]', part)
           or re.fullmatch(r"AUX|CON|NUL|PRN|(?:COM|LPT)[1-9]", part.split(".")[0], re.I)
           for part in parts):
        raise ValueError(f"unsafe project path {name!r}")


REVIEW = MANIFEST.with_name("license-review.json")
PARITY = MANIFEST.parents[1] / "parity" / "corpus.json"


def unique_fields(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate field {key}")
        result[key] = value
    return result


def load_reviews(path=REVIEW):
    data = json.loads(path.read_bytes(), object_pairs_hook=unique_fields)
    if data["schema"] != 1 or not re.fullmatch(r"\d{4}-\d{2}-\d{2}", data["reviewed_on"]):
        raise ValueError("invalid license review schema or date")
    reviews = {}
    seen_repos = set()
    for record in data["projects"]:
        repo = record["repository"]
        files = record["files"]
        if (repo.casefold() in seen_repos or record["hardware_license"] not in LICENSES
                or not record["repository_license"] or record["grant"] not in files
                or (record["repository_license"] != record["hardware_license"]
                    and not record.get("scope", "").strip())):
            raise ValueError(f"invalid or duplicate license review for {repo}")
        seen = set()
        for name, sha in files.items():
            validate_path(name)
            if (not re.fullmatch("[a-f0-9]{64}", sha) or name.casefold() in seen
                    or not re.fullmatch(r"(?:[\w-]+-)?(?:licen[sc]e|notice|readme|sources)"
                                        r"(?:-[\w-]+|\.Apache-2\.0)?(?:\.md|\.txt|\.org)?",
                                        PurePosixPath(name).name, re.I)):
                raise ValueError(f"invalid license evidence for {repo}: {name}")
            seen.add(name.casefold())
        seen_repos.add(repo.casefold())
        reviews[repo] = record
    return reviews


def attach_review(row, reviews):
    repo = row["repository"]
    record = reviews.get(repo)
    if (not record or any(record[k] != row[k] for k in ("revision", "entry", "sha256"))
            or record["hardware_license"] != row["license"]):
        raise ValueError(f"no matching hardware license review for {repo}")
    row["notices"] = record["files"]


def load_parity(rows, path=PARITY):
    """Reuse primary pins and validate any additional KiCad parity projects."""
    primary = {r["repository"]: r for r in rows}
    reviews = load_reviews()
    seen = {r["repository"].casefold() for r in rows if r.get("parity")}
    result = []
    for item in json.loads(path.read_bytes(), object_pairs_hook=unique_fields):
        repo = item["repository"]
        if repo.casefold() in seen:
            raise ValueError(f"duplicate parity project {repo}")
        seen.add(repo.casefold())
        if repo in primary:
            if set(item) != {"repository"}:
                raise ValueError(f"conflicting primary pin for {repo}")
            item = primary[repo]
        else:
            validate_pin(item)
            attach_review(item, reviews)
        result.append(item)
    if len(seen) < 64:
        raise ValueError("need at least 64 distinct real-board parity projects")
    return result


def validate_pin(row):
    repo = row["repository"]
    validate_path(repo)
    validate_path(row["entry"])
    if (not re.fullmatch(r"[\w.-]+/[\w.-]+", repo, re.ASCII)
            or row["license"] not in LICENSES or not row["entry"].endswith(".kicad_pro")
            or not re.fullmatch("[a-f0-9]{40}", row["revision"])
            or not re.fullmatch("[a-f0-9]{64}", row["sha256"])):
        raise ValueError(f"invalid pin for {repo}")


def load_manifest(path=MANIFEST, *, full=True):
    raw = path.read_bytes()
    data = tomllib.loads(raw.decode("utf-8"))
    if data.get("schema") != 1:
        raise ValueError("unsupported corpus schema")
    rows = data["project"]
    repos, digests = set(), set()
    reviews = load_reviews()
    for row in rows:
        repo = row["repository"]
        validate_pin(row)
        attach_review(row, reviews)
        if repo.casefold() in repos or row["sha256"] in digests:
            raise ValueError(f"duplicate pin for {repo}")
        repos.add(repo.casefold())
        digests.add(row["sha256"])
        if (row["version"] not in (8, 9, 10) or row["layers"] not in (2, 4, 6, 8)
                or type(row.get("parity", False)) is not bool):
            raise ValueError(f"invalid project metadata for {repo}")
    if full and (len(rows) < 150 or sum(r.get("parity", False) for r in rows) < 30
                 or {r["version"] for r in rows} != {8, 9, 10}
                 or not {2, 4}.issubset({r["layers"] for r in rows})):
        raise ValueError("need 150 repositories, KiCad 8–10, 2/4 layers and 30 hierarchical parity projects")
    return rows, hashlib.sha256(raw.replace(b"\r\n", b"\n")).hexdigest()


def included(entry, name):
    path = PurePosixPath(name)
    root = PurePosixPath(entry)
    return (path in (root, root.with_suffix(".kicad_pcb"), root.with_suffix(".kicad_dru"))
            or (path.is_relative_to(root.parent) and path.suffix == ".kicad_sch"
                and not path.name.startswith("~") and not any(p.endswith("-backups") for p in path.parts)))


def snapshot_hash(folder, entry, notices=None):
    pending = dict(notices or {})
    project = folder / entry
    for ext in (".kicad_pro", ".kicad_pcb", ".kicad_sch"):
        if not project.with_suffix(ext).is_file():
            raise ValueError(f"missing {entry} input {ext}")
    digest = hashlib.sha256()
    for path in sorted(folder.rglob("*"), key=lambda p: p.as_posix()):
        if path.is_symlink() or not path.resolve().is_relative_to(folder.resolve()):
            raise ValueError("snapshot contains a link or escapes cache")
        if path.is_dir():
            continue
        name = path.relative_to(folder).as_posix()
        if name in pending and path.is_file():
            if hashlib.sha256(path.read_bytes()).hexdigest() != pending.pop(name):
                raise ValueError(f"license evidence digest mismatch: {name}")
            continue
        if not included(entry, name) or not path.is_file():
            raise ValueError(f"unexpected snapshot file {name}")
        digest.update(name.encode("utf-8") + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    if pending:
        raise ValueError(f"missing license evidence: {sorted(pending)}")
    return digest.hexdigest()


def fetch(row):
    url = f"https://codeload.github.com/{row['repository']}/zip/{row['revision']}"
    for attempt in range(3):
        try:
            with urllib.request.urlopen(url, timeout=90) as response:
                data = response.read(MAX_BYTES + 1)
            if len(data) > MAX_BYTES:
                raise ValueError("archive exceeds size limit")
            return data
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            if attempt == 2:
                raise
            time.sleep(2 ** attempt)


def extract(data, row, folder):
    total = 0
    seen = set()
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        if archive.comment != row["revision"].encode("ascii"):
            raise ValueError("archive revision mismatch")
        for member in archive.infolist():
            name = member.filename.partition("/")[2]
            if member.is_dir() or (name not in row["notices"] and not included(row["entry"], name)):
                continue
            validate_path(name)
            if stat.S_ISLNK(member.external_attr >> 16):
                raise ValueError(f"archive contains link: {name}")
            total += member.file_size
            if total > MAX_BYTES or name.casefold() in seen:
                raise ValueError("oversized or ambiguous snapshot")
            seen.add(name.casefold())
            dest = folder / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            with dest.open("xb") as dest_file:
                dest_file.write(archive.read(member))
    # The wafer.space example explicitly grants Apache-2.0 but ships only
    # the tool's MIT text. Supply the full license from our checkout.
    supplement = "LICENSE.Apache-2.0.txt"
    if supplement in row["notices"]:
        license_text = (MANIFEST.parents[2] / "LICENSE").read_text(encoding="utf8")
        with (folder / supplement).open("xb") as dest_file:
            dest_file.write(license_text.encode("utf8"))


def verify(folder, row):
    if not row.get("notices"):
        raise ValueError("missing license review")
    if snapshot_hash(folder, row["entry"], row["notices"]) != row["sha256"]:
        raise ValueError(f"snapshot digest mismatch for {row['repository']}")
    project = folder / row["entry"]
    if row.get("parity") and not re.search(rb"\(sheet\s", project.with_suffix(".kicad_sch").read_bytes()):
        raise ValueError("parity entry has no subsheets")
    return project


def ensure_cached(row, cache, *, offline=False):
    folder = cache / row["repository"] / row["revision"]
    if folder.is_symlink() or not folder.resolve().is_relative_to(cache.resolve()):
        raise ValueError("snapshot escapes cache")
    if folder.exists():
        return verify(folder, row)
    if offline:
        raise FileNotFoundError(f"offline cache miss for {row['repository']}")
    folder.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder.parent) as tmp:
        staging = Path(tmp) / "snapshot"
        staging.mkdir()
        extract(fetch(row), row, staging)
        verify(staging, row)
        staging.rename(folder)
    return folder / row["entry"]
