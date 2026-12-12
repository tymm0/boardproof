#!/usr/bin/env python3
"""Deterministically package a compiled BoardProof CLI binary for release.

Packages the compiled (and post-signing, if applicable) executable alongside
Apache-2.0 LICENSE, NOTICE, and README.md into a reproducible `.tar.gz` or
`.zip` archive, enforces the < 12 MiB stripped binary size ceiling, and emits
per-target SHA-256 metadata for `assemble_manifest.py`.
"""

from __future__ import annotations

import argparse
import calendar
import gzip
import hashlib
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
from dataclasses import dataclass
from pathlib import Path

MAX_BINARY_BYTES_DEFAULT = 12 * 1024 * 1024  # 12 MiB
DEFAULT_SOURCE_DATE_EPOCH = 1_700_000_000
TAG_RE = re.compile(r"^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$")


@dataclass(frozen=True)
class ReleaseTarget:
    triple: str
    ext: str
    exe: str

    def archive_name(self, tag: str) -> str:
        return f"boardproof-{tag}-{self.triple}.{self.ext}"


TARGETS: dict[str, ReleaseTarget] = {
    "x86_64-unknown-linux-musl": ReleaseTarget(
        "x86_64-unknown-linux-musl", "tar.gz", "boardproof"
    ),
    "aarch64-unknown-linux-musl": ReleaseTarget(
        "aarch64-unknown-linux-musl", "tar.gz", "boardproof"
    ),
    "x86_64-apple-darwin": ReleaseTarget(
        "x86_64-apple-darwin", "tar.gz", "boardproof"
    ),
    "aarch64-apple-darwin": ReleaseTarget(
        "aarch64-apple-darwin", "tar.gz", "boardproof"
    ),
    "x86_64-pc-windows-msvc": ReleaseTarget(
        "x86_64-pc-windows-msvc", "zip", "boardproof.exe"
    ),
    "aarch64-pc-windows-msvc": ReleaseTarget(
        "aarch64-pc-windows-msvc", "zip", "boardproof.exe"
    ),
}


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parse_source_date_epoch(value: int | None) -> int:
    if value is not None:
        return value
    raw = os.environ.get("SOURCE_DATE_EPOCH", "").strip()
    if raw:
        return int(raw)
    return DEFAULT_SOURCE_DATE_EPOCH


def _zip_date_time(epoch: int) -> tuple[int, int, int, int, int, int]:
    # ZIP timestamps cannot represent dates before 1980-01-01.
    clamped = max(epoch, calendar.timegm((1980, 1, 1, 0, 0, 0, 0, 0, 0)))
    tm = time.gmtime(clamped)
    return (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)


def _create_deterministic_tar_gz(
    archive_path: Path,
    root_dir_name: str,
    entries: list[tuple[str, Path, int]],
    epoch: int,
) -> None:
    archive_path.parent.mkdir(parents=True, exist_ok=True)
    with archive_path.open("wb") as raw_out:
        with gzip.GzipFile(
            filename="",
            mode="wb",
            fileobj=raw_out,
            compresslevel=9,
            mtime=0,
        ) as gz:
            with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as tf:
                root_info = tarfile.TarInfo(name=root_dir_name)
                root_info.type = tarfile.DIRTYPE
                root_info.mode = 0o755
                root_info.uid = 0
                root_info.gid = 0
                root_info.uname = ""
                root_info.gname = ""
                root_info.mtime = epoch
                tf.addfile(root_info)

                for rel_name, src_path, mode in sorted(entries, key=lambda x: x[0]):
                    data = src_path.read_bytes()
                    info = tarfile.TarInfo(name=f"{root_dir_name}/{rel_name}")
                    info.size = len(data)
                    info.mode = mode
                    info.uid = 0
                    info.gid = 0
                    info.uname = ""
                    info.gname = ""
                    info.mtime = epoch
                    tf.addfile(info, io.BytesIO(data))


