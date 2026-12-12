"""Tests for `ui.py` (`ResultsController`) and `main.py` orchestration workflows."""

from __future__ import annotations

import json
import tomllib
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from boardproof_kicad import main as plugin_main
from boardproof_kicad.cli_bridge import (
    CheckExecutionResult,
    REPORT_SCHEMA_V1,
    TempReportSession,
    parse_report_v1,
)
from boardproof_kicad.ipc_bridge import (
    HighlightResult,
    IpcDisabledError,
    KicadIpcBridge,
    KicadIpcError,
    ServerVersion,
)
from boardproof_kicad.ui import ResultsController, format_summary_strip


def _multi_engine_report_json() -> str:
    payload = {
        "schema": REPORT_SCHEMA_V1,
        "tool": {"name": "boardproof", "version": "0.1.0", "edition": "free-foss", "license": "Apache-2.0"},
        "project": {
            "entry": "demo/board.kicad_pcb",
            "kicad_version_detected": "10",
            "variant": "rev_b",
            "copper_layers": 2,
            "fab_profiles": ["jlcpcb-2l-1oz"],
            "stackup_inferred": False,
            "unfilled_zones": ["GND@B.Cu"],
            "stale_zones": [],
            "zone_fills_cached_unverified": False,
        },
        "summary": {
            "status": "fail",
            "errors": 2,
            "warnings": 1,
            "info": 0,
            "waived": 1,
            "by_engine": {
                "ee": {"errors": 1, "warnings": 0, "info": 0},
                "dfm": {"errors": 0, "warnings": 1, "info": 0},
                "rp": {"errors": 1, "warnings": 0, "info": 0},
                "thm": {"errors": 0, "warnings": 0, "info": 0},
            },
        },
        "diagnostics": [
            {
                "fingerprint": "aaaa1111bbbb2222",
                "rule_id": "RP-001",
                "subtype": "trace_cut",
                "engine": "rp",
                "severity": "error",
                "confidence": "exact",
                "title": "USB trace crosses B.Cu split",
                "message": "USB_DP crosses split.",
                "remediation": "Bridge ground pour.",
                "location": {"file": "demo/board.kicad_pcb", "line": 100, "scope": "F.Cu", "x_mm": 10.0, "y_mm": 5.0},
                "related_locations": [],
                "overlay_geometry": [],
                "kicad_uuids": ["uuid-1"],
                "metrics": {"gap_length_mm": 2.1},
                "refs": ["U1"],
                "nets": ["USB_DP"],
                "waiver": None,
            },
            {
                "fingerprint": "cccc3333dddd4444",
                "rule_id": "EE-005",
                "subtype": "missing_pullup",
                "engine": "ee",
                "severity": "error",
                "confidence": "high",
                "title": "I2C SDA missing pull-up",
                "message": "SDA has no pull-up resistor.",
                "remediation": "Add 4.7k pull-up to 3V3.",
                "location": {"file": "demo/sensors.kicad_sch", "line": 55, "scope": "/Sensors", "x_mm": None, "y_mm": None},
                "related_locations": [],
                "overlay_geometry": [],
                "kicad_uuids": [],
                "metrics": {},
                "refs": ["U2"],
                "nets": ["I2C_SDA"],
                "waiver": None,
            },
            {
                "fingerprint": "eeee5555ffff6666",
                "rule_id": "DFM-008",
                "subtype": "silkscreen_over_pad",
                "engine": "dfm",
                "severity": "warning",
                "confidence": "exact",
                "title": "Silkscreen overlaps pad",
                "message": "R4 label overlaps exposed pad.",
                "remediation": "Move silkscreen text away from pad.",
                "location": {"file": "demo/board.kicad_pcb", "line": 310, "scope": "F.SilkS", "x_mm": 2.0, "y_mm": 3.0},
                "related_locations": [],
                "overlay_geometry": [],
                "kicad_uuids": ["uuid-2"],
                "metrics": {},
                "refs": ["R4"],
                "nets": [],
                "waiver": None,
            },
        ],
        "waived_diagnostics": [
            {
                "fingerprint": "9999888877776666",
                "rule_id": "DFM-011",
                "subtype": "via_in_pad",
                "engine": "dfm",
                "severity": "warning",
                "confidence": "exact",
                "title": "Via in pad",
                "message": "Thermal via under U1.",
                "remediation": "Tent or offset via.",
                "location": {"file": "demo/board.kicad_pcb", "line": 400, "scope": "F.Cu", "x_mm": 15.0, "y_mm": 15.0},
                "related_locations": [],
                "overlay_geometry": [],
                "kicad_uuids": ["uuid-3"],
                "metrics": {},
                "refs": ["U1"],
                "nets": ["GND"],
                "waiver": {"source": "config_file", "reason": "Intentional thermal via."},
            }
        ],
        "disclaimer": "Disclaimer.",
    }
    return json.dumps(payload)


