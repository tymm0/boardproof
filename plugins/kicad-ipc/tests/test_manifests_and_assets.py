"""Tests for PCM metadata.json, KiCad IPC plugin.json, toolbar icons, and repo hygiene."""

from __future__ import annotations

import json
import re
import struct
from pathlib import Path

PLUGIN_DIR = Path(__file__).resolve().parent.parent


def _read_png_dimensions(path: Path) -> tuple[int, int]:
    raw = path.read_bytes()
    assert raw[:8] == b"\x89PNG\r\n\x1a\n", f"{path} is not a valid PNG"
    assert raw[12:16] == b"IHDR", f"{path} missing IHDR chunk"
    width, height = struct.unpack(">II", raw[16:24])
    return width, height


def test_plugin_json_matches_kicad_api_v1_contract() -> None:
    plugin = json.loads((PLUGIN_DIR / "plugin.json").read_text(encoding="utf-8"))
    assert plugin["$schema"] == "https://go.kicad.org/api/schemas/v1"
    assert plugin["identifier"] == "org.boardproof.kicad-ipc"
    assert re.match(r"^[a-zA-Z][-_a-zA-Z0-9.]{0,98}[a-zA-Z0-9]$", plugin["identifier"])
    assert plugin["runtime"]["type"] == "python"
    assert plugin["runtime"]["min_version"] == "3.9"

    actions = plugin["actions"]
    assert isinstance(actions, list) and len(actions) == 1
    action = actions[0]
    assert action["identifier"] == "run-check"
    assert action["scopes"] == ["pcb"]
    assert action["show-button"] is True
    assert (PLUGIN_DIR / action["entrypoint"]).is_file()

    for key in ("icons-light", "icons-dark"):
        icons = action[key]
        assert isinstance(icons, list) and len(icons) >= 1
        for rel in icons:
            assert rel.endswith(".png")
            icon_path = PLUGIN_DIR / rel
            assert icon_path.is_file(), f"Missing icon declared in {key}: {rel}"
            w, h = _read_png_dimensions(icon_path)
            assert w >= 24 and h >= 24 and w == h


def test_metadata_json_matches_kicad_pcm_v1_contract() -> None:
    meta = json.loads((PLUGIN_DIR / "metadata.json").read_text(encoding="utf-8"))
    assert meta["identifier"] == "org.boardproof.kicad-ipc"
    assert meta["type"] == "plugin"
    assert meta["license"] == "Apache-2.0"
    assert re.match(r"^[a-zA-Z][-a-zA-Z0-9.]{0,98}[a-zA-Z0-9]$", meta["identifier"])

    assert isinstance(meta["author"]["name"], str) and meta["author"]["name"]
    for key in meta["author"]["contact"]:
        assert re.match(r"^[a-z][-a-z0-9 ]{0,48}[a-z0-9]$", key)

    for key in meta["resources"]:
        assert re.match(r"^[a-zA-Z][-a-zA-Z0-9 ]{0,48}[a-zA-Z0-9]$", key)

    for tag in meta["tags"]:
        assert re.match(r"^[a-z][-a-z0-9]{0,48}[a-z0-9]$", tag)

    versions = meta["versions"]
    assert isinstance(versions, list) and len(versions) >= 1
    v0 = versions[0]
    assert re.match(r"^\d{1,4}(\.\d{1,4}(\.\d{1,6})?)?$", v0["version"])
    assert re.match(r"^\d{1,2}(\.\d{1,2}(\.\d{1,2})?)?$", v0["kicad_version"])
    assert v0["runtime"] == "ipc"
    assert v0["status"] in ("stable", "testing", "development", "deprecated")
    assert set(v0["platforms"]) == {"windows", "macos", "linux"}


def test_official_kicad_schemas() -> None:
    import jsonschema
    import kipy

    schema_dir = Path(kipy.__file__).parent / "packaging" / "schemas"
    for schema_name, filename in [
        ("api.v1", "plugin.json"), ("pcm.v1", "metadata.json"), ("pcm.v2", "metadata.json")
    ]:
        schema = json.loads((schema_dir / f"{schema_name}.schema.json").read_text(encoding="utf-8"))
        manifest = json.loads((PLUGIN_DIR / filename).read_text(encoding="utf-8"))
        jsonschema.validate(instance=manifest, schema=schema)


def test_requirements_pins_kicad_python() -> None:
    req = (PLUGIN_DIR / "requirements.txt").read_text(encoding="utf-8")
    lines = [
        line.strip()
        for line in req.splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]
    from importlib.metadata import version

    assert f"certifi=={version('certifi')}" in lines
    assert f"kicad-python=={version('kicad-python')}" in lines


def test_public_repo_hygiene_and_apache_compliance() -> None:
    forbidden = (
        "CONCEPT.md",
        "AGENTS.md",
        "docs/spec/",
        "PAID_FEATURES",
        "Commercial Edition",
        "Pro Edition",
        "Enterprise Edition",
    )
    for path in PLUGIN_DIR.rglob("*"):
        if not path.is_file() or path.suffix.lower() in (".png", ".pyc"):
            continue
        if "__pycache__" in path.parts or "tests" in path.parts:
            continue
        text = path.read_text(encoding="utf-8", errors="ignore")
        for token in forbidden:
            assert token not in text, f"Forbidden public-hygiene token {token!r} found in {path}"