def _create_deterministic_zip(
    archive_path: Path,
    root_dir_name: str,
    entries: list[tuple[str, Path, int]],
    epoch: int,
) -> None:
    archive_path.parent.mkdir(parents=True, exist_ok=True)
    dt = _zip_date_time(epoch)
    with zipfile.ZipFile(
        archive_path,
        mode="w",
        compression=zipfile.ZIP_DEFLATED,
        compresslevel=9,
    ) as zf:
        for rel_name, src_path, mode in sorted(entries, key=lambda x: x[0]):
            info = zipfile.ZipInfo(filename=f"{root_dir_name}/{rel_name}", date_time=dt)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3  # Unix external_attr encoding
            info.external_attr = (0o100000 | mode) << 16
            zf.writestr(info, src_path.read_bytes())


RELEASE_DOCS = ("LICENSE", "NOTICE", "README.md")


def verified_executable(archive: Path, tag: str, triple: str, pins: dict[str, str]) -> bytes:
    """Independently check the exact archive layout and hash the payload without executing it."""
    target = TARGETS[triple]
    if sha256_file(archive) != pins["sha256"]:
        raise ValueError(f"Archive pin mismatch for {triple}")
    root = f"boardproof-{tag}-{triple}"
    executable = f"{root}/{target.exe}"
    expected = sorted(f"{root}/{name}" for name in (*RELEASE_DOCS, target.exe))
    if target.ext == "zip":
        with zipfile.ZipFile(archive) as zf:
            if sorted(zf.namelist()) != expected or any(
                not stat.S_ISREG(info.external_attr >> 16) for info in zf.infolist()
            ):
                raise ValueError(f"Invalid ZIP members for {triple}")
            payload = zf.read(executable)
    else:
        with tarfile.open(archive, "r:gz") as tf:
            if (sorted(tf.getnames()) != [root, *expected]
                    or not tf.getmember(root).isdir()
                    or not all(tf.getmember(name).isfile() for name in expected)
                    or not tf.getmember(executable).mode & 0o111):
                raise ValueError(f"Invalid tar members for {triple}")
            payload = tf.extractfile(executable).read()
    if not payload or hashlib.sha256(payload).hexdigest() != pins["binary_sha256"]:
        raise ValueError(f"Executable pin mismatch for {triple}")
    return payload


def verify_version(binary: Path, tag: str) -> None:
    output = subprocess.check_output([binary, "--version"], text=True).strip()
    if output.split()[:2] != ["boardproof", tag.removeprefix("v")]:
        raise ValueError(f"Expected boardproof {tag}, got {output!r}")


def verify_macos(binary: Path, triple: str) -> None:
    arch = {"x86_64-apple-darwin": "x86_64", "aarch64-apple-darwin": "arm64"}[triple]
    actual = subprocess.check_output(["lipo", "-archs", binary], text=True).strip()
    if actual != arch:
        raise ValueError(f"Expected {arch}, found {actual} in {binary}")
    subprocess.run(["codesign", "--verify", "--strict", "--verbose=2", binary], check=True)
    details = subprocess.check_output(
        ["codesign", "--display", "--verbose=4", binary], stderr=subprocess.STDOUT, text=True
    )
    if "Signature=adhoc" not in details.splitlines():
        raise ValueError(f"Expected an ad hoc signature on {binary}")


def _sign_macos(binary: Path, triple: str) -> None:
    subprocess.run(
        ["codesign", "--force", "--sign", "-", "--timestamp=none", binary], check=True
    )
    verify_macos(binary, triple)


def package_release_binary(
    *,
    tag: str,
    target_triple: str,
    binary_path: Path,
    repo_root: Path,
    out_dir: Path,
    meta_out: Path | None = None,
    max_binary_bytes: int = MAX_BINARY_BYTES_DEFAULT,
    source_date_epoch: int | None = None,
) -> dict[str, object]:
    if not TAG_RE.fullmatch(tag):
        raise ValueError(f"Invalid release tag: {tag!r} (expected vX.Y.Z)")
    if target_triple not in TARGETS:
        raise ValueError(
            f"Unsupported target triple: {target_triple!r}. "
            f"Expected one of: {', '.join(sorted(TARGETS))}"
        )
    target = TARGETS[target_triple]
    if not binary_path.is_file():
        raise FileNotFoundError(f"Compiled binary not found: {binary_path}")

    epoch = parse_source_date_epoch(source_date_epoch)
    if target.triple.endswith("-apple-darwin"):
        # Never mutate the input or compute pins from pre-signing bytes.
        with tempfile.TemporaryDirectory() as tmp:
            staged = Path(tmp) / target.exe
            shutil.copyfile(binary_path, staged)
            staged.chmod(0o755)
            _sign_macos(staged, target.triple)
            return _package(target, tag, staged, repo_root, out_dir, meta_out, max_binary_bytes, epoch)

    return _package(target, tag, binary_path, repo_root, out_dir, meta_out, max_binary_bytes, epoch)


