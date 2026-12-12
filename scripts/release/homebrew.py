"""Render the macOS tap formula from a stable release's verified archive pins."""

import argparse
import json
from pathlib import Path

from assemble_manifest import HEX64_RE, STABLE_TAG_RE
from package_binary import TARGETS, sha256_file


def formula(manifest: dict, tag: str, local_assets: Path | None = None) -> str:
    if not STABLE_TAG_RE.fullmatch(tag):
        raise ValueError("Homebrew requires a stable release")
    repo = "https://github.com/tymm0/boardproof"
    sources = []
    for cpu, arch in (("arm", "aarch64"), ("intel", "x86_64")):
        triple = f"{arch}-apple-darwin"
        name = TARGETS[triple].archive_name(tag)
        digest = manifest["releases"][tag][triple]["sha256"]
        if not HEX64_RE.fullmatch(digest):
            raise ValueError(f"Invalid archive SHA-256 for {triple}")
        if local_assets is None:
            url = f"{repo}/releases/download/{tag}/{name}"
        else:
            archive = local_assets.resolve() / name
            if sha256_file(archive) != digest:
                raise ValueError(f"Archive SHA-256 mismatch for {name}")
            url = archive.as_uri()
        sources.append(f'''  on_{cpu} do
    url "{url}"
    sha256 "{digest}"
  end''')

    return f'''class Boardproof < Formula
  desc "Offline PCB verification for KiCad"
  homepage "{repo}"
  version "{tag[1:]}"
  license "Apache-2.0"

{sources[0]}

{sources[1]}

  depends_on :macos

  def install
    bin.install "boardproof"
  end

  test do
    assert_equal ["boardproof", version.to_s], shell_output("#{{bin}}/boardproof --version").split.first(2)
  end
end
'''


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("tag")
    parser.add_argument("--local-assets", type=Path, help="Use only for a runner-local tap")
    args = parser.parse_args()
    print(formula(json.loads(args.manifest.read_text()), args.tag, args.local_assets), end="")
