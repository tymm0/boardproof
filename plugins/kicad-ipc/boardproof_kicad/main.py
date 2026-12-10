"""Entrypoint invoked by KiCad 9/10 PCB Editor IPC action (`run-check`)."""

from __future__ import annotations

import argparse
import sys
from pathlib import Path
from typing import Sequence

if __package__ in (None, ""):
    # Allow KiCad to execute `python boardproof_kicad/main.py` directly from plugin root.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from boardproof_kicad.cli_bridge import (  # noqa: E402
    BoardProofCliError,
    PluginSettings,
    TempReportSession,
    discover_binary,
)
from boardproof_kicad.ipc_bridge import (  # noqa: E402
    IpcDependencyError,
    IpcDisabledError,
    KicadIpcBridge,
    KicadIpcError,
    NoActiveBoardError,
)
from boardproof_kicad.ui import (  # noqa: E402
    ResultsController,
    launch_results_ui,
    run_first_run_binary_dialog,
    show_message_dialog,
)


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="boardproof-kicad",
        description="BoardProof KiCad 9/10 IPC API PCB verification plugin.",
    )
    parser.add_argument(
        "--board",
        type=Path,
        default=None,
        help="Optional explicit .kicad_pcb path (bypasses live KiCad IPC connection).",
    )
    parser.add_argument(
        "--binary",
        type=Path,
        default=None,
        help="Optional explicit path to the local `boardproof` CLI executable.",
    )
    fab = parser.add_mutually_exclusive_group()
    fab.add_argument("--fab", choices=["jlcpcb", "pcbway", "oshpark", "eurocircuits"])
    parser.add_argument("--silkscreen", choices=["standard", "high-precision"])
    fab.add_argument(
        "--fab-profile",
        default=None,
        help="Optional fabricator profile override (e.g. jlcpcb-2l-1oz).",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    """Run the BoardProof KiCad PCB Editor workflow."""
    args = parse_args(argv)
    settings = PluginSettings.load()

    bridge: KicadIpcBridge | None = None
    board_path: Path

    if args.board is not None:
        board_path = args.board.expanduser().resolve()
    else:
        try:
            bridge = KicadIpcBridge.connect()
            board_path = bridge.get_board_path()
        except IpcDisabledError as exc:
            show_message_dialog("KiCad IPC API Disabled", str(exc), is_error=True)
            return 2
        except (IpcDependencyError, NoActiveBoardError, KicadIpcError) as exc:
            show_message_dialog("BoardProof KiCad Connection Error", str(exc), is_error=True)
            return 2

    # Resolve local `boardproof` CLI binary (zero silent downloads).
    binary_path: Path | None = None
    if args.binary is not None:
        binary_path = args.binary.expanduser().resolve()
    else:
        try:
            discovered = discover_binary(settings=settings)
        except BoardProofCliError as exc:
            show_message_dialog("BoardProof CLI Verification Error", str(exc), is_error=True)
            return 2
        if discovered is not None:
            binary_path = discovered.path
        else:
            binary_path = run_first_run_binary_dialog(settings)
            if binary_path is None:
                return 0

    session = TempReportSession()
    controller = ResultsController(
        binary_path=binary_path,
        board_path=board_path,
        bridge=bridge,
        settings=settings,
        temp_session=session,
        fab_profile=args.fab_profile or "",
        fab=args.fab or "",
        silkscreen=args.silkscreen or "",
    )
    try:
        if controller.run_check() is None:
            controller.close()
            return 0
        mode = launch_results_ui(controller)
        # If the browser fallback opened report.html, keep it on disk so the browser can load it.
        if mode != "browser":
            controller.close()
        return 0
    except (BoardProofCliError, KicadIpcError) as exc:
        controller.close()
        show_message_dialog("BoardProof Verification Failed", str(exc), is_error=True)
        return 1
    except Exception as exc:  # noqa: BLE001
        controller.close()
        show_message_dialog("BoardProof Unexpected Error", str(exc), is_error=True)
        return 1


if __name__ == "__main__":
    sys.exit(main())