def test_controller_filtering_grouping_selection_waivers_and_cleanup(tmp_path: Path) -> None:
    report = parse_report_v1(_multi_engine_report_json())
    captured_profiles: list[str | None] = []

    def _fake_runner(
        binary: Path,
        board: Path,
        *,
        html_out: Path | None = None,
        fab_profile: str | None = None,
        **_kw: Any,
    ) -> CheckExecutionResult:
        captured_profiles.append(fab_profile)
        assert html_out is not None
        html_out.write_text("<!DOCTYPE html><html></html>", encoding="utf-8")
        return CheckExecutionResult(
            report=report,
            exit_code=1,
            html_report_path=html_out,
            command=(str(binary), "check", str(board)),
        )

    class _StubBridge(KicadIpcBridge):
        def __init__(self) -> None:
            super().__init__(
                SimpleNamespace(),
                SimpleNamespace(),
                server_version=ServerVersion(10, 0, 0),
            )
            self.highlighted: list[str] = []

        def refresh_board(self) -> Path:
            return tmp_path / "board.kicad_pcb"

        def has_unsaved_changes(self, path: Path) -> bool:
            return False

        def highlight_diagnostic(self, diagnostic: Any) -> HighlightResult:
            self.highlighted.append(diagnostic.rule_id)
            if diagnostic.is_schematic_only:
                return HighlightResult(
                    status="schematic_only",
                    selected_count=0,
                    lookup_mode="none",
                    schematic_only=True,
                    message="Schematic-only finding.",
                )
            return HighlightResult(
                status="selected",
                selected_count=1,
                lookup_mode="kicad10_by_id",
                message=f"Selected {diagnostic.rule_id}",
            )

    bridge = _StubBridge()
    session = TempReportSession()
    ctrl = ResultsController(
        binary_path=tmp_path / "boardproof",
        board_path=tmp_path / "board.kicad_pcb",
        bridge=bridge,
        temp_session=session,
        check_runner=_fake_runner,
    )

    # Marker controls strictly disabled on KiCad 10.0.0 server
    assert ctrl.marker_capability().supported is False

    # Initial run
    ctrl.run_check()
    assert captured_profiles == [None]
    assert "FAIL" in format_summary_strip(report)
    assert "1 unfilled" in format_summary_strip(report)

    # Grouping order: ee, dfm, rp
    groups = [eng for eng, _ in ctrl.grouped_diagnostics()]
    assert groups == ["ee", "dfm", "rp"]

    # Engine filter
    ctrl.engine_filter = "ee"
    assert [d.rule_id for d in ctrl.filtered_diagnostics()] == ["EE-005"]

    # Severity filter (active vs waived)
    ctrl.engine_filter = "all"
    ctrl.severity_filter = "waived"
    assert [d.rule_id for d in ctrl.filtered_diagnostics()] == ["DFM-011"]

    ctrl.severity_filter = "error"
    assert {d.rule_id for d in ctrl.filtered_diagnostics()} == {"RP-001", "EE-005"}

    # Search filter
    ctrl.severity_filter = "all"
    ctrl.search_query = "i2c_sda"
    assert [d.rule_id for d in ctrl.filtered_diagnostics()] == ["EE-005"]

    # Selection & details formatting
    ctrl.search_query = ""
    sch_diag = next(d for d in report.diagnostics if d.rule_id == "EE-005")
    hl, details = ctrl.select_diagnostic(sch_diag)
    assert hl is not None and hl.schematic_only is True
    assert "Schematic-only finding" in details
    assert "/Sensors" in details

    # Waiver snippet includes non-default variant and parses via tomllib
    pcb_diag = next(d for d in report.diagnostics if d.rule_id == "RP-001")
    snippet = ctrl.waiver_snippet_for(pcb_diag)
    parsed = tomllib.loads(snippet)
    assert parsed["waivers"][0]["rule"] == "RP-001"
    assert parsed["waivers"][0]["variants"] == ["rev_b"]

    # Re-run with fab profile override
    ctrl.run_check(fab_profile="eurocircuits-2l-class6")
    assert captured_profiles[-1] == "eurocircuits-2l-class6"

    # Open HTML report emits file:// URI
    opened: list[str] = []
    ctrl.open_html_report(opener=opened.append)
    assert len(opened) == 1 and opened[0].startswith("file://")

    # Cleanup removes private temp directory
    assert session.directory.exists()
    ctrl.close()
    assert not session.directory.exists()


