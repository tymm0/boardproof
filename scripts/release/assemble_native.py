"""Verify the six native build artifacts before adding them to the release."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import zipfile

from package_binary import sha256_file
from package_native_pcm import TARGETS, manifests


def assemble(source: Path, output: Path, version: str, repository: str) -> None:
    expected = {f"native-pcm-{target}" for target in TARGETS}
    if {entry.name for entry in source.iterdir()} != expected:
        raise ValueError("Expected exactly one artifact per native target")
    for target in sorted(TARGETS):
        folder = source / f"native-pcm-{target}"
        archive = folder / f"boardproof-kicad-{version}-{target}.zip"
        pins = json.loads((folder / "checksums.json").read_bytes())
        meta, plugin = manifests(target, version)
        entry = plugin["actions"][0]["entrypoint"]
        if (pins["version"] != version or pins["target"] != target
                or pins["identifier"] != meta["identifier"]
                or pins["entrypoint"] != entry or archive.stat().st_size != pins["size"]
                or sha256_file(archive) != pins["sha256"]):
            raise ValueError(f"Native package identity or hash mismatch for {target}")
        with zipfile.ZipFile(archive) as zf:
            exe = "plugins/" + entry
            if (json.loads(zf.read("metadata.json")) != meta
                    or json.loads(zf.read("plugins/plugin.json")) != plugin
                    or zf.getinfo(exe).external_attr >> 16 != 0o100755
                    or hashlib.sha256(zf.read(exe)).hexdigest() != pins["binary_sha256"]):
                raise ValueError(f"Native payload mismatch for {target}")
            installed = sum(item.file_size for item in zf.infolist())
        meta["versions"][0].update(
            download_url=f"https://github.com/{repository}/releases/download/v{version}/{archive.name}",
            download_sha256=pins["sha256"], download_size=pins["size"], install_size=installed,
        )
        output.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(archive, output / archive.name)
        (output / f"{archive.stem}-metadata.json").write_text(
            json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--repository", required=True)
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    assemble(args.input, args.out, args.version, args.repository)
