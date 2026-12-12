#!/usr/bin/env python3
"""Assemble third-party notices from the target's locked native dependency graph."""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]

# Reviewed declarations in the six target graphs. A new license needs review
# even when Cargo can fetch and compile the corresponding package.
REVIEWED = {
    "Apache-2.0", "MIT", "Unicode-3.0", "Zlib", "ISC", "BSL-1.0",
    "MIT OR Apache-2.0", "Apache-2.0 OR MIT", "MIT/Apache-2.0", "MIT / Apache-2.0",
    "Unlicense OR MIT", "Unlicense/MIT", "0BSD OR MIT OR Apache-2.0",
    "Zlib OR Apache-2.0 OR MIT", "MIT OR Apache-2.0 OR Zlib", "MIT OR Zlib OR Apache-2.0",
    "BSD-2-Clause OR Apache-2.0 OR MIT", "BSD-3-Clause OR Apache-2.0",
    "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
    "Apache-2.0 AND MIT", "(MIT OR Apache-2.0) AND Unicode-3.0",
    "(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0",
}
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE")

# These published MIT packages omit the top-level license from their monorepo.
# The older objc2 LICENSE.txt retains the original Steven Sheldon attribution.
# https://github.com/madsmtm/objc2/blob/4fc083f1c6d6784577e38b0ee8dbd344481e2fd2/LICENSE.txt
APPLE_MIT = {
    ("block2", "0.5.1"), ("dispatch", "0.2.0"), ("objc-sys", "0.3.5"),
    ("objc2", "0.5.3"), ("objc2", "0.6.5"), ("objc2-app-kit", "0.2.2"),
    ("objc2-encode", "4.1.0"), ("objc2-foundation", "0.2.2"), ("objc2-foundation", "0.3.2"),
}

# The copyright records come from the original TTF name tables and font notices.
FONT_NOTICES = {
    "Hack-Regular.txt": "Hack Regular (Source Foundry Authors and Bitstream)",
    "OFL.txt": "Noto Emoji Regular\nCopyright 2013 Google Inc. All Rights Reserved.",
    "UFL.txt": "Ubuntu Light\nCopyright 2011 Canonical Ltd.  Licensed under the Ubuntu Font Licence 1.0",
    "emoji-icon-font-mit-license.txt": "Emoji Icon Font (John Slegers)",
}

# Rust crates and the inputs to wayland-scanner have separate notices. Include
# every protocol provided by each selected crate, even if the linker removes
# an unused interface. Pin paths and contents so added protocols require review.
WAYLAND_INPUTS = {
    "wayland-client": "4de9d810f3eff3fb3b0bbf92a5da1dce2e00b94995ac2ed7d8a429e186b73128",
    "wayland-protocols": "fa742690eea78708dc1cd3e6d5ae85baadf7f732f5a7c0dc9852b255e0bfc7ec",
    "wayland-protocols-experimental": "e17cc2303a8af3bb80fcda6bc10ea39a8cdd9a9587b0335c1416d38ccd1186b0",
    "wayland-protocols-misc": "991129b8c8102450908d3be5d767d6b7ed0cd9e2c0b15775f865abbf7d908410",
    "wayland-protocols-plasma": "a5f010a0bc82b80c2dde82d3f6325bb41f218720b6a76d694742121596426e70",
    "wayland-protocols-wlr": "52af8902331c0f8158418d6002508e0cb45a6a78d1b771774b0c0e89e7c8a878",
}
PLASMA = "plasma-wayland-protocols"


def _cargo(*args: str) -> str:
    return subprocess.check_output(["cargo", *args], cwd=ROOT, encoding="utf-8")


def dependencies(target: str) -> list[dict]:
    # cargo metadata alone includes other workspace crates and dev/build edges.
    tree = _cargo("tree", "-p", "boardproof-native", "--features", "native", "--locked",
                  "--edges", "normal", "--target", target, "--prefix", "none", "--format", "{p} {l}")
    meta = json.loads(_cargo("metadata", "--filter-platform", target, "--locked",
                             "--format-version", "1", "--features", "boardproof-native/native"))
    wanted = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    selected = {}
    for package in meta["packages"]:
        key = package["name"], "v" + package["version"]
        if key in wanted:
            if key in selected:
                raise ValueError(f"Ambiguous dependency source: {key}")
            selected[key] = package
    if not selected or wanted != selected.keys():
        raise ValueError(f"Unresolved Cargo packages: {sorted(wanted - selected.keys())}")
    return [selected[k] for k in sorted(selected) if selected[k]["id"] not in meta["workspace_members"]]


def _read(path: Path) -> str:
    text = path.read_text(encoding="utf-8-sig").strip()
    if not text:
        raise ValueError(f"Empty license document: {path}")
    return text


def _companion(packages: list[dict], name: str, license_id: str) -> str:
    matches = [p for p in packages if p["name"] == name and p["license"] == license_id]
    if len(matches) != 1:
        raise ValueError(f"Cannot locate {license_id} text from {name}")
    return _read(Path(matches[0]["manifest_path"]).parent / "LICENSE")


