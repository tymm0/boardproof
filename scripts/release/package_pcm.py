#!/usr/bin/env python3
"""Package and validate the official KiCad PCM `.zip` for `org.boardproof.kicad-ipc`.

Builds an ISO 21320-1 compliant, bit-for-bit reproducible KiCad Plugin and
Content Manager (PCM) archive following the KiCad 9/10 IPC plugin layout:

    org.boardproof.kicad-ipc-<version>.zip
    ├── metadata.json                (root PCM package manifest)
    ├── resources/
    │   └── icon.png                 (64x64 PCM store icon)
    └── plugins/
        ├── plugin.json              (KiCad IPC API v1 manifest)
        ├── requirements.txt         (pinned kicad-python and certifi dependencies)
        ├── release_manifest.json    (pinned CLI binary SHA-256 hashes)
        ├── LICENSE                  (Apache-2.0)
        ├── NOTICE
        ├── resources/
        │   ├── icon.png             (64x64 light toolbar icon)
        │   └── icon-dark.png        (64x64 dark toolbar icon)
        └── boardproof_kicad/
            └── *.py

Also validates Apache-2.0 compliance, zero forbidden public-hygiene tokens,
PNG icon dimensions, and official KiCad `api.v1`/`pcm.v1`/`pcm.v2` JSON schemas
(when `kipy` + `jsonschema` are installed, or strictly with
`--require-official-schemas`), and optionally emits a ready-to-submit
`pcm-submission-metadata.json` for KiCad's official PCM repository Merge Request.
"""

from __future__ import annotations

import argparse
import calendar
import copy
import hashlib
import json
import os
import re
import struct
import sys
import time
import zipfile
from pathlib import Path
from typing import Any

DEFAULT_SOURCE_DATE_EPOCH = 1_700_000_000
SEMVER_RE = re.compile(r"^\d{1,4}\.\d{1,4}\.\d{1,6}$")

FORBIDDEN_TOKENS = (
    "CONCEPT.md",
    "AGENTS.md",
    "docs/spec/",
    "PAID_FEATURES",
    "Commercial Edition",
    "Pro Edition",
    "Enterprise Edition",
    "license key",
    "buy a license",
    "upgrade to pro",
)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _zip_date_time(epoch: int) -> tuple[int, int, int, int, int, int]:
    clamped = max(epoch, calendar.timegm((1980, 1, 1, 0, 0, 0, 0, 0, 0)))
    tm = time.gmtime(clamped)
    return (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)


def _read_png_dimensions(raw: bytes, label: str) -> tuple[int, int]:
    if raw[:8] != b"\x89PNG\r\n\x1a\n" or raw[12:16] != b"IHDR":
        raise ValueError(f"{label} is not a valid PNG file")
    width, height = struct.unpack(">II", raw[16:24])
    return width, height


def _normalize_version(raw: str) -> str:
    cleaned = raw.strip().lstrip("v")
    if not SEMVER_RE.fullmatch(cleaned):
        raise ValueError(
            f"Invalid PCM version {raw!r} (KiCad PCM requires numeric X.Y.Z without pre-release suffix)"
        )
    return cleaned


def _prepare_archive_metadata(base_meta: dict[str, Any], version: str) -> dict[str, Any]:
    meta = copy.deepcopy(base_meta)
    versions = meta.get("versions")
    if not isinstance(versions, list) or not versions:
        raise ValueError("metadata.json must contain a non-empty versions array")
    first = copy.deepcopy(versions[0])
    first["version"] = version
    for download_key in ("download_sha256", "download_size", "download_url", "install_size"):
        first.pop(download_key, None)
    meta["versions"] = [first]
    return meta