def _package(
    target: ReleaseTarget, tag: str, binary_path: Path, repo_root: Path,
    out_dir: Path, meta_out: Path | None, max_binary_bytes: int, epoch: int,
) -> dict[str, object]:
    binary_size = binary_path.stat().st_size
    if binary_size == 0:
        raise ValueError(f"Compiled binary is empty: {binary_path}")
    if binary_size >= max_binary_bytes:
        raise ValueError(
            f"Stripped binary {binary_path} is {binary_size:,} bytes, "
            f"exceeding the {max_binary_bytes:,}-byte limit."
        )

    entries: list[tuple[str, Path, int]] = [(target.exe, binary_path, 0o755)]
    for doc_name in RELEASE_DOCS:
        doc_path = repo_root / doc_name
        if not doc_path.is_file():
            raise FileNotFoundError(f"Required release file missing: {doc_path}")
        entries.append((doc_name, doc_path, 0o644))

    archive_name = target.archive_name(tag)
    root_dir_name = f"boardproof-{tag}-{target.triple}"
    archive_path = out_dir / archive_name

    if target.ext == "tar.gz":
        _create_deterministic_tar_gz(archive_path, root_dir_name, entries, epoch)
    elif target.ext == "zip":
        _create_deterministic_zip(archive_path, root_dir_name, entries, epoch)
    else:
        raise ValueError(f"Unsupported archive format: {target.ext}")

    metadata: dict[str, object] = {
        "schema_version": 1,
        "version": tag,
        "target": target.triple,
        "archive": archive_name,
        "archive_sha256": sha256_file(archive_path),
        "archive_size": archive_path.stat().st_size,
        "binary": target.exe,
        "binary_sha256": sha256_file(binary_path),
        "binary_size": binary_size,
        "signature": "adhoc" if target.triple.endswith("-apple-darwin") else "none",
        "source_date_epoch": epoch,
    }

    if meta_out is not None:
        meta_out.parent.mkdir(parents=True, exist_ok=True)
        meta_out.write_text(
            json.dumps(metadata, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )

    return metadata


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Deterministically package a BoardProof CLI release binary."
    )
    parser.add_argument("--tag", required=True, help="Release tag (e.g. v1.0.0)")
    parser.add_argument(
        "--target",
        required=True,
        choices=sorted(TARGETS),
        help="Rust target triple",
    )
    parser.add_argument("--binary", required=True, type=Path, help="Path to compiled binary")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parents[2],
        help="Repository root containing LICENSE, NOTICE, README.md",
    )
    parser.add_argument("--out-dir", required=True, type=Path, help="Output directory for archive")
    parser.add_argument(
        "--meta-out",
        type=Path,
        default=None,
        help="Optional output path for per-target JSON metadata",
    )
    parser.add_argument(
        "--max-binary-bytes",
        type=int,
        default=MAX_BINARY_BYTES_DEFAULT,
        help="Maximum allowed stripped binary size in bytes (default: 12 MiB)",
    )
    parser.add_argument(
        "--source-date-epoch",
        type=int,
        default=None,
        help="Override SOURCE_DATE_EPOCH for reproducible archive timestamps",
    )
    args = parser.parse_args(argv)

    meta = package_release_binary(
        tag=args.tag,
        target_triple=args.target,
        binary_path=args.binary,
        repo_root=args.repo_root,
        out_dir=args.out_dir,
        meta_out=args.meta_out,
        max_binary_bytes=args.max_binary_bytes,
        source_date_epoch=args.source_date_epoch,
    )
    print(
        f"Packaged {meta['archive']} ({meta['archive_size']:,} bytes; "
        f"binary {meta['binary_size']:,} bytes, sha256={meta['archive_sha256']})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
