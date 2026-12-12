"""Verify the assembled native macOS archive before any release can publish."""

import json
import os
import platform
import subprocess
from pathlib import Path

from package_binary import TARGETS, verified_executable, verify_macos, verify_version


def verify_archive(assets: Path, tag: str, triple: str, dest: Path) -> None:
    manifest = json.loads((assets / f"boardproof-{tag}-manifest.json").read_text())
    pins = manifest["releases"][tag][triple]
    archive = assets / TARGETS[triple].archive_name(tag)
    dest.write_bytes(verified_executable(archive, tag, triple, pins))
    dest.chmod(0o755)
    verify_macos(dest, triple)
    verify_version(dest, tag)
    subprocess.run([dest, "list-rules", "--json"], stdout=subprocess.DEVNULL, check=True)


if __name__ == "__main__":
    machine, target = {
        "macos-15": ("arm64", "aarch64-apple-darwin"),
        "macos-15-intel": ("x86_64", "x86_64-apple-darwin"),
    }[os.environ["HOST_LABEL"]]
    if platform.machine() != machine:
        raise RuntimeError("Expected native macOS runner architecture " + machine)
    verify_archive(Path("release-assets"), os.environ["TAG"], target,
                   Path(os.environ["RUNNER_TEMP"]) / "verified-cli")
