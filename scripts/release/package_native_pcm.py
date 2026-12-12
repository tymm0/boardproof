#!/usr/bin/env python3
"""Package a trusted, freshly built BoardProof editor on its native host."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import stat
import struct
import subprocess
import tempfile
import time
import urllib.request
import zipfile
from functools import cache
from pathlib import Path

import native_notices
import package_binary

ROOT = Path(__file__).resolve().parents[2]
ASSETS = ROOT / "plugins/kicad-native"
# GUI builds use the system graphics stack on Linux. The standalone CLI remains musl.
TARGETS = {
    "x86_64-pc-windows-msvc": ("windows", "x64", 0x8664),
    "aarch64-pc-windows-msvc": ("windows", "arm64", 0xAA64),
    "x86_64-unknown-linux-gnu": ("linux", "x64", 62),
    "aarch64-unknown-linux-gnu": ("linux", "arm64", 183),
    "x86_64-apple-darwin": ("macos", "x64", 0x01000007),
    "aarch64-apple-darwin": ("macos", "arm64", 0x0100000C),
}


def _executable_header(data: bytes) -> tuple[str, int]:
    """Identify a 64-bit executable from its file header, never its filename."""
    if len(data) >= 64:
        if data.startswith(b"MZ"):
            offset = struct.unpack_from("<I", data, 60)[0]
            if (64 <= offset <= len(data) - 26
                    and data[offset:offset + 4] == b"PE\0\0"):
                machine, opt_size, flags, magic = struct.unpack_from("<H14xHHH", data, offset + 4)
                if (flags & 0x2002 == 2 and magic == 0x20B
                        and opt_size >= 112 and offset + 24 + opt_size <= len(data)):
                    return "windows", machine
        elif data.startswith(b"\x7fELF\x02\x01\x01") and data[7] in (0, 3):
            kind, machine = struct.unpack_from("<HH", data, 16)
            # Linux PIE executables have type ET_DYN with a nonzero entry point.
            if kind in (2, 3) and struct.unpack_from("<Q", data, 24)[0]:
                return "linux", machine
        elif data.startswith(b"\xcf\xfa\xed\xfe"):
            cpu, kind = struct.unpack_from("<I4xI", data, 4)
            if kind == 2:  # MH_EXECUTE
                return "macos", cpu
    raise ValueError("Expected a 64-bit PE, ELF or thin Mach-O executable")


def _verify_identity(binary: Path, version: str) -> None:
    # Windows GUI executables do not reliably have stdout. Require both an
    # exact positive match and rejection of a different (valid) version.
    other = "0.0.0" if version != "0.0.0" else "0.0.1"
    for probe, expected in ((version, 0), (other, 2)):
        result = subprocess.run([binary.resolve(strict=True), "--verify-plugin-version", probe],
                                stdin=subprocess.DEVNULL, timeout=15, check=False)
        if result.returncode != expected:
            raise ValueError(f"Expected the BoardProof KiCad editor version {version}")


def manifests(target: str, version: str) -> tuple[dict, dict]:
    version = version.removeprefix("v")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError(f"Invalid KiCad PCM version {version!r}, expected X.Y.Z")
    platform, cpu, _ = TARGETS[target]
    label = {"windows": "Windows", "linux": "Linux", "macos": "macOS"}[platform]
    # PCM filters OS but not CPU. Keep update identities distinct and stable.
    common = {
        "identifier": f"org.boardproof.native-{platform}-{cpu}",
        "name": f"BoardProof Native ({label} {cpu})",
        "description": f"Offline PCB and schematic verification in KiCad for {label} {cpu}.",
    }
    meta = json.loads((ASSETS / "metadata.json").read_bytes())
    if meta.get("license") != "Apache-2.0" or meta.get("type") != "plugin":
        raise ValueError("Expected an Apache-2.0 KiCad plugin")
    meta.update(common)
    meta["versions"] = [{
        "version": version,
        "status": "stable",
        "platforms": [platform],
        "runtime": "ipc",
        "kicad_version": "9.0" if platform == "windows" else "10.0.1",
    }]
    plugin = json.loads((ASSETS / "plugin.json").read_bytes())
    plugin.update(common)
    action, = plugin["actions"]
    if (plugin["runtime"] != {"type": "exec"} or action["entrypoint"] != "boardproof-kicad"
            or action["icons-light"] != ["resources/icon.png"]
            or action["icons-dark"] != ["resources/icon-dark.png"]):
        raise ValueError("Expected the native editor action and bundled toolbar icons")
    if platform == "windows":
        action["entrypoint"] += ".exe"
    return meta, plugin


# Build-time validation only. Pin standalone schemas from the tested editor
# release and reject any changed bytes before parsing or resolving references.
SCHEMAS = {
    "api/schemas/api.v1.schema.json": "baca014f3f344df0744bd18827a886eb2eba2f936412edf6ccc8ca5df7fdbc7e",
    "kicad/pcm/schemas/pcm.v1.schema.json": "ed07f48d3dceb3af723bba347c6b90d3fc74228b3d73bcb8954850c39f8d9015",
    "kicad/pcm/schemas/pcm.v2.schema.json": "693506bc17d3736fc42769f82df9a970e23834db58ac5b506607541b75cc7865",
}


@cache
def _schema(path: str) -> dict:
    url = f"https://raw.githubusercontent.com/KiCad/kicad-source-mirror/10.0.8/{path}"
    for attempt in range(3):
        try:
            with urllib.request.urlopen(url, timeout=15) as response:
                data = response.read(65536)
            break
        except OSError:
            if attempt == 2:
                raise
            time.sleep(2 ** attempt)
    if hashlib.sha256(data).hexdigest() != SCHEMAS[path]:
        raise ValueError(f"Unexpected KiCad schema checksum for {path}")
    return json.loads(data)


def _validate_schemas(meta: dict, plugin: dict) -> None:
    import jsonschema

    for path in SCHEMAS:
        jsonschema.validate(plugin if path.startswith("api/") else meta, _schema(path))


def _manifest_bytes(obj: dict) -> bytes:
    return (json.dumps(obj, indent=2, sort_keys=True) + "\n").encode("utf-8")


def _icon(name: str) -> bytes:
    data = (ASSETS / "resources" / name).read_bytes()
    if not data.startswith(b"\x89PNG\r\n\x1a\n" + struct.pack(">I4sII", 13, b"IHDR", 64, 64)):
        raise ValueError(f"Expected a 64x64 PNG for {name}")
    return data


def package_native_pcm(
    *, target: str, version: str, binary: Path, out_zip: Path, notices: Path | None = None,
    require_official_schemas: bool = False, source_date_epoch: int | None = None,
) -> dict:
    if target not in TARGETS:
        raise ValueError(f"Unsupported native plugin target: {target}")
    if (out_zip.suffix.lower() != ".zip" or out_zip.resolve() == binary.resolve()
            or notices is not None and out_zip.resolve() == notices.resolve()):
        raise ValueError("Expected a separate ZIP output path")
    platform, _, cpu = TARGETS[target]
    payload = binary.read_bytes()
    if _executable_header(payload) != (platform, cpu):
        raise ValueError(f"Executable does not match {target}")
    if platform == "macos":
        # Fail closed even on a host without Apple tools. Never modify signed input.
        package_binary.verify_macos(binary, target)
        if payload != binary.read_bytes():
            raise ValueError("Executable changed during signature verification")

    meta, plugin = manifests(target, version)
    if require_official_schemas:
        _validate_schemas(meta, plugin)
    if notices is None:
        raise ValueError("Native packaging requires third-party notices")
    content = notices.read_bytes()
    expected = native_notices.render(target, native_notices.dependencies(target)).encode("utf-8")
    if content != expected:
        raise ValueError(f"Stale or mismatched third-party notices for {target}")
    version = meta["versions"][0]["version"]
    _verify_identity(binary, version)
    if binary.read_bytes() != payload:
        raise ValueError("Executable changed during identity verification")

    entrypoint = plugin["actions"][0]["entrypoint"]
    executable = "plugins/" + entrypoint
    icon = _icon("icon.png")
    entries = {
        "metadata.json": _manifest_bytes(meta),
        "resources/icon.png": icon,
        "plugins/plugin.json": _manifest_bytes(plugin),
        "plugins/resources/icon.png": icon,
        "plugins/resources/icon-dark.png": _icon("icon-dark.png"),
        "plugins/LICENSE": (ROOT / "LICENSE").read_bytes(),
        "plugins/NOTICE": (ROOT / "NOTICE").read_bytes(),
        "plugins/THIRD-PARTY-NOTICES.txt": content,
        executable: payload,
    }
    timestamp = package_binary._zip_date_time(package_binary.parse_source_date_epoch(source_date_epoch))
    out_zip.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out_zip.parent) as staging:
        archive = Path(staging) / "candidate.zip"
        with zipfile.ZipFile(archive, "w") as zf:
            for name, data in sorted(entries.items()):
                info = zipfile.ZipInfo(name, timestamp)
                info.create_system = 3
                info.external_attr = (stat.S_IFREG | (0o755 if name == executable else 0o644)) << 16
                zf.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
        with zipfile.ZipFile(archive) as zf:
            if (zf.namelist() != sorted(entries)
                    or zf.getinfo(executable).external_attr >> 16 != stat.S_IFREG | 0o755
                    or any(zf.read(name) != data for name, data in entries.items())):
                raise ValueError("Native PCM package failed payload or mode verification")
        archive.replace(out_zip)
    return {
        "target": target,
        "version": version,
        "identifier": meta["identifier"],
        "entrypoint": entrypoint,
        "binary_sha256": hashlib.sha256(payload).hexdigest(),
        "sha256": package_binary.sha256_file(out_zip),
        "size": out_zip.stat().st_size,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=TARGETS, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--binary", type=Path, required=True,
                        help="Trusted local build. The packager runs its version self-check.")
    parser.add_argument("--out-zip", type=Path, required=True)
    parser.add_argument("--notices", type=Path, required=True)
    parser.add_argument("--source-date-epoch", type=int)
    parser.add_argument("--require-official-schemas", action="store_true")
    args = parser.parse_args()
    print(json.dumps(package_native_pcm(**vars(args)), sort_keys=True))


if __name__ == "__main__":
    main()
