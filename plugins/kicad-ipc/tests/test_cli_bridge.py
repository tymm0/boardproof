"""Tests for `cli_bridge.py` and `waiver.py`: binary discovery, SHA-256, subprocess, TOML."""

from __future__ import annotations

import hashlib
import io
import json
import os
import subprocess
import tarfile
import tomllib
import urllib.request
import zipfile
from pathlib import Path
from typing import Any

import pytest

from boardproof_kicad import cli_bridge
from boardproof_kicad.cli_bridge import (
    BoardProofCliError,
    ChecksumVerificationError,
    CliExecutionError,
    PluginSettings,
    REPORT_SCHEMA_V1,
    ReportSchemaError,
    TempReportSession,
    UnsafeArchiveError,
    build_check_command,
    compute_file_sha256,
    discover_binary,
    download_and_install_binary,
    parse_report_v1,
    resolve_platform_target,
    run_boardproof_check,
)
from boardproof_kicad.waiver import build_waiver_snippet


def _sample_report_payload(**overrides: Any) -> dict[str, Any]:
    payload: dict[str, Any] = {
        "schema": REPORT_SCHEMA_V1,
        "tool": {
            "name": "boardproof",
            "version": "0.1.0",
            "edition": "free-foss",
            "license": "Apache-2.0",
        },
        "project": {
            "entry": "demo/board.kicad_pcb",
            "kicad_version_detected": "10",
            "variant": "default",
            "copper_layers": 2,
            "fab_profiles": ["jlcpcb-2l-1oz"],
            "stackup_inferred": False,
            "unfilled_zones": [],
            "stale_zones": [],
            "zone_fills_cached_unverified": False,
        },
        "summary": {
            "status": "fail",
            "errors": 1,
            "warnings": 0,
            "info": 0,
            "waived": 1,
            "by_engine": {
                "dfm": {"errors": 0, "warnings": 0, "info": 0},
                "ee": {"errors": 0, "warnings": 0, "info": 0},
                "rp": {"errors": 1, "warnings": 0, "info": 0},
                "thm": {"errors": 0, "warnings": 0, "info": 0},
            },
        },
        "diagnostics": [
            {
                "fingerprint": "254bdfdef8e4e5ff",
                "rule_id": "RP-001",
                "subtype": "trace_cut",
                "engine": "rp",
                "severity": "error",
                "confidence": "exact",
                "title": "High-speed trace crosses a gap in its ground reference",
                "message": "USB_DP lacks connected ground on B.Cu for 2.000 mm.",
                "remediation": "Bridge B.Cu ground pour under the crossing.",
                "location": {
                    "file": "demo/board.kicad_pcb",
                    "line": 120,
                    "scope": "F.Cu",
                    "x_mm": 12.5,
                    "y_mm": 8.0,
                },
                "related_locations": [],
                "overlay_geometry": [],
                "kicad_uuids": ["11111111-1111-1111-1111-111111111111"],
                "metrics": {"gap_length_mm": 2.0},
                "refs": ["U1"],
                "nets": ["USB_DP"],
                "waiver": None,
            }
        ],
        "waived_diagnostics": [
            {
                "fingerprint": "abcdef0123456789",
                "rule_id": "DFM-011",
                "subtype": "via_in_pad",
                "engine": "dfm",
                "severity": "warning",
                "confidence": "exact",
                "title": "Unfilled via-in-pad",
                "message": "Via overlaps U1 pad 1.",
                "remediation": "Offset via outside SMD pad.",
                "location": {
                    "file": "demo/board.kicad_pcb",
                    "line": 210,
                    "scope": "F.Cu",
                    "x_mm": 10.0,
                    "y_mm": 20.0,
                },
                "related_locations": [],
                "overlay_geometry": [],
                "kicad_uuids": ["22222222-2222-2222-2222-222222222222"],
                "metrics": {},
                "refs": ["U1"],
                "nets": ["GND"],
                "waiver": {
                    "source": "config_file",
                    "reason": "Thermal pad via under QFN-32.",
                    "author": "engineer",
                    "expires": "2027-12-31",
                },
            }
        ],
        "disclaimer": "BoardProof disclaimer text.",
    }
    payload.update(overrides)
    return payload