def _protocol_notices(root: Path, name: str, version: str) -> dict[str, str]:
    files = sorted(p.relative_to(root).as_posix() for p in root.rglob("*.xml"))
    digest = hashlib.sha256()
    texts = {}
    for path in files:
        data = (root / path).read_bytes()
        digest.update(path.encode() + b"\0" + data + b"\0")
        copyright_text = ET.fromstring(data).findtext("copyright", "").strip()
        # pointer-gestures and fullscreen-shell have no inline notice.
        if copyright_text:
            texts[path] = copyright_text
    if digest.hexdigest() != WAYLAND_INPUTS.get(name):
        raise ValueError(f"Review changed Wayland protocol inputs for {name} {version}")
    if name == "wayland-protocols":
        texts["protocols/COPYING"] = _read(root / "protocols/COPYING")
    if name == "wayland-protocols-plasma":
        # Also covers the server-decoration protocol in wayland-protocols-misc.
        for document in ("COPYING.LIB", "LICENSES/BSD-3-Clause.txt", "LICENSES/MIT.txt",
                         "LICENSES/MIT-CMU.txt", "LICENSES/LGPL-2.1-or-later.txt"):
            texts[f"{PLASMA}/{document}"] = _read(root / PLASMA / document)
    texts["Wayland protocol sources"] = (
        f"Source XML used to generate the Rust bindings is available in the unmodified "
        f"crate at https://crates.io/api/v1/crates/{name}/{version}/download\n"
        "The following protocol notices are independent of the Rust crate license."
    )
    return texts


def _notices(package: dict, packages: list[dict]) -> dict[str, str]:
    name, version, declaration = package["name"], package["version"], package["license"]
    if declaration not in REVIEWED:
        raise ValueError(f"Unreviewed license for {name} {version}: {declaration}")
    root = Path(package["manifest_path"]).parent
    texts = {p.name: _read(p) for p in sorted(root.iterdir())
             if p.is_file() and p.name.upper().startswith(NOTICE_PREFIXES)}
    if not texts:
        if declaration == "BSL-1.0" and name == "clipboard-win":
            boost = _companion(packages, "error-code", "BSL-1.0")
            if "Boost Software License - Version 1.0" not in boost:
                raise ValueError("Missing Boost 1.0 license")
            texts["Boost Software License 1.0"] = boost
        elif "Apache-2.0" in declaration and (" AND " not in declaration or name == "epaint_default_fonts"):
            texts["Apache-2.0"] = _read(ROOT / "LICENSE")
        elif name == "zbus_xml" and version == "4.0.0":
            texts["MIT (zbus project)"] = _companion(packages, "zbus", "MIT")
        elif (name, version) in APPLE_MIT:
            # Retain the upstream copyright and use the standard MIT grant.
            grant = _companion(packages, "nng", "MIT")
            texts["MIT"] = (
                "MIT License\n\nCopyright (c) Steven Sheldon\n\n"
                + grant[grant.index("Permission is hereby granted"):]
            )
        else:
            raise ValueError(f"No license text for {name} {version}")
    if name == "nng-sys":
        texts["nng/LICENSE.txt"] = _read(root / "nng/LICENSE.txt")
    if name == "tracing-core":
        texts["src/spin/LICENSE"] = _read(root / "src/spin/LICENSE")
    if name == "wayland-client" or name.startswith("wayland-protocols"):
        if name == "wayland-protocols-misc" and not any(p["name"] == "wayland-protocols-plasma" for p in packages):
            raise ValueError("Missing LGPL text for the KDE server-decoration protocol")
        texts.update(_protocol_notices(root, name, version))
    if name == "epaint_default_fonts":
        if version != "0.31.1" or {p.name for p in (root / "fonts").glob("*.txt")} != FONT_NOTICES.keys():
            raise ValueError("Review changed epaint font attributions")
        for filename, attribution in FONT_NOTICES.items():
            texts[f"fonts/{filename}"] = attribution + "\n\n" + _read(root / "fonts" / filename)
    if "Unicode-3.0" in declaration and not any("UNICODE LICENSE V3" in t for t in texts.values()):
        raise ValueError(f"Missing Unicode notice for {name}")
    return texts


def render(target: str, packages: list[dict]) -> str:
    """List every package and share only byte-equivalent normalized notice texts."""
    lines = ["BoardProof native PCB Editor plugin", f"Third-party notices for {target}", ""]
    references: dict[str, list[str]] = {}
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        label = f'{package["name"]} {package["version"]}'
        lines.append(f'{label}  |  {package["license"]}')
        if package.get("authors"):
            lines.append("    " + ", ".join(package["authors"]))
        if package.get("repository"):
            lines.append("    " + package["repository"])
        for document, text in _notices(package, packages).items():
            references.setdefault(text, []).append(f"{label} / {document}")
    for text, uses in references.items():
        lines.extend(["", "=" * 72, *uses, "", text])
    return "\n".join(lines) + "\n"


def main() -> None:
    from package_native_pcm import TARGETS

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=TARGETS, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    packages = dependencies(args.target)
    contents = render(args.target, packages)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(contents, encoding="utf-8", newline="\n")
    print(f"{args.target}: {len(packages)} native dependency records")


if __name__ == "__main__":
    main()
