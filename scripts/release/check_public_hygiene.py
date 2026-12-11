#!/usr/bin/env python3
"""Verify public repository hygiene and Apache-2.0 release readiness.

Enforces that:
  1. Local-only planning/spec paths (`CONCEPT.md`, `AGENTS.md`, `docs/`) are
     never tracked by git.
  2. No tracked public file references local-only paths or forbidden
     non-public edition names.
  3. Root `LICENSE` (Apache-2.0) and `NOTICE` are tracked and intact.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

FORBIDDEN_TRACKED_PREFIXES = (
    "CONCEPT.md",
    "AGENTS.md",
    "docs/",
)

FORBIDDEN_CONTENT_TOKENS = (
    "CONCEPT.md",
    "AGENTS.md",
    "PAID_FEATURES",
    "Commercial Edition",
    "Pro Edition",
    "Enterprise Edition",
)

# Match local paths and Markdown/HTML links without rejecting external documentation URLs.
LOCAL_DOCS = re.compile(r"""(?:^|[\s(\x60"'<\[=])[./\\]*docs[/\\]""")


# Files that legitimately define the ignore/forbidden-token lists for enforcement.
SELF_ALLOWLIST = {
    ".gitignore",
    "crates/boardproof-cli/tests/quality_gates.rs",
    "plugins/kicad-ipc/tests/test_manifests_and_assets.py",
    "scripts/release/check_public_hygiene.py",
    "scripts/release/package_pcm.py",
    "scripts/release/test_release_tools.py",
}

BINARY_EXTENSIONS = {
    ".png",
    ".jpg",
    ".jpeg",
    ".gif",
    ".ico",
    ".pdf",
    ".zip",
    ".gz",
    ".wasm",
    ".exe",
}


def list_tracked_files(repo_root: Path) -> list[str]:
    proc = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=repo_root,
        capture_output=True,
        check=True,
    )
    return [
        entry.decode("utf-8", errors="surrogateescape")
        for entry in proc.stdout.split(b"\0")
        if entry
    ]


def check_hygiene(repo_root: Path, tracked_files: list[str] | None = None) -> list[str]:
    errors: list[str] = []
    files = tracked_files if tracked_files is not None else list_tracked_files(repo_root)
    tracked_set = set(files)

    # 1. Verify Apache-2.0 LICENSE and NOTICE exist and are tracked.
    for required in ("LICENSE", "NOTICE"):
        if required not in tracked_set:
            errors.append(f"Required public licensing file is not tracked in git: {required}")
    license_path = repo_root / "LICENSE"
    if license_path.is_file():
        lic_text = license_path.read_text(encoding="utf-8", errors="ignore")
        if "Apache License" not in lic_text or "Version 2.0" not in lic_text:
            errors.append("Root LICENSE file does not contain Apache License Version 2.0")
    else:
        errors.append("Root LICENSE file is missing")

    # 2. Verify no local-only paths are tracked.
    for rel in files:
        norm = rel.replace("\\", "/")
        for prefix in FORBIDDEN_TRACKED_PREFIXES:
            if norm == prefix or norm.startswith(prefix):
                errors.append(f"Local-only path must never be tracked in git: {norm}")

    # 3. Scan tracked public text files for forbidden references.
    for rel in files:
        norm = rel.replace("\\", "/")
        if norm in SELF_ALLOWLIST:
            continue
        # Skip third-party vendored hardware boards & fixture KiCad files (retain upstream content).
        if norm.startswith("tests/corpus/smoke/") and not norm.endswith("README.md"):
            continue
        path = repo_root / norm
        if not path.is_file() or path.suffix.lower() in BINARY_EXTENSIONS:
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        if LOCAL_DOCS.search(text):
            errors.append(f"Tracked public file {norm!r} links to local documentation")
        for token in FORBIDDEN_CONTENT_TOKENS:
            if token in text:
                errors.append(f"Tracked public file {norm!r} contains forbidden token {token!r}")

    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Audit public repository hygiene and licensing.")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parents[2],
    )
    args = parser.parse_args(argv)

    errors = check_hygiene(args.repo_root)
    if errors:
        for err in errors:
            print(f"HYGIENE ERROR: {err}", file=sys.stderr)
        return 1

    print("Public repository hygiene check passed (Apache-2.0, zero local-only leaks).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