def package_pcm_zip(
    *,
    repo_root: Path,
    version: str,
    out_zip: Path,
    release_manifest_path: Path | None = None,
    submission_metadata_out: Path | None = None,
    download_url: str | None = None,
    source_date_epoch: int | None = None,
) -> dict[str, Any]:
    norm_version = _normalize_version(version)
    plugin_dir = repo_root / "plugins" / "kicad-ipc"

    base_meta = json.loads((plugin_dir / "metadata.json").read_text(encoding="utf-8"))
    archive_meta = _prepare_archive_metadata(base_meta, norm_version)
    archive_meta_bytes = (json.dumps(archive_meta, indent=2) + "\n").encode("utf-8")

    manifest_src = release_manifest_path or (plugin_dir / "release_manifest.json")
    if not manifest_src.is_file():
        raise FileNotFoundError(f"Release manifest not found: {manifest_src}")

    manifest_bytes = manifest_src.read_bytes()
    if release_manifest_path is not None:
        manifest = json.loads(manifest_bytes)
        stable_tag = f"v{norm_version}"
        if (manifest.get("aliases", {}).get("v1") != stable_tag
                or not manifest.get("releases", {}).get(stable_tag)):
            raise ValueError("PCM requires a matching stable CLI release with a v1 download pin")

    entries: list[tuple[str, bytes, int]] = [
        ("metadata.json", archive_meta_bytes, 0o644),
        ("resources/icon.png", (plugin_dir / "resources" / "icon.png").read_bytes(), 0o644),
        ("plugins/plugin.json", (plugin_dir / "plugin.json").read_bytes(), 0o644),
        ("plugins/requirements.txt", (plugin_dir / "requirements.txt").read_bytes(), 0o644),
        ("plugins/release_manifest.json", manifest_bytes, 0o644),
        ("plugins/LICENSE", (repo_root / "LICENSE").read_bytes(), 0o644),
        ("plugins/NOTICE", (repo_root / "NOTICE").read_bytes(), 0o644),
        ("plugins/resources/icon.png", (plugin_dir / "resources" / "icon.png").read_bytes(), 0o644),
        (
            "plugins/resources/icon-dark.png",
            (plugin_dir / "resources" / "icon-dark.png").read_bytes(),
            0o644,
        ),
    ]

    pkg_src = plugin_dir / "boardproof_kicad"
    py_files = sorted(
        p for p in pkg_src.rglob("*.py") if "__pycache__" not in p.parts
    )
    if not py_files:
        raise FileNotFoundError(f"No Python modules found under {pkg_src}")
    for py_file in py_files:
        rel = py_file.relative_to(plugin_dir).as_posix()
        entries.append((f"plugins/{rel}", py_file.read_bytes(), 0o644))

    epoch = (
        source_date_epoch
        if source_date_epoch is not None
        else int(os.environ.get("SOURCE_DATE_EPOCH", str(DEFAULT_SOURCE_DATE_EPOCH)))
    )
    dt = _zip_date_time(epoch)

    out_zip.parent.mkdir(parents=True, exist_ok=True)
    install_size = 0
    with zipfile.ZipFile(
        out_zip,
        mode="w",
        compression=zipfile.ZIP_DEFLATED,
        compresslevel=9,
    ) as zf:
        for arcname, payload, mode in sorted(entries, key=lambda item: item[0]):
            info = zipfile.ZipInfo(filename=arcname, date_time=dt)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = (0o100000 | mode) << 16
            zf.writestr(info, payload)
            install_size += len(payload)

    download_sha256 = sha256_file(out_zip)
    download_size = out_zip.stat().st_size

    resolved_url = download_url or (
        f"https://github.com/tymm0/boardproof/releases/download/v{norm_version}/{out_zip.name}"
    )
    submission_meta = copy.deepcopy(archive_meta)
    submission_meta["versions"][0]["download_sha256"] = download_sha256
    submission_meta["versions"][0]["download_size"] = download_size
    submission_meta["versions"][0]["download_url"] = resolved_url
    submission_meta["versions"][0]["install_size"] = install_size

    if submission_metadata_out is not None:
        submission_metadata_out.parent.mkdir(parents=True, exist_ok=True)
        submission_metadata_out.write_text(
            json.dumps(submission_meta, indent=2) + "\n",
            encoding="utf-8",
            newline="\n",
        )

    return {
        "zip_path": str(out_zip),
        "version": norm_version,
        "download_sha256": download_sha256,
        "download_size": download_size,
        "install_size": install_size,
        "download_url": resolved_url,
        "submission_metadata": submission_meta,
    }


