"""Use the same CLI for every real-binary integration test."""

import os
from pathlib import Path

import pytest


@pytest.fixture(scope="session")
def boardproof_binary() -> Path:
    if override := os.environ.get("BOARDPROOF_TEST_BINARY"):
        path = Path(override).resolve()
        if not path.is_file():
            pytest.fail(f"BOARDPROOF_TEST_BINARY does not exist: {path}")
        return path
    root = Path(__file__).resolve().parents[3]
    exe = "boardproof.exe" if os.name == "nt" else "boardproof"
    for mode in ("debug", "release"):
        candidate = root / "target" / mode / exe
        if candidate.is_file():
            return candidate
    pytest.fail("Build the CLI or set BOARDPROOF_TEST_BINARY")