def _make_zip_bytes(entries: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for name, data in entries.items():
            zf.writestr(name, data)
    return buf.getvalue()


def _make_targz_bytes(entries: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        for name, data in entries.items():
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(data))
    return buf.getvalue()


def test_resolve_platform_target_covers_all_six_canonical_targets() -> None:
    assert resolve_platform_target("Linux", "x86_64").triple == "x86_64-unknown-linux-musl"
    assert resolve_platform_target("Linux", "aarch64").triple == "aarch64-unknown-linux-musl"
    assert resolve_platform_target("Darwin", "x86_64").triple == "x86_64-apple-darwin"
    assert resolve_platform_target("Darwin", "arm64").triple == "aarch64-apple-darwin"
    assert resolve_platform_target("Windows", "AMD64").triple == "x86_64-pc-windows-msvc"
    assert resolve_platform_target("Windows", "ARM64").triple == "aarch64-pc-windows-msvc"

    with pytest.raises(BoardProofCliError):
        resolve_platform_target("Plan9", "x86_64")
    with pytest.raises(BoardProofCliError):
        resolve_platform_target("Linux", "mips64")


def test_discover_binary_priority_order_and_zero_network(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # Ensure binary discovery never attempts network I/O.
    def _forbid_network(*_args: Any, **_kwargs: Any) -> Any:
        raise AssertionError("discover_binary must never make network calls")

    monkeypatch.setattr(urllib.request, "urlopen", _forbid_network)

    env_bin = tmp_path / "env_boardproof"
    settings_bin = tmp_path / "settings_boardproof"
    path_bin = tmp_path / "path_boardproof"
    for p in (env_bin, settings_bin, path_bin):
        p.write_bytes(b"fake-bin")

    config_home = tmp_path / "cfg"
    cache_home = tmp_path / "cache"
    exe_name = "boardproof.exe" if os.name == "nt" else "boardproof"
    managed_bin = cache_home / "boardproof" / "bin" / exe_name
    managed_bin.parent.mkdir(parents=True)
    managed_bin.write_bytes(b"managed-bin")
    (managed_bin.parent / ".verified.sha256").write_text(
        compute_file_sha256(managed_bin) + "\n", encoding="utf-8"
    )

    pins = {"sha256": "1" * 64, "binary_sha256": compute_file_sha256(managed_bin)}
    manifest = {
        "aliases": {"v1": "v1.0.0"},
        "releases": {"v1.0.0": {resolve_platform_target().triple: pins}},
    }
    monkeypatch.setattr(cli_bridge, "load_release_manifest", lambda: manifest)
    fake_probe = lambda p: ("boardproof 0.1.0", (0, 1, 0))
    base_env = {
        "KICAD_CONFIG_HOME": str(config_home),
        "KICAD_CACHE_HOME": str(cache_home),
    }

    # 1. BOARDPROOF_BIN wins over settings, cache, and PATH
    found = discover_binary(
        env={**base_env, "BOARDPROOF_BIN": str(env_bin)},
        settings=PluginSettings(binary_path=str(settings_bin)),
        which_fn=lambda _: str(path_bin),
        probe_fn=fake_probe,
    )
    assert found is not None and found.source == "env" and found.path == env_bin.resolve()

    # 2. settings.json wins over cache and PATH
    found = discover_binary(
        env=base_env,
        settings=PluginSettings(binary_path=str(settings_bin)),
        which_fn=lambda _: str(path_bin),
        probe_fn=fake_probe,
    )
    assert found is not None and found.source == "settings" and found.path == settings_bin.resolve()

    # 3. Managed cache wins over PATH when verified
    found = discover_binary(
        env=base_env,
        settings=PluginSettings(),
        which_fn=lambda _: str(path_bin),
        probe_fn=fake_probe,
    )
    assert (
        found is not None
        and found.source == "managed_cache"
        and found.path == managed_bin.resolve()
    )

    # 3b. Tampered managed cache fails SHA-256 verification immediately
    managed_bin.write_bytes(b"tampered-bytes")
    (managed_bin.parent / ".verified.sha256").write_text(compute_file_sha256(managed_bin))
    with pytest.raises(ChecksumVerificationError):
        discover_binary(
            env=base_env,
            settings=PluginSettings(),
            which_fn=lambda _: str(path_bin),
            probe_fn=fake_probe,
        )

    (managed_bin.parent / ".verified.sha256").unlink()
    for candidate in (base_env, {**base_env, "BOARDPROOF_BIN": str(managed_bin)}):
        with pytest.raises(ChecksumVerificationError):
            discover_binary(env=candidate, probe_fn=lambda _: pytest.fail("unverified probe"))
    monkeypatch.setenv("KICAD_CACHE_HOME", str(cache_home))
    with pytest.raises(ChecksumVerificationError):
        run_boardproof_check(managed_bin, tmp_path / "board", run_fn=lambda *_a, **_k: pytest.fail("executed"))
    del pins["binary_sha256"]
    assert not cli_bridge.download_available()
    with pytest.raises(ChecksumVerificationError):
        discover_binary(env=base_env, probe_fn=lambda _: pytest.fail("unverified probe"))

    # 4. System PATH used when no env/settings/managed binary exists
    managed_bin.unlink()
    found = discover_binary(
        env=base_env,
        settings=PluginSettings(),
        which_fn=lambda _: str(path_bin),
        probe_fn=fake_probe,
    )
    assert found is not None and found.source == "path" and found.path == path_bin.resolve()

    # 5. Returns None when nothing is installed locally
    found = discover_binary(
        env=base_env,
        settings=PluginSettings(),
        which_fn=lambda _: None,
        probe_fn=fake_probe,
    )
    assert found is None


def test_download_and_install_verifies_pinned_sha256_zip_and_targz(tmp_path: Path) -> None:
    zip_data = _make_zip_bytes({"boardproof-v1.0.0/boardproof.exe": b"MZ-windows-binary"})
    zip_sha = hashlib.sha256(zip_data).hexdigest()

    tgz_data = _make_targz_bytes({"boardproof-v1.0.0/boardproof": b"\x7fELF-linux-binary"})
    tgz_sha = hashlib.sha256(tgz_data).hexdigest()

    manifest = {
        "schema_version": 1,
        "default_repository": "tymm0/boardproof",
        "aliases": {"v1": "v1.0.0"},
        "releases": {
            "v1.0.0": {
                "x86_64-pc-windows-msvc": {"sha256": zip_sha, "binary_sha256": hashlib.sha256(b"MZ-windows-binary").hexdigest()},
                "x86_64-unknown-linux-musl": {"sha256": tgz_sha, "binary_sha256": hashlib.sha256(b"\x7fELF-linux-binary").hexdigest()},
            }
        },
    }

    # Windows zip happy path
    win_cache = tmp_path / "win_cache"
    win_bin = download_and_install_binary(
        version="v1",
        env={"KICAD_CACHE_HOME": str(win_cache)},
        manifest=manifest,
        system="Windows",
        machine="AMD64",
        fetch_fn=lambda _url: zip_data,
    )
    assert win_bin.is_file()
    assert win_bin.read_bytes() == b"MZ-windows-binary"
    manifest["releases"]["v1.0.0"]["x86_64-pc-windows-msvc"]["binary_sha256"] = "0" * 64
    with pytest.raises(ChecksumVerificationError, match="checksum mismatch"):
        download_and_install_binary(
            env={"KICAD_CACHE_HOME": str(win_cache)}, manifest=manifest, system="Windows",
            machine="AMD64", fetch_fn=lambda _url: zip_data,
        )
    assert win_bin.read_bytes() == b"MZ-windows-binary"

    # Linux tar.gz happy path
    lin_cache = tmp_path / "lin_cache"
    lin_bin = download_and_install_binary(
        version="v1",
        env={"KICAD_CACHE_HOME": str(lin_cache)},
        manifest=manifest,
        system="Linux",
        machine="x86_64",
        fetch_fn=lambda _url: tgz_data,
    )
    assert lin_bin.is_file()
    assert lin_bin.read_bytes() == b"\x7fELF-linux-binary"


def test_download_rejects_sha256_mismatch_missing_pin_and_path_traversal(tmp_path: Path) -> None:
    good_zip = _make_zip_bytes({"boardproof.exe": b"good"})
    bad_zip = _make_zip_bytes({"boardproof.exe": b"evil"})
    good_sha = hashlib.sha256(good_zip).hexdigest()

    manifest = {
        "schema_version": 1,
        "default_repository": "tymm0/boardproof",
        "aliases": {"v1": "v1.0.0"},
        "releases": {
            "v1.0.0": {
                "x86_64-pc-windows-msvc": {"sha256": good_sha, "binary_sha256": hashlib.sha256(b"good").hexdigest()},
            }
        },
    }

    # 1. Tampered archive fails before extraction
    cache_a = tmp_path / "cache_a"
    with pytest.raises(ChecksumVerificationError, match="SHA-256 checksum mismatch"):
        download_and_install_binary(
            version="v1",
            env={"KICAD_CACHE_HOME": str(cache_a)},
            manifest=manifest,
            system="Windows",
            machine="AMD64",
            fetch_fn=lambda _url: bad_zip,
        )
    assert not (cache_a / "boardproof" / "bin" / "boardproof.exe").exists()

    # 2. Missing pinned hash in manifest rejected
    with pytest.raises(ChecksumVerificationError, match="No pinned SHA-256 digest"):
        download_and_install_binary(
            version="v1",
            env={"KICAD_CACHE_HOME": str(tmp_path / "cache_b")},
            manifest={"aliases": {"v1": "v1.0.0"}, "releases": {}},
            system="Windows",
            machine="AMD64",
            fetch_fn=lambda _url: good_zip,
        )

    # 3. Zip path traversal rejected even if hash matched
    traversal_zip = _make_zip_bytes({"../escaped.exe": b"evil"})
    traversal_manifest = {
        "aliases": {"v1": "v1.0.0"},
        "releases": {
            "v1.0.0": {
                "x86_64-pc-windows-msvc": {"sha256": hashlib.sha256(traversal_zip).hexdigest(), "binary_sha256": "0" * 64}
            }
        },
    }
    with pytest.raises(UnsafeArchiveError):
        download_and_install_binary(
            version="v1",
            env={"KICAD_CACHE_HOME": str(tmp_path / "cache_c")},
            manifest=traversal_manifest,
            system="Windows",
            machine="AMD64",
            fetch_fn=lambda _url: traversal_zip,
        )


def test_run_boardproof_check_exit_codes_timeouts_and_schema_validation(tmp_path: Path) -> None:
    fake_bin = tmp_path / "boardproof"
    fake_board = tmp_path / "demo.kicad_pcb"
    html_out = tmp_path / "report.html"

    # Exit 0 -> pass
    pass_json = json.dumps(
        _sample_report_payload(
            summary={
                "status": "pass",
                "errors": 0,
                "warnings": 0,
                "info": 0,
                "waived": 0,
                "by_engine": {},
            },
            diagnostics=[],
            waived_diagnostics=[],
            future_additive_field={"supported": True},
        )
    )

    def _run_ok(cmd: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        assert "--format" in cmd and "json" in cmd
        html_out.write_text("<html></html>", encoding="utf-8")
        return subprocess.CompletedProcess(cmd, 0, stdout=pass_json, stderr="")

    res0 = run_boardproof_check(
        fake_bin, fake_board, html_out=html_out, fab_profile="jlcpcb-2l-1oz", run_fn=_run_ok
    )
    assert res0.exit_code == 0
    assert res0.report.summary.status == "pass"
    assert res0.html_report_path == html_out

    # Exit 1 -> findings parsed cleanly
    fail_json = json.dumps(_sample_report_payload())
    res1 = run_boardproof_check(
        fake_bin,
        fake_board,
        html_out=html_out,
        run_fn=lambda cmd, **_kw: subprocess.CompletedProcess(cmd, 1, stdout=fail_json, stderr=""),
    )
    assert res1.exit_code == 1
    assert res1.report.summary.errors == 1
    assert len(res1.report.diagnostics) == 1
    assert len(res1.report.waived_diagnostics) == 1
    assert res1.report.diagnostics[0].rule_id == "RP-001"

    # Exit 2 -> config/usage error
    with pytest.raises(CliExecutionError) as exc2:
        run_boardproof_check(
            fake_bin,
            fake_board,
            run_fn=lambda cmd, **_kw: subprocess.CompletedProcess(
                cmd, 2, stdout="", stderr="unknown key in boardproof.toml"
            ),
        )
    assert exc2.value.exit_code == 2

    # Exit 3 -> I/O or parse error
    with pytest.raises(CliExecutionError) as exc3:
        run_boardproof_check(
            fake_bin,
            fake_board,
            run_fn=lambda cmd, **_kw: subprocess.CompletedProcess(
                cmd, 3, stdout="", stderr="corrupt .kicad_pcb"
            ),
        )
    assert exc3.value.exit_code == 3

    # Timeout -> CliExecutionError
    def _run_timeout(cmd: list[str], **_kw: Any) -> subprocess.CompletedProcess[str]:
        raise subprocess.TimeoutExpired(cmd=cmd, timeout=5)

    with pytest.raises(CliExecutionError, match="timed out"):
        run_boardproof_check(fake_bin, fake_board, timeout=5.0, run_fn=_run_timeout)

    # Malformed JSON -> ReportSchemaError
    with pytest.raises(ReportSchemaError, match="Malformed JSON"):
        run_boardproof_check(
            fake_bin,
            fake_board,
            run_fn=lambda cmd, **_kw: subprocess.CompletedProcess(cmd, 0, stdout="{bad", stderr=""),
        )

    # Future incompatible schema -> ReportSchemaError
    v2_json = json.dumps(_sample_report_payload(schema="boardproof.report.v2"))
    with pytest.raises(ReportSchemaError, match="Unsupported BoardProof report schema"):
        parse_report_v1(v2_json)


def test_build_check_command_uses_explicit_argv_list(tmp_path: Path) -> None:
    cmd = build_check_command(
        tmp_path / "boardproof",
        tmp_path / "my board (rev 1).kicad_pcb",
        html_out=tmp_path / "out.html",
        fab_profile="pcbway-2l-1oz",
        variant="prod",
        engines=["ee", "dfm"],
    )
    assert cmd[1:5] == ["check", str(tmp_path / "my board (rev 1).kicad_pcb"), "--format", "json"]
    assert "--html-out" in cmd
    assert "--fab-profile" in cmd and "pcbway-2l-1oz" in cmd
    assert "--variant" in cmd and "prod" in cmd
    assert "--engines" in cmd and "ee,dfm" in cmd


def test_waiver_snippet_round_trips_valid_toml_with_special_chars() -> None:
    payload = _sample_report_payload()
    payload["diagnostics"][0]["refs"] = ['U1"A', r"C\2"]
    payload["diagnostics"][0]["nets"] = ['NET "quoted"\nline2', r"GND\AGND"]
    payload["diagnostics"][0]["location"]["scope"] = 'F.Cu "test"'
    report = parse_report_v1(json.dumps(payload))

    snippet = build_waiver_snippet(
        report.diagnostics[0],
        reason_placeholder='Approved by "Lead EE" \\ rev2\nsecond line',
        variant="high_power",
    )
    parsed = tomllib.loads(snippet)
    waiver = parsed["waivers"][0]
    assert waiver["rule"] == "RP-001"
    assert waiver["refs"] == ['U1"A', r"C\2"]
    assert waiver["nets"] == ['NET "quoted"\nline2', r"GND\AGND"]
    assert waiver["fingerprint"] == "254bdfdef8e4e5ff"
    assert waiver["layer"] == 'F.Cu "test"'
    assert waiver["variants"] == ["high_power"]
    assert waiver["reason"] == 'Approved by "Lead EE" \\ rev2\nsecond line'


def test_settings_persistence_round_trip(tmp_path: Path) -> None:
    env = {"KICAD_CONFIG_HOME": str(tmp_path / "cfg")}
    s = PluginSettings(binary_path=str(tmp_path / "bin" / "boardproof"), fab_profile="oshpark-2l-1oz")
    saved = s.save(env)
    assert saved.is_file()
    loaded = PluginSettings.load(env)
    assert loaded == s


def test_real_cli_end_to_end() -> None:
    """Exercise the real Rust `boardproof` CLI binary on a golden fixture."""
    repo_root = Path(__file__).resolve().parents[3]
    exe = "boardproof.exe" if os.name == "nt" else "boardproof"
    candidates = [
        repo_root / "target" / "debug" / exe,
        repo_root / "target" / "release" / exe,
    ]
    binary = next((p for p in candidates if p.is_file()), None)
    fixture_split = (
        repo_root
        / "tests"
        / "fixtures"
        / "rp"
        / "rp001_usb_crosses_bcu_split"
        / "split.kicad_pcb"
    )
    fixture_clean = (
        repo_root
        / "tests"
        / "fixtures"
        / "rp"
        / "rp001_usb_crosses_bcu_split"
        / "clean.kicad_pcb"
    )
    assert binary is not None, "Run cargo build --locked --bin boardproof before the plugin tests"
    assert fixture_split.is_file()

    with TempReportSession() as session:
        result = run_boardproof_check(binary, fixture_split, html_out=session.html_path)
        assert result.exit_code == 1
        assert result.report.schema == REPORT_SCHEMA_V1
        assert any(d.rule_id == "RP-001" for d in result.report.diagnostics)
        assert result.html_report_path is not None and result.html_report_path.is_file()
        html = result.html_report_path.read_text(encoding="utf-8")
        assert "<!DOCTYPE html>" in html
    assert not session.directory.exists()

    assert fixture_clean.is_file()
    with TempReportSession() as session_clean:
        clean_res = run_boardproof_check(binary, fixture_clean, html_out=session_clean.html_path)
        assert clean_res.exit_code == 0
        assert clean_res.report.summary.status == "pass"
        assert clean_res.report.summary.errors == 0
    assert not session_clean.directory.exists()


def test_download_requires_both_packaged_digests(monkeypatch):
    target = cli_bridge.resolve_platform_target()
    pins = {}
    manifest = {"aliases": {"v1": "v1.0.0"}, "releases": {"v1.0.0": {target.triple: pins}}}
    monkeypatch.setattr(cli_bridge, "load_release_manifest", lambda: manifest)
    assert not cli_bridge.download_available()
    pins["sha256"] = "a" * 64
    assert not cli_bridge.download_available()
    pins["binary_sha256"] = "b" * 64
    assert cli_bridge.download_available()
    pins["sha256"] = "invalid"
    assert not cli_bridge.download_available()