def validate_pcm_zip(
    zip_path: Path,
    *,
    require_official_schemas: bool = False,
    submission_metadata_path: Path | None = None,
) -> dict[str, Any]:
    """Validate structure, icons, Apache-2.0 hygiene, and official KiCad JSON schemas."""
    if not zip_path.is_file():
        raise FileNotFoundError(f"PCM archive not found: {zip_path}")

    with zipfile.ZipFile(zip_path, "r") as zf:
        names = set(zf.namelist())
        if len(names) != len(zf.infolist()):
            raise ValueError("Duplicate PCM archive entries")
        for name in names:
            if name.startswith("/") or ".." in Path(name).parts:
                raise ValueError(f"Unsafe archive entry path: {name!r}")
            if "__pycache__" in name or name.endswith(".pyc") or "/tests/" in name:
                raise ValueError(f"Unexpected development artifact inside PCM zip: {name!r}")

        required = {
            "metadata.json",
            "resources/icon.png",
            "plugins/plugin.json",
            "plugins/requirements.txt",
            "plugins/release_manifest.json",
            "plugins/LICENSE",
            "plugins/NOTICE",
            "plugins/boardproof_kicad/main.py",
        }
        missing = sorted(required - names)
        if missing:
            raise ValueError(f"PCM zip missing required entries: {', '.join(missing)}")

        meta = json.loads(zf.read("metadata.json").decode("utf-8"))
        plugin = json.loads(zf.read("plugins/plugin.json").decode("utf-8"))
        license_text = zf.read("plugins/LICENSE").decode("utf-8")

        if meta.get("identifier") != "org.boardproof.kicad-ipc":
            raise ValueError(f"Unexpected PCM identifier: {meta.get('identifier')!r}")
        if meta.get("license") != "Apache-2.0":
            raise ValueError(f"PCM metadata license must be Apache-2.0, got {meta.get('license')!r}")
        if "Apache License" not in license_text or "Version 2.0" not in license_text:
            raise ValueError("plugins/LICENSE does not contain Apache License Version 2.0")

        versions = meta.get("versions") or []
        if not versions or versions[0].get("runtime") != "ipc":
            raise ValueError("metadata.json versions[0] must specify runtime='ipc'")

        if plugin.get("identifier") != meta["identifier"]:
            raise ValueError("plugin.json identifier must match metadata.json identifier")
        if plugin.get("runtime", {}).get("type") != "python":
            raise ValueError("plugin.json runtime.type must be 'python'")

        for action in plugin.get("actions") or []:
            entry = f"plugins/{action['entrypoint']}"
            if entry not in names:
                raise ValueError(f"Action entrypoint missing from PCM zip: {entry}")
            for icon_key in ("icons-light", "icons-dark"):
                for rel_icon in action.get(icon_key) or []:
                    icon_entry = f"plugins/{rel_icon}"
                    if icon_entry not in names:
                        raise ValueError(f"Action icon missing from PCM zip: {icon_entry}")
                    w, h = _read_png_dimensions(zf.read(icon_entry), icon_entry)
                    if w != 64 or h != 64:
                        raise ValueError(f"Expected 64x64 PNG for {icon_entry}, got {w}x{h}")

        store_w, store_h = _read_png_dimensions(zf.read("resources/icon.png"), "resources/icon.png")
        if store_w != 64 or store_h != 64:
            raise ValueError(f"Expected 64x64 PCM store icon, got {store_w}x{store_h}")

        # Public hygiene and zero-commercial/nag-banner check across all text payloads.
        for name in sorted(names):
            if name.endswith(".png"):
                continue
            text = zf.read(name).decode("utf-8", errors="ignore")
            lowered = text.lower()
            for token in FORBIDDEN_TOKENS:
                if token.lower() in lowered:
                    raise ValueError(f"Forbidden token {token!r} found inside PCM entry {name!r}")

        # Bind the external catalog entry to this exact package even without jsonschema.
        sub_meta = None
        if submission_metadata_path is not None:
            sub_meta = json.loads(submission_metadata_path.read_text(encoding="utf-8"))
            manifest = json.loads(zf.read("plugins/release_manifest.json"))
            repo = manifest.get("default_repository", "tymm0/boardproof")
            version = _normalize_version(versions[0]["version"])
            filename = f"{meta['identifier']}-{version}.zip"
            if zip_path.name != filename:
                raise ValueError(f"Expected PCM archive named {filename}")
            expected = copy.deepcopy(meta)
            expected["versions"][0].update(
                download_sha256=sha256_file(zip_path),
                download_size=zip_path.stat().st_size,
                install_size=sum(info.file_size for info in zf.infolist()),
                download_url=f"https://github.com/{repo}/releases/download/v{version}/{filename}",
            )
            if sub_meta != expected:
                raise ValueError("PCM submission metadata does not match the packaged release")

    official_schemas_checked: list[str] = []
    try:
        import jsonschema  # type: ignore
        import kipy  # type: ignore

        schema_dir = Path(kipy.__file__).parent / "packaging" / "schemas"
        checks = [
            ("api.v1", plugin),
            ("pcm.v1", meta),
            ("pcm.v2", meta),
        ]
        if sub_meta is not None:
            checks.extend([("pcm.v1", sub_meta), ("pcm.v2", sub_meta)])
        for schema_name, instance in checks:
            schema = json.loads(
                (schema_dir / f"{schema_name}.schema.json").read_text(encoding="utf-8")
            )
            jsonschema.validate(instance=instance, schema=schema)
            if schema_name not in official_schemas_checked:
                official_schemas_checked.append(schema_name)
    except ModuleNotFoundError as exc:
        if require_official_schemas:
            raise RuntimeError(
                "Official KiCad schema validation requested (--require-official-schemas), "
                f"but dependency is not installed: {exc}"
            ) from exc

    return {
        "valid": True,
        "entry_count": len(names),
        "official_schemas_checked": official_schemas_checked,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Package and validate the official KiCad PCM archive for BoardProof."
    )
    parser.add_argument("--version", required=True, help="Numeric PCM version (e.g. 1.0.0)")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parents[2],
    )
    parser.add_argument("--out-zip", required=True, type=Path)
    parser.add_argument(
        "--release-manifest",
        type=Path,
        default=None,
        help="Optional release manifest JSON to embed into plugins/release_manifest.json",
    )
    parser.add_argument(
        "--submission-metadata-out",
        type=Path,
        default=None,
        help="Optional output path for KiCad PCM repository submission metadata.json",
    )
    parser.add_argument("--download-url", default=None)
    parser.add_argument("--source-date-epoch", type=int, default=None)
    parser.add_argument(
        "--validate",
        action="store_true",
        help="Validate the generated PCM zip archive after packaging",
    )
    parser.add_argument(
        "--require-official-schemas",
        action="store_true",
        help="Fail if kipy/jsonschema official KiCad schemas are unavailable during validation",
    )
    args = parser.parse_args(argv)

    result = package_pcm_zip(
        repo_root=args.repo_root,
        version=args.version,
        out_zip=args.out_zip,
        release_manifest_path=args.release_manifest,
        submission_metadata_out=args.submission_metadata_out,
        download_url=args.download_url,
        source_date_epoch=args.source_date_epoch,
    )
    print(
        f"Built PCM archive {args.out_zip} "
        f"(download_size={result['download_size']:,}, "
        f"install_size={result['install_size']:,}, "
        f"sha256={result['download_sha256']})"
    )

    if args.validate or args.require_official_schemas:
        val = validate_pcm_zip(
            args.out_zip,
            require_official_schemas=args.require_official_schemas,
            submission_metadata_path=args.submission_metadata_out,
        )
        schemas = ", ".join(val["official_schemas_checked"]) or "structural-only"
        print(f"Validated PCM archive ({val['entry_count']} entries; schemas: {schemas})")

    return 0


if __name__ == "__main__":
    sys.exit(main())
