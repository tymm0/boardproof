#!/usr/bin/env python3
"""Assemble SHA256SUMS.txt, release manifest JSON, and sync consumer pins.

Consumes the 6 per-target metadata JSON files produced by `package_binary.py`
(always after code signing and notarization) to generate:
  - `SHA256SUMS.txt` (standard two-space sha256sum format, sorted by filename)
  - `boardproof-<tag>-manifest.json` (pinned archive + executable SHA-256 digests)

Also provides `sync` to deterministically update `action/release-manifest.json`
and `plugins/kicad-ipc/release_manifest.json` from a published release manifest.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path
from typing import Any

HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
STABLE_TAG_RE = re.compile(r"^v([0-9]+)\.[0-9]+\.[0-9]+$")
ANY_TAG_RE = re.compile(r"^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$")

CANONICAL_TARGETS: tuple[str, ...] = (
    "aarch64-apple-darwin",
    "aarch64-pc-windows-msvc",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-musl",
)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _validate_digest(value: Any, label: str) -> str:
    if not isinstance(value, str) or not HEX64_RE.fullmatch(value.lower()):
        raise ValueError(f"Invalid SHA-256 digest for {label}: {value!r}")
    return value.lower()


def build_release_artifacts(
    *,
    tag: str,
    meta_files: list[Path],
    extra_checksum_files: list[Path] | None = None,
    repository: str = "tymm0/boardproof",
    require_signing: bool = False,
    sums_out: Path | None = None,
    manifest_out: Path | None = None,
) -> tuple[str, dict[str, Any]]:
    if not ANY_TAG_RE.fullmatch(tag):
        raise ValueError(f"Invalid release tag: {tag!r}")

    targets_found: dict[str, dict[str, str]] = {}
    checksums: dict[str, str] = {}

    for meta_path in meta_files:
        data = json.loads(meta_path.read_text(encoding="utf-8"))
        meta_tag = data.get("version")
        if meta_tag != tag:
            raise ValueError(
                f"Metadata {meta_path} version {meta_tag!r} does not match expected tag {tag!r}"
            )
        triple = data.get("target")
        if triple not in CANONICAL_TARGETS:
            raise ValueError(f"Unknown target triple in {meta_path}: {triple!r}")
        if triple in targets_found:
            raise ValueError(f"Duplicate target metadata for {triple!r}")

        if require_signing:
            if triple.endswith(("apple-darwin", "windows-msvc")) and data.get("signed") is not True:
                raise ValueError(f"Missing signature for {triple}")
            if triple.endswith("apple-darwin") and data.get("notarized") is not True:
                raise ValueError(f"Missing notarization for {triple}")

        archive_name = str(data.get("archive") or "").strip()
        if not archive_name or "/" in archive_name or "\\" in archive_name:
            raise ValueError(f"Invalid archive filename in {meta_path}: {archive_name!r}")

        archive_sha = _validate_digest(data.get("archive_sha256"), f"{triple} archive")
        binary_sha = _validate_digest(data.get("binary_sha256"), f"{triple} binary")

        targets_found[triple] = {
            "sha256": archive_sha,
            "binary_sha256": binary_sha,
        }
        checksums[archive_name] = archive_sha

    missing = [t for t in CANONICAL_TARGETS if t not in targets_found]
    if missing:
        raise ValueError(f"Missing target metadata for: {', '.join(missing)}")

    for extra_path in extra_checksum_files or []:
        if not extra_path.is_file():
            raise FileNotFoundError(f"Extra checksum file not found: {extra_path}")
        if extra_path.name in checksums:
            raise ValueError(f"Duplicate filename in SHA256SUMS.txt: {extra_path.name}")
        checksums[extra_path.name] = sha256_file(extra_path)

    sums_lines = [f"{checksums[name]}  {name}" for name in sorted(checksums)]
    sums_text = "\n".join(sums_lines) + "\n"

    aliases: dict[str, str] = {}
    stable_match = STABLE_TAG_RE.fullmatch(tag)
    if stable_match:
        aliases[f"v{stable_match.group(1)}"] = tag

    manifest: dict[str, Any] = {
        "schema_version": 1,
        "default_repository": repository,
        "aliases": aliases,
        "releases": {
            tag: {triple: targets_found[triple] for triple in sorted(CANONICAL_TARGETS)}
        },
    }

    if sums_out is not None:
        sums_out.parent.mkdir(parents=True, exist_ok=True)
        sums_out.write_text(sums_text, encoding="utf-8", newline="\n")

    if manifest_out is not None:
        manifest_out.parent.mkdir(parents=True, exist_ok=True)
        manifest_out.write_text(
            json.dumps(manifest, indent=2) + "\n",
            encoding="utf-8",
            newline="\n",
        )

    return sums_text, manifest


def sync_consumer_manifest(source_manifest_path: Path, target_manifest_path: Path) -> dict[str, Any]:
    """Merge a validated release manifest into an Action or KiCad IPC plugin manifest."""
    source = json.loads(source_manifest_path.read_text(encoding="utf-8"))
    if source.get("schema_version") != 1:
        raise ValueError(f"Unsupported source manifest schema_version: {source.get('schema_version')!r}")

    releases = source.get("releases")
    if not isinstance(releases, dict) or not releases:
        raise ValueError("Source manifest contains no releases")

    for tag, targets in releases.items():
        if not ANY_TAG_RE.fullmatch(tag):
            raise ValueError(f"Invalid tag in source manifest: {tag!r}")
        if not isinstance(targets, dict):
            raise ValueError(f"Invalid target map for {tag}")
        for triple in CANONICAL_TARGETS:
            entry = targets.get(triple)
            if not isinstance(entry, dict):
                raise ValueError(f"Source manifest missing target {triple} for {tag}")
            _validate_digest(entry.get("sha256"), f"{tag}/{triple} sha256")
            _validate_digest(entry.get("binary_sha256"), f"{tag}/{triple} binary_sha256")

    if target_manifest_path.is_file():
        existing = json.loads(target_manifest_path.read_text(encoding="utf-8"))
    else:
        existing = {
            "schema_version": 1,
            "default_repository": source.get("default_repository", "tymm0/boardproof"),
            "aliases": {},
            "releases": {},
        }

    merged_aliases = dict(existing.get("aliases") or {})
    merged_aliases.update(source.get("aliases") or {})

    merged_releases = dict(existing.get("releases") or {})
    for tag, targets in releases.items():
        merged_releases[tag] = {
            triple: {
                "sha256": targets[triple]["sha256"].lower(),
                "binary_sha256": targets[triple]["binary_sha256"].lower(),
            }
            for triple in sorted(CANONICAL_TARGETS)
        }

    merged = {
        "schema_version": 1,
        "default_repository": source.get(
            "default_repository", existing.get("default_repository", "tymm0/boardproof")
        ),
        "aliases": dict(sorted(merged_aliases.items())),
        "releases": dict(sorted(merged_releases.items())),
    }

    target_manifest_path.parent.mkdir(parents=True, exist_ok=True)
    target_manifest_path.write_text(
        json.dumps(merged, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    return merged


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Build SHA256SUMS.txt / release manifest and sync Action/PCM pins."
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_build = sub.add_parser("build", help="Assemble SHA256SUMS.txt and release manifest JSON")
    p_build.add_argument("--tag", required=True, help="Release tag (e.g. v1.0.0)")
    p_build.add_argument(
        "--meta",
        nargs="+",
        required=True,
        type=Path,
        help="Per-target metadata JSON files from package_binary.py",
    )
    p_build.add_argument(
        "--extra-checksum-file",
        action="append",
        default=[],
        type=Path,
        help="Additional release files (e.g. KiCad PCM .zip) to include in SHA256SUMS.txt",
    )
    p_build.add_argument("--require-signing", action="store_true")
    p_build.add_argument("--repository", default="tymm0/boardproof")
    p_build.add_argument("--sums-out", required=True, type=Path)
    p_build.add_argument("--manifest-out", required=True, type=Path)

    p_sync = sub.add_parser(
        "sync",
        help="Merge a release manifest into action/release-manifest.json and plugins/kicad-ipc/release_manifest.json",
    )
    p_sync.add_argument("--from-manifest", required=True, type=Path)
    p_sync.add_argument(
        "--target",
        action="append",
        type=Path,
        default=[],
        help="Consumer manifest path(s) to update (defaults to Action and KiCad IPC plugin manifests)",
    )

    args = parser.parse_args(argv)
    if args.cmd == "build":
        sums_text, manifest = build_release_artifacts(
            tag=args.tag,
            meta_files=args.meta,
            extra_checksum_files=args.extra_checksum_file,
            repository=args.repository,
            require_signing=args.require_signing,
            sums_out=args.sums_out,
            manifest_out=args.manifest_out,
        )
        line_count = len([ln for ln in sums_text.splitlines() if ln.strip()])
        print(
            f"Wrote {args.sums_out} ({line_count} checksums) and {args.manifest_out} "
            f"({len(manifest['releases'][args.tag])} targets)"
        )
        return 0

    if args.cmd == "sync":
        repo_root = Path(__file__).resolve().parents[2]
        targets = args.target or [
            repo_root / "action" / "release-manifest.json",
            repo_root / "plugins" / "kicad-ipc" / "release_manifest.json",
        ]
        for target_path in targets:
            sync_consumer_manifest(args.from_manifest, target_path)
            print(f"Synced release pins into {target_path}")
        return 0

    return 2


if __name__ == "__main__":
    sys.exit(main())
