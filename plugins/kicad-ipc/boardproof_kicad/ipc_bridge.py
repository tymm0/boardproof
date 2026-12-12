"""Version-aware KiCad 9/10 IPC API bridge (`kicad-python` / `kipy`).

Handles:
  - Connecting to a live KiCad 9 or KiCad 10 PCB Editor session via NNG/Protobuf IPC.
  - Detecting unsaved in-memory board modifications and optionally saving before check.
  - Live canvas click-to-highlight using KiCad 10+ `board.get_items_by_id(...)` OR the
    KiCad 9 fallback via scoped `board.get_items(types=...)` client-side UUID filtering,
    plus footprint reference-designator fallback for findings without item UUIDs.
  - Capability-gated `PCB_MARKER` overlays: markers are strictly hidden/disabled when
    the connected KiCad IPC server does not support `PCB_MARKER` creation (such as
    KiCad 9.0.0 and 10.0.0), and cleanup removes ONLY `[BoardProof ...]` markers.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Iterable, Sequence

from .cli_bridge import DiagnosticItem

IPC_DISABLED_MESSAGE = "Enable KiCad IPC API in Preferences → Plugins → Enable KiCad API"
BOARDPROOF_MARKER_PREFIX = "[BoardProof "
_SEMVER_RE = re.compile(r"(\d+)\.(\d+)(?:\.(\d+))?")


# ---------------------------------------------------------------------------
# Exceptions
# ---------------------------------------------------------------------------


class KicadIpcError(RuntimeError):
    """Base error for KiCad IPC communication failures."""


class IpcDependencyError(KicadIpcError):
    """Raised when `kicad-python` (`kipy`) is not installed in the Python environment."""


class IpcDisabledError(KicadIpcError):
    """Raised when the KiCad IPC socket is unreachable or disabled in preferences."""


class NoActiveBoardError(KicadIpcError):
    """Raised when no PCB document is currently open in KiCad PCB Editor."""


class MarkerUnsupportedError(KicadIpcError):
    """Raised when marker operations are attempted on a server lacking `PCB_MARKER` support."""


# ---------------------------------------------------------------------------
# Structured Results
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class ServerVersion:
    """Parsed KiCad IPC server version."""

    major: int
    minor: int
    patch: int = 0
    raw: str = ""

    @property
    def as_tuple(self) -> tuple[int, int, int]:
        return (self.major, self.minor, self.patch)

    def __str__(self) -> str:
        return self.raw or f"{self.major}.{self.minor}.{self.patch}"


@dataclass(frozen=True)
class MarkerCapability:
    """Demonstrated `PCB_MARKER` creation & cleanup support on the connected IPC server."""

    supported: bool
    reason: str


@dataclass(frozen=True)
class HighlightResult:
    """Outcome of cross-probing a diagnostic on the live KiCad PCB canvas."""

    status: str  # "selected" | "schematic_only" | "not_found" | "error"
    selected_count: int
    lookup_mode: str  # "kicad10_by_id" | "kicad9_get_items" | "ref_fallback" | "none"
    message: str
    schematic_only: bool = False
    viewport_centered: bool = False


# ---------------------------------------------------------------------------
# Version & KiCad Object Helpers
# ---------------------------------------------------------------------------


def parse_server_version(raw: Any) -> ServerVersion | None:
    """Normalize KiCad version objects (`KiCadVersion`, tuple, or string)."""
    if raw is None:
        return None
    if isinstance(raw, ServerVersion):
        return raw
    if hasattr(raw, "major") and hasattr(raw, "minor"):
        major = int(getattr(raw, "major", 0) or 0)
        minor = int(getattr(raw, "minor", 0) or 0)
        patch = int(getattr(raw, "patch", 0) or 0)
        full = str(getattr(raw, "full_version", "") or f"{major}.{minor}.{patch}")
        return ServerVersion(major=major, minor=minor, patch=patch, raw=full)
    if isinstance(raw, (tuple, list)) and len(raw) >= 2:
        major = int(raw[0])
        minor = int(raw[1])
        patch = int(raw[2]) if len(raw) >= 3 else 0
        return ServerVersion(major=major, minor=minor, patch=patch)
    match = _SEMVER_RE.search(str(raw))
    if match:
        return ServerVersion(
            major=int(match.group(1)),
            minor=int(match.group(2)),
            patch=int(match.group(3) or 0),
            raw=str(raw).strip(),
        )
    return None


def _load_kicad_object_type_enum() -> Any | None:
    """Try to import `KiCadObjectType` from `kicad-python` (`kipy`)."""
    for mod_path in (
        "kipy.proto.common.types",
        "kipy.proto.common.types.enums_pb2",
        "kipy.board_types",
    ):
        try:
            mod = __import__(mod_path, fromlist=["KiCadObjectType"])
            enum_cls = getattr(mod, "KiCadObjectType", None)
            if enum_cls is not None:
                return enum_cls
        except ImportError:
            continue
    return None


def _resolve_kot_members(kot_enum: Any, names: Sequence[str]) -> list[Any]:
    values: list[Any] = []
    for name in names:
        val = getattr(kot_enum, name, None)
        if val is not None and val not in values:
            values.append(val)
    return values


def infer_candidate_object_types(
    diagnostic: DiagnosticItem,
    kot_enum: Any,
) -> list[Any]:
    """Infer scoped `KiCadObjectType` values for KiCad 9 `board.get_items(types=...)`."""
    if kot_enum is None:
        return []

    rule = diagnostic.rule_id.upper()
    engine = diagnostic.engine.lower()
    subtype = diagnostic.subtype.lower()

    if engine == "rp" or rule.startswith("RP-"):
        names = [
            "KOT_PCB_TRACE",
            "KOT_PCB_ARC",
            "KOT_PCB_ZONE",
            "KOT_PCB_VIA",
            "KOT_PCB_PAD",
            "KOT_PCB_FOOTPRINT",
        ]
    elif rule in ("DFM-003", "DFM-004", "DFM-006", "DFM-011"):
        names = ["KOT_PCB_PAD", "KOT_PCB_VIA", "KOT_PCB_FOOTPRINT"]
    elif rule in ("DFM-007", "DFM-010"):
        names = ["KOT_PCB_PAD", "KOT_PCB_FOOTPRINT", "KOT_PCB_ZONE"]
    elif rule == "DFM-008":
        names = [
            "KOT_PCB_FOOTPRINT",
            "KOT_PCB_PAD",
            "KOT_PCB_TEXT",
            "KOT_PCB_TEXTBOX",
            "KOT_PCB_SHAPE",
        ]
    elif rule == "DFM-012":
        names = ["KOT_PCB_SHAPE", "KOT_PCB_FOOTPRINT"]
    elif engine == "thm" or rule.startswith("THM-"):
        if rule == "THM-004":
            names = ["KOT_PCB_VIA", "KOT_PCB_PAD", "KOT_PCB_TRACE"]
        else:
            names = ["KOT_PCB_TRACE", "KOT_PCB_ARC", "KOT_PCB_VIA", "KOT_PCB_PAD", "KOT_PCB_ZONE"]
    elif engine == "ee" or rule.startswith("EE-"):
        if "trace" in subtype or "length" in subtype or rule in ("EE-002", "EE-008"):
            names = ["KOT_PCB_FOOTPRINT", "KOT_PCB_PAD", "KOT_PCB_TRACE", "KOT_PCB_ARC", "KOT_PCB_VIA"]
        else:
            names = ["KOT_PCB_FOOTPRINT", "KOT_PCB_PAD"]
    else:
        names = [
            "KOT_PCB_FOOTPRINT",
            "KOT_PCB_PAD",
            "KOT_PCB_TRACE",
            "KOT_PCB_ARC",
            "KOT_PCB_VIA",
            "KOT_PCB_ZONE",
            "KOT_PCB_SHAPE",
        ]

    return _resolve_kot_members(kot_enum, names)


def extract_item_uuid(item: Any) -> str:
    """Extract normalized lowercase UUID string from a `kipy` board item."""
    item_id = getattr(item, "id", None)
    if item_id is not None:
        val = getattr(item_id, "value", None)
        if val is not None:
            return str(val).strip().lower()
        return str(item_id).strip().lower()
    uuid_attr = getattr(item, "uuid", None)
    if uuid_attr is not None:
        return str(uuid_attr).strip().lower()
    return ""


def extract_footprint_reference(footprint: Any) -> str:
    """Extract reference designator text (e.g. `U1`, `C12`) from a `kipy` footprint."""
    ref_field = getattr(footprint, "reference_field", None)
    if ref_field is not None:
        text_obj = getattr(ref_field, "text", None)
        if text_obj is not None:
            val = getattr(text_obj, "value", None)
            if val is not None:
                return str(val).strip()
            return str(text_obj).strip()
        if isinstance(ref_field, str):
            return ref_field.strip()
    ref_direct = getattr(footprint, "reference", None)
    if ref_direct is not None:
        return str(ref_direct).strip()
    return ""


def extract_marker_message(marker: Any) -> str:
    """Extract text description/message from a `PCB_MARKER` object."""
    for attr in ("message", "description", "text", "name"):
        val = getattr(marker, attr, None)
        if val is not None:
            inner = getattr(val, "value", val)
            if isinstance(inner, str):
                return inner
    return ""


def _build_marker_object(
    marker_cls: Any,
    rule_id: str,
    title: str,
    x_mm: float,
    y_mm: float,
) -> Any:
    """Instantiate a `PCB_MARKER` item tagged with `[BoardProof <RULE_ID>]`."""
    x_nm = int(round(x_mm * 1_000_000))
    y_nm = int(round(y_mm * 1_000_000))
    message = f"{BOARDPROOF_MARKER_PREFIX}{rule_id}] {title}"
    try:
        return marker_cls(message=message, x_nm=x_nm, y_nm=y_nm)
    except TypeError:
        marker = marker_cls()
        if hasattr(marker, "message"):
            marker.message = message
        elif hasattr(marker, "description"):
            marker.description = message
        if hasattr(marker, "position"):
            pos = marker.position
            if hasattr(pos, "x") and hasattr(pos, "y"):
                pos.x = x_nm
                pos.y = y_nm
        return marker


# ---------------------------------------------------------------------------
# KiCad IPC Bridge
# ---------------------------------------------------------------------------


class KicadIpcBridge:
    """Version-aware KiCad 9/10 PCB Editor IPC client wrapper."""

    def __init__(
        self,
        kicad_client: Any,
        board: Any,
        *,
        server_version: ServerVersion | None = None,
        kot_enum: Any | None = None,
        marker_cls: Any | None = None,
    ) -> None:
        self._kicad = kicad_client
        self._board = board
        self._server_version = server_version
        self._kot_enum = kot_enum if kot_enum is not None else _load_kicad_object_type_enum()
        self._marker_cls = marker_cls
        self._marker_capability: MarkerCapability | None = None

    @classmethod
    def connect(
        cls,
        *,
        kicad_factory: Callable[[], Any] | None = None,
        kot_enum: Any | None = None,
        marker_cls: Any | None = None,
    ) -> KicadIpcBridge:
        """Connect to the active KiCad 9/10 PCB Editor session."""
        if kicad_factory is None:
            try:
                from kipy import KiCad  # type: ignore[import-not-found]
            except ImportError as exc:
                raise IpcDependencyError(
                    "The `kicad-python` (`kipy`) package is not installed in this Python "
                    "environment. Install it via KiCad PCM or `pip install kicad-python`."
                ) from exc
            kicad_factory = KiCad

        try:
            kicad = kicad_factory()
        except Exception as exc:  # noqa: BLE001 - kipy raises diverse transport/NNG errors
            raise IpcDisabledError(f"{IPC_DISABLED_MESSAGE} ({exc})") from exc

        version: ServerVersion | None = None
        get_version = getattr(kicad, "get_version", None)
        if callable(get_version):
            try:
                version = parse_server_version(get_version())
            except Exception as exc:  # noqa: BLE001
                raise IpcDisabledError(f"{IPC_DISABLED_MESSAGE} ({exc})") from exc

        get_board = getattr(kicad, "get_board", None)
        if not callable(get_board):
            raise IpcDisabledError(IPC_DISABLED_MESSAGE)
        try:
            board = get_board()
        except Exception as exc:  # noqa: BLE001
            msg = str(exc).lower()
            if any(k in msg for k in ("socket", "connect", "ipc", "refused", "timeout", "ping")):
                raise IpcDisabledError(f"{IPC_DISABLED_MESSAGE} ({exc})") from exc
            raise NoActiveBoardError(
                f"No active PCB document found in KiCad PCB Editor: {exc}"
            ) from exc

        if board is None:
            raise NoActiveBoardError("No active PCB document is currently open in KiCad.")

        return cls(
            kicad,
            board,
            server_version=version,
            kot_enum=kot_enum,
            marker_cls=marker_cls,
        )

    @property
    def server_version(self) -> ServerVersion | None:
        return self._server_version

    @property
    def supports_get_items_by_id(self) -> bool:
        """True on KiCad 10+ when `board.get_items_by_id(...)` is available."""
        has_method = callable(getattr(self._board, "get_items_by_id", None))
        if not has_method:
            return False
        if self._server_version is not None and self._server_version.major < 10:
            return False
        return True

    @property
    def marker_capability(self) -> MarkerCapability:
        if self._marker_capability is None:
            self._marker_capability = self.probe_marker_capability()
        return self._marker_capability

    # ------------------------------------------------------------------
    # Board Path & Unsaved-Changes Handling
    # ------------------------------------------------------------------

    def refresh_board(self) -> Path:
        """Resolve the editor's current document again after edits or Save As."""
        try:
            board = self._kicad.get_board()
        except Exception as exc:
            raise NoActiveBoardError(f"Cannot refresh the active PCB: {exc}") from exc
        if board is None:
            raise NoActiveBoardError("No PCB is currently open in KiCad.")
        self._board = board
        self._marker_capability = None
        return self.get_board_path()

    def get_board_path(self) -> Path:
        """Resolve the on-disk `.kicad_pcb` path for the active PCB document."""
        doc = getattr(self._board, "document", None)
        board_filename = ""
        project_dir = ""

        if doc is not None:
            board_filename = str(getattr(doc, "board_filename", "") or "").strip()
            proj = getattr(doc, "project", None)
            if proj is not None:
                project_dir = str(getattr(proj, "path", "") or "").strip()

        if not project_dir:
            get_project = getattr(self._board, "get_project", None)
            if callable(get_project):
                try:
                    proj = get_project()
                    project_dir = str(getattr(proj, "path", "") or "").strip()
                except Exception:  # noqa: BLE001
                    project_dir = ""

        if not board_filename:
            for attr in ("path", "filename", "name"):
                val = getattr(self._board, attr, None)
                if isinstance(val, (str, Path)) and str(val).strip():
                    board_filename = str(val).strip()
                    break

        if not board_filename:
            raise NoActiveBoardError("Unable to determine the file path of the active PCB.")

        candidate = Path(board_filename)
        if candidate.is_absolute():
            return candidate
        if project_dir:
            return Path(project_dir) / candidate
        return candidate.resolve()

    def has_unsaved_changes(self, board_path: Path | None = None) -> bool:
        """Return True if the live PCB in KiCad has unsaved in-memory edits."""
        is_mod = getattr(self._board, "is_modified", None)
        if callable(is_mod):
            try:
                return bool(is_mod())
            except Exception:  # noqa: BLE001
                pass
        elif isinstance(is_mod, bool):
            return is_mod

        mod_prop = getattr(self._board, "modified", None)
        if isinstance(mod_prop, bool):
            return mod_prop

        path = board_path or self.get_board_path()
        if not path.is_file():
            return True

        get_as_string = getattr(self._board, "get_as_string", None)
        if callable(get_as_string):
            try:
                live_text = str(get_as_string())
                disk_text = path.read_text(encoding="utf-8", errors="replace")
                return (
                    live_text.replace("\r\n", "\n").strip()
                    != disk_text.replace("\r\n", "\n").strip()
                )
            except Exception as exc:
                raise KicadIpcError(
                    f"Could not verify the saved board against KiCad: {exc}"
                ) from exc

        raise KicadIpcError("KiCad cannot report whether the board has unsaved changes.")

    def save_board(self) -> None:
        """Ask KiCad to save the active board document to disk."""
        save_fn = getattr(self._board, "save", None)
        if not callable(save_fn):
            raise KicadIpcError(
                "The connected KiCad IPC client does not support `board.save()`. "
                "Please save the board manually in KiCad (Ctrl+S)."
            )
        try:
            save_fn()
        except Exception as exc:
            raise KicadIpcError(f"KiCad could not save the board: {exc}") from exc

    # ------------------------------------------------------------------
    # Live Canvas Cross-Probing (KiCad 10+ & KiCad 9 Fallback)
    # ------------------------------------------------------------------

    def _lookup_items_kicad10(self, uuids: Sequence[str]) -> list[Any]:
        get_by_id = getattr(self._board, "get_items_by_id", None)
        if not callable(get_by_id):
            return []
        from kipy.proto.common.types import KIID

        result = get_by_id([KIID(value=uuid) for uuid in uuids])
        return list(result) if result is not None else []

    def _lookup_items_kicad9(
        self,
        diagnostic: DiagnosticItem,
        uuids: Sequence[str],
    ) -> list[Any]:
        target_set = {u.strip().lower() for u in uuids if u and u.strip()}
        if not target_set:
            return []
        get_items = getattr(self._board, "get_items", None)
        if not callable(get_items):
            return []

        scoped_types = infer_candidate_object_types(diagnostic, self._kot_enum)
        if scoped_types:
            candidates = get_items(types=scoped_types)
        else:
            candidates = get_items()

        matched: list[Any] = []
        for item in candidates or ():
            if extract_item_uuid(item) in target_set:
                matched.append(item)
        return matched

    def _lookup_footprints_by_refs(self, refs: Sequence[str]) -> list[Any]:
        target_refs = {r.strip() for r in refs if r and r.strip()}
        if not target_refs:
            return []

        footprints: Iterable[Any] = ()
        get_fps = getattr(self._board, "get_footprints", None)
        if callable(get_fps):
            footprints = get_fps() or ()
        else:
            get_items = getattr(self._board, "get_items", None)
            if callable(get_items):
                fp_types = _resolve_kot_members(self._kot_enum, ["KOT_PCB_FOOTPRINT"])
                footprints = get_items(types=fp_types) if fp_types else get_items()

        matched: list[Any] = []
        for fp in footprints:
            if extract_footprint_reference(fp) in target_refs:
                matched.append(fp)
        return matched

    def _try_center_viewport(self, x_mm: float | None, y_mm: float | None) -> bool:
        """Best-effort viewport pan/center when supported by the connected KiCad API."""
        if x_mm is not None and y_mm is not None:
            x_nm = int(round(x_mm * 1_000_000))
            y_nm = int(round(y_mm * 1_000_000))
            for method_name in ("pan_to", "set_view_center", "center_on"):
                fn = getattr(self._board, method_name, None) or getattr(
                    self._kicad, method_name, None
                )
                if callable(fn):
                    try:
                        fn(x_nm, y_nm)
                        return True
                    except TypeError:
                        try:
                            fn((x_mm, y_mm))
                            return True
                        except Exception:  # noqa: BLE001
                            pass
                    except Exception:  # noqa: BLE001
                        pass

        for zoom_name in ("zoom_to_selection", "focus_selection"):
            fn = getattr(self._board, zoom_name, None) or getattr(self._kicad, zoom_name, None)
            if callable(fn):
                try:
                    fn()
                    return True
                except Exception:  # noqa: BLE001
                    pass
        return False

    def highlight_diagnostic(self, diagnostic: DiagnosticItem) -> HighlightResult:
        """Select and highlight the PCB items involved in `diagnostic` on the live canvas."""
        if diagnostic.is_schematic_only:
            refs_str = ", ".join(diagnostic.refs) or "(none)"
            sheet = diagnostic.location.scope or "/"
            return HighlightResult(
                status="schematic_only",
                selected_count=0,
                lookup_mode="none",
                schematic_only=True,
                message=(
                    f"Schematic-only finding on sheet {sheet} (refs: {refs_str}). "
                    "KiCad 9/10 IPC targets the PCB Editor; inspect details below or "
                    "open the offline HTML/SVG report."
                ),
            )

        matched: list[Any] = []
        lookup_mode = "none"

        # 1. UUID-based selection (KiCad 10+ direct lookup or KiCad 9 scoped get_items fallback)
        if diagnostic.kicad_uuids:
            if self.supports_get_items_by_id:
                try:
                    matched = self._lookup_items_kicad10(diagnostic.kicad_uuids)
                    lookup_mode = "kicad10_by_id"
                except Exception:  # noqa: BLE001 - graceful fallback if server rejects RPC
                    matched = self._lookup_items_kicad9(diagnostic, diagnostic.kicad_uuids)
                    lookup_mode = "kicad9_get_items"
            else:
                matched = self._lookup_items_kicad9(diagnostic, diagnostic.kicad_uuids)
                lookup_mode = "kicad9_get_items"

        # 2. Fallback to footprint reference designators (e.g. EE/THM rules without UUIDs)
        if not matched and diagnostic.refs:
            matched = self._lookup_footprints_by_refs(diagnostic.refs)
            if matched:
                lookup_mode = "ref_fallback"

        if not matched:
            return HighlightResult(
                status="not_found",
                selected_count=0,
                lookup_mode=lookup_mode,
                message=(
                    f"No matching PCB items found on the live board for {diagnostic.rule_id} "
                    f"at {diagnostic.location_display()}."
                ),
            )

        expected = {extract_item_uuid(item) for item in matched}
        if "" in expected:
            return HighlightResult("error", 0, lookup_mode, "Matched PCB item has no UUID.")
        try:
            self._board.clear_selection()
            self._board.add_to_selection(matched)
            selected = {extract_item_uuid(item) for item in self._board.get_selection()}
        except Exception as exc:
            raise KicadIpcError(f"Could not confirm KiCad selection: {exc}") from exc
        count = len(selected & expected)
        if selected != expected:
            return HighlightResult(
                "error", count, lookup_mode,
                f"KiCad selection differs from {diagnostic.rule_id} targets "
                f"({count} of {len(expected)} confirmed).",
            )

        centered = self._try_center_viewport(diagnostic.location.x_mm, diagnostic.location.y_mm)
        return HighlightResult(
            status="selected",
            selected_count=count,
            lookup_mode=lookup_mode,
            viewport_centered=centered,
            message=(
                f"Selected {count} item(s) for {diagnostic.rule_id} "
                f"({lookup_mode.replace('_', ' ')})."
            ),
        )

    # ------------------------------------------------------------------
    # Capability-Gated `PCB_MARKER` Support
    # ------------------------------------------------------------------

    def probe_marker_capability(self) -> MarkerCapability:
        """Probe whether the connected KiCad IPC server supports `PCB_MARKER` creation & cleanup.

        KiCad 9.0.x and 10.0.x generic `CreateItems` factories do NOT include a
        `PCB_MARKER` creation case. This probe never mutates the live board and
        strictly disables marker controls unless the connected server explicitly
        exposes marker creation and removal support.
        """
        ver_str = str(self._server_version) if self._server_version else "unknown"

        # Explicit server capability advertisement (future KiCad IPC servers / mocks)
        explicit_flag = getattr(self._board, "supports_marker_creation", None)
        if explicit_flag is None:
            explicit_flag = getattr(self._kicad, "supports_marker_creation", None)
        if explicit_flag is False:
            return MarkerCapability(
                supported=False,
                reason=(
                    f"KiCad {ver_str} IPC server does not support PCB_MARKER creation; "
                    "use live click-to-highlight or the offline HTML/SVG report."
                ),
            )

        get_caps = getattr(self._kicad, "get_capabilities", None)
        if callable(get_caps):
            try:
                caps = get_caps() or ()
                if "pcb_marker_create" in caps or "PCB_MARKER" in caps:
                    return MarkerCapability(
                        supported=True,
                        reason=f"KiCad {ver_str} IPC server advertises PCB_MARKER support.",
                    )
            except Exception:  # noqa: BLE001
                pass

        # Dedicated marker RPCs (if introduced in a future KiCad release)
        has_dedicated_rpc = callable(getattr(self._board, "create_markers", None)) and callable(
            getattr(self._board, "remove_items", None)
        )
        if has_dedicated_rpc:
            return MarkerCapability(
                supported=True,
                reason=f"KiCad {ver_str} exposes dedicated PCB_MARKER RPCs.",
            )

        # Explicit flag True + generic CreateItems/RemoveItems + marker class available
        has_generic_crud = (
            callable(getattr(self._board, "create_items", None))
            and callable(getattr(self._board, "remove_items", None))
            and callable(getattr(self._board, "get_items", None))
        )
        if explicit_flag is True and has_generic_crud:
            return MarkerCapability(
                supported=True,
                reason=f"KiCad {ver_str} reports PCB_MARKER creation support.",
            )

        # Default safe gate: KiCad 9.0.x and 10.0.x CreateItems lacks PCB_MARKER support!
        return MarkerCapability(
            supported=False,
            reason=(
                f"KiCad {ver_str} IPC server does not expose PCB_MARKER creation in CreateItems. "
                "Use live click-to-highlight or Open Full HTML/SVG Report."
            ),
        )

    def place_markers(self, diagnostics: Sequence[DiagnosticItem]) -> int:
        """Inject temporary `[BoardProof <RULE_ID>]` visual markers when server-supported."""
        cap = self.marker_capability
        if not cap.supported:
            raise MarkerUnsupportedError(cap.reason)

        marker_cls = self._marker_cls
        if marker_cls is None:
            try:
                from kipy.board_types import Marker  # type: ignore[import-not-found]

                marker_cls = Marker
            except ImportError:
                marker_cls = None

        to_create: list[Any] = []
        for diag in diagnostics:
            if diag.is_waived:
                continue
            if diag.location.x_mm is None or diag.location.y_mm is None:
                continue
            if marker_cls is not None:
                to_create.append(
                    _build_marker_object(
                        marker_cls,
                        diag.rule_id,
                        diag.title,
                        diag.location.x_mm,
                        diag.location.y_mm,
                    )
                )
            else:
                to_create.append(
                    {
                        "message": f"{BOARDPROOF_MARKER_PREFIX}{diag.rule_id}] {diag.title}",
                        "x_nm": int(round(diag.location.x_mm * 1_000_000)),
                        "y_nm": int(round(diag.location.y_mm * 1_000_000)),
                    }
                )

        if not to_create:
            return 0

        create_markers = getattr(self._board, "create_markers", None)
        if callable(create_markers):
            create_markers(to_create)
            return len(to_create)

        create_items = getattr(self._board, "create_items", None)
        if callable(create_items):
            create_items(to_create)
            return len(to_create)

        raise MarkerUnsupportedError("Connected board does not expose a marker creation method.")

    def clear_boardproof_markers(self) -> int:
        """Remove ONLY `[BoardProof ...]` markers, preserving native KiCad DRC markers."""
        cap = self.marker_capability
        if not cap.supported:
            raise MarkerUnsupportedError(cap.reason)

        markers: Iterable[Any] = ()
        get_markers = getattr(self._board, "get_markers", None)
        if callable(get_markers):
            markers = get_markers() or ()
        else:
            get_items = getattr(self._board, "get_items", None)
            if callable(get_items):
                marker_types = _resolve_kot_members(self._kot_enum, ["KOT_PCB_MARKER"])
                markers = get_items(types=marker_types) if marker_types else get_items()

        bp_markers = [
            m for m in markers if extract_marker_message(m).startswith(BOARDPROOF_MARKER_PREFIX)
        ]
        if not bp_markers:
            return 0

        remove_items = getattr(self._board, "remove_items", None)
        if not callable(remove_items):
            raise MarkerUnsupportedError("Connected board does not expose `remove_items`.")

        remove_items(bp_markers)
        return len(bp_markers)