def test_main_handles_ipc_disabled_unsaved_board_and_first_run_cancel(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    dialogs: list[tuple[str, str, bool]] = []
    monkeypatch.setattr(
        plugin_main,
        "show_message_dialog",
        lambda title, msg, is_error=False: dialogs.append((title, msg, is_error)),
    )

    # 1. IPC disabled -> shows exact preferences guidance and exits 2
    monkeypatch.setattr(
        plugin_main.KicadIpcBridge,
        "connect",
        classmethod(lambda cls: (_ for _ in ()).throw(IpcDisabledError("Enable KiCad IPC API in Preferences → Plugins → Enable KiCad API"))),
    )
    assert plugin_main.main([]) == 2
    assert "Preferences → Plugins → Enable KiCad API" in dialogs[-1][1]

    # Cancel at the board prompt or during CLI setup without saving.
    board_file = tmp_path / "demo.kicad_pcb"
    board_file.write_text("(kicad_pcb)", encoding="utf-8")

    class _FakeBridge:
        def __init__(self) -> None:
            self.saved = False

        def get_board_path(self) -> Path:
            return board_file

        refresh_board = get_board_path

        def has_unsaved_changes(self, _path: Path) -> bool:
            return True

        def save_board(self) -> None:
            self.saved = True

    fake_bridge = _FakeBridge()
    monkeypatch.setattr(plugin_main.KicadIpcBridge, "connect", classmethod(lambda cls: fake_bridge))
    monkeypatch.setattr("boardproof_kicad.ui.prompt_save_unsaved_board", lambda _name: "cancel")
    assert plugin_main.main(["--binary", str(tmp_path / "unused")]) == 0
    assert not fake_bridge.saved

    first_run_called = []
    monkeypatch.setattr(plugin_main, "discover_binary", lambda **_kw: None)
    monkeypatch.setattr(
        plugin_main,
        "run_first_run_binary_dialog",
        lambda settings: (first_run_called.append(True), None)[1],
    )
    assert plugin_main.main([]) == 0
    assert not fake_bridge.saved
    assert first_run_called == [True]


def test_first_run_keeps_report_alive_through_results_and_cleans_up(tmp_path, monkeypatch):
    board = tmp_path / "board.kicad_pcb"
    binary = tmp_path / "boardproof"
    events = []
    reports = []

    def setup(settings):
        events.append("consent")
        return binary

    def runner(path, source, *, html_out, **kwargs):
        assert (path, source) == (binary, board.resolve())
        events.append("check")
        html_out.write_text("report")
        reports.append(html_out)
        return CheckExecutionResult(parse_report_v1(_multi_engine_report_json()), 1, html_out, ())

    def show(controller):
        events.append("results")
        assert controller.report and controller.html_report_path.read_text() == "report"
        return "wx"

    monkeypatch.setattr(plugin_main, "discover_binary", lambda **kwargs: None)
    monkeypatch.setattr(plugin_main, "run_first_run_binary_dialog", setup)
    monkeypatch.setattr(plugin_main, "ResultsController",
                        lambda **kwargs: ResultsController(check_runner=runner, **kwargs))
    monkeypatch.setattr(plugin_main, "launch_results_ui", show)
    assert plugin_main.main(["--board", str(board)]) == 0
    assert events == ["consent", "check", "results"]
    assert not reports[0].parent.exists()


def test_rerun_refreshes_document_prompts_and_honors_save_as(tmp_path, monkeypatch):
    original = tmp_path / "first.kicad_pcb"
    changed = tmp_path / "second.kicad_pcb"
    renamed = tmp_path / "renamed.kicad_pcb"
    live = SimpleNamespace(path=original, modified=False)
    live.save = lambda: setattr(live, "path", renamed)
    bridge = KicadIpcBridge(SimpleNamespace(get_board=lambda: live), live)
    prompts, runs = [], []
    answers = iter(["cancel", "disk", "save"])

    def prompt(name):
        prompts.append(name)
        return next(answers)

    def runner(binary, board, **kwargs):
        runs.append(board)
        return CheckExecutionResult(parse_report_v1(_multi_engine_report_json()), 1,
                                    kwargs["html_out"], (str(binary), "check", str(board)))

    monkeypatch.setattr("boardproof_kicad.ui.prompt_save_unsaved_board", prompt)
    with TempReportSession() as session:
        ctrl = ResultsController(tmp_path / "cli", original, bridge=bridge,
                                 check_runner=runner, temp_session=session)
        initial = ctrl.run_check()
        live.path, live.modified = changed, True
        assert ctrl.run_check(manufacturer="JLCPCB") is None
        assert runs == [original]
        assert ctrl.current_result is initial and ctrl.board_path == original
        assert ctrl.selected_fab() == "Project settings"
        highlight, details = ctrl.select_diagnostic(initial.report.diagnostics[0])
        assert highlight.status == "error" and "active board changed" in details
        ctrl.run_check()
        assert ctrl.board_path == changed
        ctrl.run_check()
        assert ctrl.board_path == renamed
        assert prompts == [changed.name] * 3
        assert runs == [original, changed, renamed]


def test_manufacturer_selection_and_incomplete_coverage_with_real_cli(boardproof_binary: Path):
    root = Path(__file__).resolve().parents[3]
    board = root / "tests/fixtures/dfm/jlcpcb_4l/board.kicad_pcb"
    with TempReportSession() as session:
        ctrl = ResultsController(boardproof_binary, board, temp_session=session)
        default = ctrl.run_check()
        assert "--fab" not in default.command and "--silkscreen" not in default.command
        assert "[INCOMPLETE]" in format_summary_strip(default.report)
        assert "Choose a manufacturer" in format_summary_strip(default.report)
        standard = ctrl.run_check(manufacturer="JLCPCB")
        assert standard.report.project.fab_profiles == ("jlcpcb-4l-1oz",)
        assert "--fab-profile" not in standard.command
        assert ctrl.selected_silkscreen() == "Standard"
        assert sum(d.rule_id == "DFM-008" for d in standard.report.diagnostics) == 2
        precise = ctrl.run_check(manufacturer="JLCPCB", process="High precision")
        assert precise.report.project.silkscreen == "high-precision"
        assert not any(d.rule_id == "DFM-008" for d in precise.report.diagnostics)
        assert "high-precision" in format_summary_strip(precise.report)
        unsupported = ctrl.run_check(manufacturer="PCBWay")
        status = format_summary_strip(unsupported.report)
        assert "[INCOMPLETE]" in status and "DFM: partial" in status
        assert "No matching pcbway profile" in status
        assert "high-precision" not in unsupported.command
        project = ctrl.run_check(manufacturer="Project settings")
        assert "--fab" not in project.command and "--silkscreen" not in project.command


def test_switch_during_prompt_never_saves_or_checks_the_wrong_board(tmp_path, monkeypatch):
    first = tmp_path / "first.kicad_pcb"
    live = SimpleNamespace(path=first, modified=True, save=lambda: pytest.fail("unexpected save"))
    bridge = KicadIpcBridge(SimpleNamespace(get_board=lambda: live), live)

    def switch_before_save(name):
        live.path = tmp_path / "second.kicad_pcb"
        return "save"

    monkeypatch.setattr("boardproof_kicad.ui.prompt_save_unsaved_board", switch_before_save)
    with TempReportSession() as session:
        ctrl = ResultsController(tmp_path / "cli", first, bridge=bridge, temp_session=session,
                                 check_runner=lambda *a, **kw: pytest.fail("unexpected check"))
        with pytest.raises(KicadIpcError, match="active board changed"):
            ctrl.run_check()


def test_rerun_does_not_silently_check_disk_after_ipc_error():
    path = Path(__file__).resolve().parents[3] / "tests/fixtures/dfm/jlcpcb_4l/board.kicad_pcb"

    def interrupted():
        raise TimeoutError("IPC timed out")

    live = SimpleNamespace(path=path, get_as_string=interrupted)
    client = SimpleNamespace(get_board=lambda: live)
    bridge = KicadIpcBridge(client, live)
    with TempReportSession() as session:
        ctrl = ResultsController(Path("cli"), path, bridge=bridge, temp_session=session,
                                 check_runner=lambda *a, **kw: pytest.fail("unexpected check"))
        with pytest.raises(KicadIpcError, match="IPC timed out"):
            ctrl.run_check()
        client.get_board = lambda: None
        with pytest.raises(KicadIpcError, match="No PCB"):
            ctrl.run_check()
