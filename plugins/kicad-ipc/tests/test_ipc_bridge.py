"""Tests for `ipc_bridge.py`: KiCad 10 `get_items_by_id`, KiCad 9 fallback, and marker gating."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from kipy.board import Board
from kipy.proto.common.types import DocumentSpecifier, KIID

from boardproof_kicad.cli_bridge import DiagnosticItem, LocationInfo
from boardproof_kicad.ipc_bridge import (
    BOARDPROOF_MARKER_PREFIX,
    IPC_DISABLED_MESSAGE,
    IpcDisabledError,
    KicadIpcBridge,
    MarkerUnsupportedError,
    NoActiveBoardError,
    ServerVersion,
    infer_candidate_object_types,
)


class MockKOT:
    KOT_PCB_FOOTPRINT = 1
    KOT_PCB_PAD = 2
    KOT_PCB_TRACE = 3
    KOT_PCB_ARC = 4
    KOT_PCB_VIA = 5
    KOT_PCB_ZONE = 6
    KOT_PCB_SHAPE = 7
    KOT_PCB_TEXT = 8
    KOT_PCB_TEXTBOX = 9
    KOT_PCB_MARKER = 10


@dataclass
class MockBoardItem:
    uuid: str
    item_type: int
    reference: str = ""
    message: str = ""

    @property
    def id(self) -> SimpleNamespace:
        return SimpleNamespace(value=self.uuid)

    @property
    def reference_field(self) -> SimpleNamespace:
        return SimpleNamespace(text=SimpleNamespace(value=self.reference))


class MockKiCad10Board:
    def __init__(self, items: list[MockBoardItem], board_path: Path) -> None:
        self._items = items
        self.document = SimpleNamespace(
            board_filename=board_path.name,
            project=SimpleNamespace(path=str(board_path.parent)),
        )
        self.selected: list[Any] = []
        self.by_id_calls: list[list[str]] = []
        self.get_items_calls: list[Any] = []
        self.centered_to: tuple[int, int] | None = None
        self.saved = False
        self._modified = False
        self.created_items: list[Any] = []

    def is_modified(self) -> bool:
        return self._modified

    def save(self) -> None:
        self.saved = True
        self._modified = False

    def get_items_by_id(self, ids: list[KIID]) -> list[MockBoardItem]:
        assert all(isinstance(item, KIID) for item in ids)
        self.by_id_calls.append([item.value for item in ids])
        wanted = {item.value.lower() for item in ids}
        return [item for item in self._items if item.uuid.lower() in wanted]

    def get_items(self, types: Any = None) -> list[MockBoardItem]:
        self.get_items_calls.append(types)
        if not types:
            return list(self._items)
        return [item for item in self._items if item.item_type in types]

    def get_footprints(self) -> list[MockBoardItem]:
        return [item for item in self._items if item.item_type == MockKOT.KOT_PCB_FOOTPRINT]

    def clear_selection(self) -> None:
        self.selected.clear()

    def add_to_selection(self, items: list[Any]) -> None:
        self.selected.extend(items)

    def get_selection(self) -> list[Any]:
        return list(self.selected)

    def pan_to(self, x_nm: int, y_nm: int) -> None:
        self.centered_to = (x_nm, y_nm)


class MockKiCad9Board:
    """KiCad 9 board deliberately WITHOUT `get_items_by_id`."""

    def __init__(self, items: list[MockBoardItem], board_path: Path, live_sexpr: str = "") -> None:
        self._items = items
        self._live_sexpr = live_sexpr
        self.name = board_path.name
        self._project_dir = str(board_path.parent)
        self.selected: list[Any] = []
        self.get_items_calls: list[Any] = []
        self.created_items: list[Any] = []

    def get_project(self) -> SimpleNamespace:
        return SimpleNamespace(path=self._project_dir)

    def get_as_string(self) -> str:
        return self._live_sexpr

    def get_items(self, types: Any = None) -> list[MockBoardItem]:
        self.get_items_calls.append(types)
        if not types:
            return list(self._items)
        return [item for item in self._items if item.item_type in types]

    def clear_selection(self) -> None:
        self.selected.clear()

    def add_to_selection(self, items: list[Any]) -> None:
        self.selected.extend(items)

    def get_selection(self) -> list[Any]:
        return list(self.selected)


class MockMarkerCapableBoard(MockKiCad10Board):
    """Future KiCad server exposing explicit `PCB_MARKER` creation & removal."""

    supports_marker_creation = True

    def __init__(self, items: list[MockBoardItem], board_path: Path) -> None:
        super().__init__(items, board_path)
        self.markers: list[MockBoardItem] = [
            MockBoardItem("m-native", MockKOT.KOT_PCB_MARKER, message="DRC: Clearance violation"),
            MockBoardItem(
                "m-bp-old",
                MockKOT.KOT_PCB_MARKER,
                message=f"{BOARDPROOF_MARKER_PREFIX}DFM-001] Stale trace width marker",
            ),
        ]

    def create_items(self, items: list[Any]) -> None:
        for idx, item in enumerate(items):
            if isinstance(item, dict):
                self.markers.append(
                    MockBoardItem(
                        f"m-new-{idx}",
                        MockKOT.KOT_PCB_MARKER,
                        message=item["message"],
                    )
                )
            else:
                self.markers.append(item)

    def get_markers(self) -> list[MockBoardItem]:
        return list(self.markers)

    def remove_items(self, items: list[Any]) -> None:
        ids = {m.uuid for m in items}
        self.markers = [m for m in self.markers if m.uuid not in ids]


def _make_diag(
    *,
    rule_id: str = "RP-001",
    engine: str = "rp",
    file: str = "demo/board.kicad_pcb",
    scope: str = "F.Cu",
    x_mm: float | None = 12.5,
    y_mm: float | None = 8.0,
    uuids: tuple[str, ...] = ("uuid-track-1",),
    refs: tuple[str, ...] = (),
) -> DiagnosticItem:
    return DiagnosticItem(
        fingerprint="1234567890abcdef",
        rule_id=rule_id,
        subtype="trace_cut",
        engine=engine,
        severity="error",
        confidence="exact",
        title="Sample finding title",
        message="Detailed engineering explanation.",
        remediation="Fix the issue.",
        location=LocationInfo(file=file, line=42, scope=scope, x_mm=x_mm, y_mm=y_mm),
        kicad_uuids=uuids,
        refs=refs,
    )


def test_connect_maps_ipc_disabled_and_no_active_board() -> None:
    with pytest.raises(IpcDisabledError, match=IPC_DISABLED_MESSAGE):
        KicadIpcBridge.connect(kicad_factory=lambda: (_ for _ in ()).throw(ConnectionError("no socket")))

    class _EmptyKiCad:
        def get_version(self) -> SimpleNamespace:
            return SimpleNamespace(major=10, minor=0, patch=8)

        def get_board(self) -> None:
            return None

    with pytest.raises(NoActiveBoardError):
        KicadIpcBridge.connect(kicad_factory=_EmptyKiCad)


def test_kicad10_uses_get_items_by_id_and_centers_viewport(tmp_path: Path) -> None:
    board_path = tmp_path / "demo.kicad_pcb"
    board_path.write_text("(kicad_pcb)", encoding="utf-8")
    track = MockBoardItem("uuid-track-1", MockKOT.KOT_PCB_TRACE)
    other = MockBoardItem("uuid-track-2", MockKOT.KOT_PCB_TRACE)
    board = MockKiCad10Board([track, other], board_path)
    kicad = SimpleNamespace(get_version=lambda: SimpleNamespace(major=10, minor=0, patch=8))

    bridge = KicadIpcBridge(
        kicad, board, server_version=ServerVersion(10, 0, 8), kot_enum=MockKOT
    )
    assert bridge.supports_get_items_by_id is True
    assert bridge.get_board_path() == board_path

    res = bridge.highlight_diagnostic(_make_diag(uuids=("uuid-track-1",)))
    assert res.status == "selected"
    assert res.lookup_mode == "kicad10_by_id"
    assert res.selected_count == 1
    assert res.viewport_centered is True
    assert board.by_id_calls == [["uuid-track-1"]]
    assert board.get_items_calls == []
    assert board.selected == [track]
    assert board.centered_to == (12_500_000, 8_000_000)


@pytest.mark.parametrize("wrong_ids", [[], ["other"], ["a"], ["a", "b", "other"]])
def test_highlight_requires_confirmed_live_uuids(tmp_path, wrong_ids):
    items = [MockBoardItem(uid, MockKOT.KOT_PCB_TRACE) for uid in ("a", "b", "other")]
    board = MockKiCad10Board(items, tmp_path / "demo.kicad_pcb")
    board.get_selection = lambda: [item for item in items if item.uuid in wrong_ids]
    bridge = KicadIpcBridge(object(), board, server_version=ServerVersion(10, 0, 8), kot_enum=MockKOT)
    result = bridge.highlight_diagnostic(_make_diag(uuids=("a", "b")))
    assert result.status == "error"
    assert result.selected_count == len(set(wrong_ids) & {"a", "b"})
    assert not result.viewport_centered


def test_kicad9_falls_back_to_scoped_get_items_and_client_uuid_filter(tmp_path: Path) -> None:
    board_path = tmp_path / "demo.kicad_pcb"
    board_path.write_text("(kicad_pcb (version 20241229))\n", encoding="utf-8")
    pad = MockBoardItem("uuid-pad-7", MockKOT.KOT_PCB_PAD)
    other_pad = MockBoardItem("uuid-pad-9", MockKOT.KOT_PCB_PAD)
    unrelated_trace = MockBoardItem("uuid-trace-1", MockKOT.KOT_PCB_TRACE)
    board = MockKiCad9Board(
        [pad, other_pad, unrelated_trace],
        board_path,
        live_sexpr="(kicad_pcb (version 20241229))\r\n",
    )
    kicad = SimpleNamespace(get_version=lambda: SimpleNamespace(major=9, minor=0, patch=0))

    bridge = KicadIpcBridge(
        kicad, board, server_version=ServerVersion(9, 0, 0), kot_enum=MockKOT
    )
    assert bridge.supports_get_items_by_id is False
    # Identical content modulo CRLF -> NOT marked as unsaved!
    assert bridge.has_unsaved_changes(board_path) is False

    # Re-serialization alone can differ from disk. Never silently suppress the prompt.
    saved = board_path.read_bytes()
    board._live_sexpr = "(kicad_pcb\n  (version 20241229))\n"
    assert bridge.has_unsaved_changes(board_path) is True
    assert board_path.read_bytes() == saved

    # Mutate live S-expr -> unsaved changes detected!
    board._live_sexpr = "(kicad_pcb (version 20241229) (segment ...))\n"
    assert bridge.has_unsaved_changes(board_path) is True

    diag = _make_diag(rule_id="DFM-004", engine="dfm", uuids=("uuid-pad-7",))
    res = bridge.highlight_diagnostic(diag)
    assert res.status == "selected"
    assert res.lookup_mode == "kicad9_get_items"
    assert res.selected_count == 1
    assert board.selected == [pad]
    # Verify scoped types for DFM-004 did not request unrelated silkscreen/text types
    assert board.get_items_calls == [infer_candidate_object_types(diag, MockKOT)]
    assert MockKOT.KOT_PCB_PAD in board.get_items_calls[0]
    assert MockKOT.KOT_PCB_TEXT not in board.get_items_calls[0]


def test_reference_designator_fallback_highlights_ee_findings_without_uuids(tmp_path: Path) -> None:
    board_path = tmp_path / "demo.kicad_pcb"
    board_path.write_text("(kicad_pcb)", encoding="utf-8")
    u1 = MockBoardItem("fp-u1", MockKOT.KOT_PCB_FOOTPRINT, reference="U1")
    c3 = MockBoardItem("fp-c3", MockKOT.KOT_PCB_FOOTPRINT, reference="C3")
    r1 = MockBoardItem("fp-r1", MockKOT.KOT_PCB_FOOTPRINT, reference="R1")
    board = MockKiCad10Board([u1, c3, r1], board_path)
    bridge = KicadIpcBridge(
        SimpleNamespace(), board, server_version=ServerVersion(10, 0, 0), kot_enum=MockKOT
    )

    ee_diag = _make_diag(
        rule_id="EE-002",
        engine="ee",
        file="demo/board.kicad_pcb",
        uuids=(),
        refs=("U1", "C3"),
    )
    res = bridge.highlight_diagnostic(ee_diag)
    assert res.status == "selected"
    assert res.lookup_mode == "ref_fallback"
    assert res.selected_count == 2
    assert board.selected == [u1, c3]


def test_schematic_only_finding_returns_graceful_guidance_without_touching_selection(
    tmp_path: Path,
) -> None:
    board_path = tmp_path / "demo.kicad_pcb"
    board_path.write_text("(kicad_pcb)", encoding="utf-8")
    j1 = MockBoardItem("fp-j1", MockKOT.KOT_PCB_FOOTPRINT, reference="J1")
    board = MockKiCad10Board([j1], board_path)
    previous = MockBoardItem("track", MockKOT.KOT_PCB_TRACE)
    board.selected = [previous]
    bridge = KicadIpcBridge(
        SimpleNamespace(), board, server_version=ServerVersion(10, 0, 0), kot_enum=MockKOT
    )

    sch_diag = _make_diag(
        rule_id="EE-005",
        engine="ee",
        file="demo/power.kicad_sch",
        scope="/Power",
        x_mm=None,
        y_mm=None,
        uuids=(),
        refs=("J1", "R3"),
    )
    res = bridge.highlight_diagnostic(sch_diag)
    assert board.selected == [previous]
    assert res.status == "schematic_only"
    assert res.schematic_only is True
    assert res.selected_count == 0
    assert "/Power" in res.message
    assert "J1, R3" in res.message


def test_marker_capability_gating_on_kicad9_10_vs_capable_server(tmp_path: Path) -> None:
    board_path = tmp_path / "demo.kicad_pcb"
    board_path.write_text("(kicad_pcb)", encoding="utf-8")

    # 1. KiCad 9.0.0 and KiCad 10.0.0 default servers MUST disable marker controls without dirtying board
    for ver in (ServerVersion(9, 0, 0), ServerVersion(10, 0, 0)):
        board = MockKiCad10Board([], board_path)
        bridge = KicadIpcBridge(SimpleNamespace(), board, server_version=ver, kot_enum=MockKOT)
        cap = bridge.marker_capability
        assert cap.supported is False
        assert "PCB_MARKER" in cap.reason
        assert board.created_items == []
        with pytest.raises(MarkerUnsupportedError):
            bridge.place_markers([_make_diag()])
        with pytest.raises(MarkerUnsupportedError):
            bridge.clear_boardproof_markers()

    # 2. Server with demonstrated PCB_MARKER support places tagged markers and clears ONLY BoardProof markers
    capable_board = MockMarkerCapableBoard([], board_path)
    capable_bridge = KicadIpcBridge(
        SimpleNamespace(),
        capable_board,
        server_version=ServerVersion(10, 2, 0),
        kot_enum=MockKOT,
    )
    assert capable_bridge.marker_capability.supported is True

    pcb_diag = _make_diag(rule_id="RP-001", x_mm=5.0, y_mm=6.0)
    sch_diag = _make_diag(
        rule_id="EE-003", file="demo/sch.kicad_sch", x_mm=None, y_mm=None, uuids=()
    )
    placed = capable_bridge.place_markers([pcb_diag, sch_diag])
    assert placed == 1
    assert any(m.message.startswith("[BoardProof RP-001]") for m in capable_board.markers)

    # Clear removes ONLY `[BoardProof ...]` markers (old + newly placed = 2) and preserves native DRC marker!
    removed = capable_bridge.clear_boardproof_markers()
    assert removed == 2
    assert len(capable_board.markers) == 1
    assert capable_board.markers[0].uuid == "m-native"
    assert capable_board.markers[0].message == "DRC: Clearance violation"


def test_real_kipy_serializes_uuid_lookup_and_refreshes_document(tmp_path: Path) -> None:
    requests = []

    class Transport:
        def send(self, command, response):
            requests.append(command)
            return response()

    doc = DocumentSpecifier(board_filename="new.kicad_pcb")
    doc.project.path = str(tmp_path)
    board = Board(Transport(), doc)
    bridge = KicadIpcBridge(SimpleNamespace(get_board=lambda: board), object(),
                            server_version=ServerVersion(10, 0, 8))
    assert bridge.refresh_board() == tmp_path / "new.kicad_pcb"
    uuid = "01234567-89ab-cdef-0123-456789abcdef"
    result = bridge.highlight_diagnostic(_make_diag(uuids=(uuid,)))
    assert result.lookup_mode == "kicad10_by_id"
    assert [request.DESCRIPTOR.name for request in requests] == ["GetItemsById"]
    assert [item.value for item in requests[0].items] == [uuid]
