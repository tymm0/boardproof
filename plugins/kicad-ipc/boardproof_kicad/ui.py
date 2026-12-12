"""Cross-platform results panel (wxPython primary, Tkinter fallback, headless browser fallback).

Business state and filtering live in `ResultsController` so all UI behavior
can be verified deterministically in headless `pytest` without a display server.
"""

from __future__ import annotations

import webbrowser
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Mapping

from . import ENGINEERING_DISCLAIMER
from .cli_bridge import (
    BoardProofCliError,
    BoardProofReport,
    CheckExecutionResult,
    DiagnosticItem,
    PluginSettings,
    TempReportSession,
    download_and_install_binary,
    download_available,
    verify_managed_binary,
    probe_binary_version,
    run_boardproof_check,
)
from .ipc_bridge import HighlightResult, KicadIpcBridge, KicadIpcError, MarkerCapability
from .waiver import build_waiver_snippet

MANUFACTURERS = {
    "Project settings": "",
    "JLCPCB": "jlcpcb",
    "PCBWay": "pcbway",
    "OSH Park": "oshpark",
    "Eurocircuits": "eurocircuits",
}
SILKSCREEN = {"Project settings": "", "Standard": "standard", "High precision": "high-precision"}

ENGINE_ORDER: tuple[str, ...] = ("ee", "dfm", "thm", "rp")
ENGINE_LABELS: Mapping[str, str] = {
    "ee": "EE — Semantic Electrical",
    "dfm": "DFM — Multi-Fab Manufacturing",
    "thm": "THM — Thermal Trace & Via",
    "rp": "RP — 2-Layer Return Path",
}
SEVERITY_FILTER_CHOICES: tuple[tuple[str, str], ...] = (
    ("all", "All Active + Waived"),
    ("error", "Errors"),
    ("warning", "Warnings"),
    ("info", "Info"),
    ("waived", "Waived"),
)
ENGINE_FILTER_CHOICES: tuple[tuple[str, str], ...] = (
    ("all", "All Engines"),
    ("ee", "EE (Semantic)"),
    ("dfm", "DFM (Multi-Fab)"),
    ("thm", "THM (Thermal)"),
    ("rp", "RP (Return Path)"),
)


def detect_gui_toolkit() -> str:
    """Return the first usable GUI toolkit: `'wx'`, `'tk'`, or `'none'`."""
    try:
        import wx  # type: ignore[import-not-found]  # noqa: F401

        return "wx"
    except Exception:  # noqa: BLE001
        pass
    try:
        import tkinter  # noqa: F401

        return "tk"
    except Exception:  # noqa: BLE001
        pass
    return "none"


def format_diagnostic_details(
    diag: DiagnosticItem,
    highlight: HighlightResult | None = None,
) -> str:
    """Format rich engineering details for the selected finding details pane."""
    lines: list[str] = [
        f"[{diag.severity.upper()}] {diag.rule_id} ({diag.engine.upper()}) — {diag.title}",
        f"Subtype: {diag.subtype or '-'}   |   Confidence: {diag.confidence or '-'}   |   Fingerprint: {diag.fingerprint}",
        f"Location: {diag.location.file}  ({diag.location_display()})",
    ]
    if diag.refs:
        lines.append(f"References: {', '.join(diag.refs)}")
    if diag.nets:
        lines.append(f"Nets: {', '.join(diag.nets)}")

    if diag.is_schematic_only:
        lines.append("")
        lines.append(
            "Note: This is a Schematic-only finding. KiCad 9/10 IPC targets the PCB Editor; "
            f"locate sheet '{diag.location.scope or '/'}' in the Schematic Editor or inspect "
            "the offline HTML/SVG report."
        )
    elif highlight is not None:
        lines.append("")
        lines.append(f"PCB Canvas: {highlight.message}")

    lines.extend(["", "Details:", diag.message])
    if diag.remediation:
        lines.extend(["", "Remediation:", diag.remediation])

    if diag.metrics:
        lines.append("")
        lines.append("Measured Metrics:")
        for key in sorted(diag.metrics.keys()):
            lines.append(f"  - {key}: {diag.metrics[key]}")

    if diag.related_locations:
        lines.append("")
        lines.append("Related Locations:")
        for rel in diag.related_locations:
            loc = rel.location
            coords = (
                f" @ ({loc.x_mm:.2f}, {loc.y_mm:.2f}) mm"
                if loc.x_mm is not None and loc.y_mm is not None
                else ""
            )
            lines.append(f"  - {rel.label}: {loc.file} ({loc.scope}{coords})")

    if diag.waiver is not None:
        lines.append("")
        lines.append(f"Waived ({diag.waiver.source}): {diag.waiver.reason}")
        if diag.waiver.author:
            lines.append(f"  Author: {diag.waiver.author}")
        if diag.waiver.expires:
            lines.append(f"  Expires: {diag.waiver.expires}")

    return "\n".join(lines)


def format_summary_strip(report: BoardProofReport) -> str:
    """Build a concise one-line status summary string for the top banner."""
    s = report.summary
    p = report.project
    badge = "PASS" if s.status == "pass" else "FAIL"
    zones_note = ""
    if p.unfilled_zones or p.stale_zones:
        zones_note = (
            f" | Zones: {len(p.unfilled_zones)} unfilled, {len(p.stale_zones)} stale"
        )
    coverage = p.engine_coverage.get("dfm")
    profiles = ", ".join(p.fab_profiles) or p.fab or "none"
    if p.silkscreen:
        profiles += f" ({p.silkscreen} silkscreen)"
    if coverage in ("disabled", "partial", "skipped") or not p.fab_profiles:
        if badge == "PASS":
            badge = "INCOMPLETE"
        profiles += f" | DFM: {coverage or 'fabricator checks skipped'}"
    if p.fab_note:
        profiles += "\n" + p.fab_note
    return (
        f"[{badge}] Errors: {s.errors}  Warnings: {s.warnings}  Info: {s.info}  "
        f"Waived: {s.waived}  |  KiCad {p.kicad_version_detected}  {p.copper_layers}L  "
        f"Profile: {profiles}{zones_note}"
    )


@dataclass
class ResultsController:
    """Headless-testable controller coordinating CLI checks, filtering, IPC selection, and waivers."""

    binary_path: Path
    board_path: Path
    bridge: KicadIpcBridge | None = None
    settings: PluginSettings | None = None
    temp_session: TempReportSession | None = None
    current_result: CheckExecutionResult | None = None
    fab_profile: str = ""
    fab: str = ""
    silkscreen: str = ""
    engine_filter: str = "all"
    severity_filter: str = "all"
    search_query: str = ""
    check_runner: Callable[..., CheckExecutionResult] = run_boardproof_check

    def __post_init__(self) -> None:
        if self.settings is None:
            self.settings = PluginSettings()
        if not self.fab and not self.fab_profile and self.settings.fab_profile:
            self.fab_profile = self.settings.fab_profile
        if self.temp_session is None:
            self.temp_session = TempReportSession()

    @property
    def report(self) -> BoardProofReport | None:
        return self.current_result.report if self.current_result is not None else None

    @property
    def html_report_path(self) -> Path | None:
        if self.current_result is None:
            return None
        return self.current_result.html_report_path

    def marker_capability(self) -> MarkerCapability:
        if self.bridge is None:
            return MarkerCapability(
                supported=False,
                reason="Not connected to a live KiCad IPC session.",
            )
        return self.bridge.marker_capability

    def fab_choices(self) -> list[str]:
        choices = list(MANUFACTURERS)
        if self.fab_profile:
            choices.append(self.fab_profile)
        return choices

    def selected_fab(self) -> str:
        return self.fab_profile or next(name for name, fab in MANUFACTURERS.items() if fab == self.fab)

    def selected_silkscreen(self) -> str:
        silk = self.silkscreen
        if not silk and self.fab and self.report:
            silk = self.report.project.silkscreen or ""
        return next((label for label, value in SILKSCREEN.items() if value == silk), "Project settings")

    def run_check(
        self, *, fab_profile: str | None = None, manufacturer: str | None = None,
        process: str | None = None,
    ) -> CheckExecutionResult | None:
        """Refresh the live document before every run, including toolbar re-runs."""
        board_path = self.board_path
        if self.bridge is not None:
            board_path = self.bridge.refresh_board()
            if self.bridge.has_unsaved_changes(board_path):
                choice = prompt_save_unsaved_board(board_path.name)
                if choice not in ("save", "disk"):
                    return None
                self._require_active_board(board_path)
                if choice == "save":
                    self.bridge.save_board()
                    board_path = self.bridge.refresh_board()

        profile = self.fab_profile if fab_profile is None else fab_profile.strip()
        fab = self.fab if fab_profile is None else ""
        if manufacturer is not None:
            fab = MANUFACTURERS.get(manufacturer, "")
            profile = "" if manufacturer in MANUFACTURERS else manufacturer
        if process is None and manufacturer is not None and manufacturer != self.selected_fab():
            process = default_process_for(manufacturer)
        silk = self.silkscreen if process is None else SILKSCREEN[process]
        assert self.temp_session is not None
        result = self.check_runner(
            self.binary_path,
            board_path,
            html_out=self.temp_session.html_path,
            fab_profile=profile or None,
            fab=fab or None,
            silkscreen=silk or None,
        )
        self.board_path = board_path
        self.fab_profile, self.fab, self.silkscreen = profile, fab, silk
        self.current_result = result
        return result

    def filtered_diagnostics(self) -> list[DiagnosticItem]:
        """Return diagnostics matching the active engine, severity, and search filters."""
        if self.report is None:
            return []

        eng = self.engine_filter.strip().lower()
        sev = self.severity_filter.strip().lower()
        q = self.search_query.strip().lower()

        out: list[DiagnosticItem] = []
        for diag in self.report.all_diagnostics:
            if eng != "all" and diag.engine != eng:
                continue
            if sev == "waived":
                if not diag.is_waived:
                    continue
            elif sev != "all":
                if diag.is_waived or diag.severity != sev:
                    continue
            if q:
                haystack = " ".join(
                    [
                        diag.rule_id,
                        diag.subtype,
                        diag.engine,
                        diag.title,
                        diag.message,
                        diag.location.file,
                        diag.location.scope,
                        " ".join(diag.refs),
                        " ".join(diag.nets),
                    ]
                ).lower()
                if q not in haystack:
                    continue
            out.append(diag)
        return out

    def grouped_diagnostics(self) -> list[tuple[str, list[DiagnosticItem]]]:
        """Group filtered diagnostics by Engine in canonical order."""
        buckets: dict[str, list[DiagnosticItem]] = {}
        for diag in self.filtered_diagnostics():
            buckets.setdefault(diag.engine, []).append(diag)

        ordered: list[tuple[str, list[DiagnosticItem]]] = []
        for eng in ENGINE_ORDER:
            if eng in buckets:
                ordered.append((eng, buckets.pop(eng)))
        for eng in sorted(buckets.keys()):
            ordered.append((eng, buckets[eng]))
        return ordered

    def _require_active_board(self, expected: Path) -> None:
        if self.bridge is not None and self.bridge.refresh_board() != expected:
            raise KicadIpcError("The active board changed. Re-run the check on the current board.")

    def select_diagnostic(
        self,
        diagnostic: DiagnosticItem,
    ) -> tuple[HighlightResult | None, str]:
        """Cross-probe a finding in KiCad PCB Editor and format its details pane text."""
        highlight: HighlightResult | None = None
        if self.bridge is not None:
            try:
                if not diagnostic.is_schematic_only:
                    self._require_active_board(self.board_path)
                highlight = self.bridge.highlight_diagnostic(diagnostic)
            except KicadIpcError as exc:
                highlight = HighlightResult("error", 0, "none", str(exc))
        details = format_diagnostic_details(diagnostic, highlight=highlight)
        return highlight, details

    def waiver_snippet_for(self, diagnostic: DiagnosticItem) -> str:
        """Build a valid `boardproof.toml` waiver snippet for a finding."""
        variant = self.report.project.variant if self.report is not None else None
        return build_waiver_snippet(diagnostic, variant=variant)

    def place_markers(self) -> int:
        """Place BoardProof markers on the live board if supported by the connected server."""
        if self.bridge is None or self.report is None:
            return 0
        self._require_active_board(self.board_path)
        return self.bridge.place_markers(self.report.diagnostics)

    def clear_markers(self) -> int:
        """Clear BoardProof-tagged markers on the live board if supported."""
        if self.bridge is None:
            return 0
        self._require_active_board(self.board_path)
        return self.bridge.clear_boardproof_markers()

    def open_html_report(self, opener: Callable[[str], Any] = webbrowser.open) -> Path:
        """Open the generated offline HTML/SVG report in the user's local browser."""
        path = self.html_report_path
        if path is None or not path.is_file():
            raise BoardProofCliError("Offline HTML/SVG report is not available for this run.")
        opener(path.resolve().as_uri())
        return path

    def close(self) -> None:
        """Release resources and remove the temporary HTML report directory."""
        if self.temp_session is not None:
            self.temp_session.cleanup()


# ---------------------------------------------------------------------------
# Dialog Helpers (Toolkit-Agnostic Wrappers)
# ---------------------------------------------------------------------------


def show_message_dialog(title: str, message: str, *, is_error: bool = False) -> None:
    """Display an informational or error dialog via wxPython, Tkinter, or stderr."""
    toolkit = detect_gui_toolkit()
    if toolkit == "wx":
        import wx  # type: ignore[import-not-found]

        app = wx.GetApp() or wx.App(False)
        style = wx.OK | (wx.ICON_ERROR if is_error else wx.ICON_INFORMATION)
        wx.MessageBox(message, title, style)
        del app
        return
    if toolkit == "tk":
        import tkinter as tk
        from tkinter import messagebox

        root = tk.Tk()
        root.withdraw()
        try:
            if is_error:
                messagebox.showerror(title, message, parent=root)
            else:
                messagebox.showinfo(title, message, parent=root)
        finally:
            root.destroy()
        return
    print(f"[{title}] {message}")


def prompt_save_unsaved_board(board_name: str) -> str:
    """Prompt the user when the open PCB has unsaved edits.

    Returns `'save'`, `'disk'`, or `'cancel'`.
    """
    prompt = (
        f"'{board_name}' differs from the saved file or has not been saved yet.\n\n"
        "BoardProof reads the board and linked schematics from disk.\n"
        "Save board before running BoardProof?"
    )
    toolkit = detect_gui_toolkit()
    if toolkit == "wx":
        import wx  # type: ignore[import-not-found]

        app = wx.GetApp() or wx.App(False)
        dlg = wx.MessageDialog(
            None,
            prompt,
            "Save Board Before Running BoardProof?",
            wx.YES_NO | wx.CANCEL | wx.ICON_QUESTION,
        )
        dlg.SetYesNoCancelLabels("Save && Run", "Run on Saved Disk File", "Cancel")
        try:
            res = dlg.ShowModal()
            if res == wx.ID_YES:
                return "save"
            if res == wx.ID_NO:
                return "disk"
            return "cancel"
        finally:
            dlg.Destroy()
            del app
    if toolkit == "tk":
        import tkinter as tk
        from tkinter import ttk

        # A native message box owned by a withdrawn root may hide behind the editor.
        dialog = tk.Toplevel() if tk._default_root is not None else tk.Tk()
        dialog.title("Save Board Before Running BoardProof?")
        dialog.resizable(False, False)
        frame = ttk.Frame(dialog, padding=16)
        frame.pack(fill=tk.BOTH, expand=True)
        ttk.Label(frame, text=prompt, wraplength=500).pack(anchor=tk.W, pady=(0, 14))
        answer = "cancel"

        def choose(value: str) -> None:
            nonlocal answer
            answer = value
            dialog.destroy()

        for label, value in (("Save and Run", "save"), ("Run on Saved Disk File", "disk"),
                             ("Cancel", "cancel")):
            ttk.Button(frame, text=label, command=lambda v=value: choose(v)).pack(
                side=tk.LEFT, padx=4
            )
        dialog.bind("<Escape>", lambda _event: choose("cancel"))
        dialog.wait_visibility()
        dialog.grab_set()
        dialog.wait_window()
        return answer
    return "cancel"


def run_first_run_binary_dialog(
    settings: PluginSettings,
    *,
    env: Mapping[str, str] | None = None,
) -> Path | None:
    """First-run guided binary setup dialog (explicit consent only; zero silent downloads)."""
    toolkit = detect_gui_toolkit()
    if toolkit == "wx":
        return _wx_first_run_dialog(settings, env=env)
    if toolkit == "tk":
        return _tk_first_run_dialog(settings, env=env)
    show_message_dialog(
        "BoardProof CLI Not Found",
        "No local `boardproof` CLI binary was found on PATH or in plugin settings.\n"
        "Install `boardproof` or set BOARDPROOF_BIN=/path/to/boardproof.",
        is_error=True,
    )
    return None


def _wx_first_run_dialog(
    settings: PluginSettings,
    *,
    env: Mapping[str, str] | None = None,
) -> Path | None:
    import wx  # type: ignore[import-not-found]

    app = wx.GetApp() or wx.App(False)
    dlg = wx.Dialog(None, title="BoardProof CLI Setup", size=(540, 290))
    panel = wx.Panel(dlg)
    sizer = wx.BoxSizer(wx.VERTICAL)

    intro = wx.StaticText(
        panel,
        label=(
            "The local Apache-2.0 `boardproof` CLI binary was not found.\n\n"
            "BoardProof never downloads files without your explicit consent and never\n"
            "uploads design files. Choose how to configure the local CLI binary:"
        ),
    )
    sizer.Add(intro, 0, wx.ALL | wx.EXPAND, 12)

    result_holder: dict[str, Path | None] = {"path": None}

    def on_download(_evt: Any) -> None:
        try:
            wx.BeginBusyCursor()
            installed = download_and_install_binary(env=env)
            verify_managed_binary(installed, env)
            probe_binary_version(installed)
            result_holder["path"] = installed
            dlg.EndModal(wx.ID_OK)
        except Exception as exc:  # noqa: BLE001
            wx.MessageBox(str(exc), "Download Failed", wx.OK | wx.ICON_ERROR, dlg)
        finally:
            if wx.IsBusy():
                wx.EndBusyCursor()

    def on_browse(_evt: Any) -> None:
        with wx.FileDialog(
            dlg,
            "Select local boardproof executable",
            style=wx.FD_OPEN | wx.FD_FILE_MUST_EXIST,
        ) as file_dlg:
            if file_dlg.ShowModal() != wx.ID_OK:
                return
            chosen = Path(file_dlg.GetPath())
            try:
                verify_managed_binary(chosen, env)
                probe_binary_version(chosen)
            except Exception as exc:  # noqa: BLE001
                wx.MessageBox(str(exc), "Invalid BoardProof Binary", wx.OK | wx.ICON_ERROR, dlg)
                return
            settings.binary_path = str(chosen)
            settings.save(env)
            result_holder["path"] = chosen
            dlg.EndModal(wx.ID_OK)

    btn_dl = wx.Button(
        panel,
        label="Download verified official release",
    )
    if not download_available():
        btn_dl.Disable()
        btn_dl.SetLabel("Download unavailable for this platform. Browse to a local CLI.")
    btn_browse = wx.Button(
        panel,
        label="Browse to a local BoardProof executable",
    )
    btn_cancel = wx.Button(panel, id=wx.ID_CANCEL, label="Cancel")

    btn_dl.Bind(wx.EVT_BUTTON, on_download)
    btn_browse.Bind(wx.EVT_BUTTON, on_browse)

    sizer.Add(btn_dl, 0, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 12)
    sizer.Add(btn_browse, 0, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 12)
    sizer.Add(btn_cancel, 0, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.ALIGN_RIGHT, 12)

    panel.SetSizer(sizer)
    dlg.Centre()
    try:
        dlg.ShowModal()
        return result_holder["path"]
    finally:
        dlg.Destroy()
        del app


def _tk_first_run_dialog(
    settings: PluginSettings,
    *,
    env: Mapping[str, str] | None = None,
) -> Path | None:
    import tkinter as tk
    from tkinter import filedialog, messagebox, ttk

    root = tk.Tk()
    root.title("BoardProof CLI Setup")
    root.geometry("540x240")
    result_holder: dict[str, Path | None] = {"path": None}

    frame = ttk.Frame(root, padding=14)
    frame.pack(fill=tk.BOTH, expand=True)

    ttk.Label(
        frame,
        text=(
            "The local Apache-2.0 `boardproof` CLI binary was not found.\n"
            "BoardProof never downloads files without explicit consent and never uploads designs."
        ),
        wraplength=500,
    ).pack(anchor=tk.W, pady=(0, 12))

    def on_download() -> None:
        try:
            installed = download_and_install_binary(env=env)
            verify_managed_binary(installed, env)
            probe_binary_version(installed)
            result_holder["path"] = installed
            root.destroy()
        except Exception as exc:  # noqa: BLE001
            messagebox.showerror("Download Failed", str(exc), parent=root)

    def on_browse() -> None:
        chosen_str = filedialog.askopenfilename(title="Select local boardproof executable")
        if not chosen_str:
            return
        chosen = Path(chosen_str)
        try:
            verify_managed_binary(chosen, env)
            probe_binary_version(chosen)
        except Exception as exc:  # noqa: BLE001
            messagebox.showerror("Invalid BoardProof Binary", str(exc), parent=root)
            return
        settings.binary_path = str(chosen)
        settings.save(env)
        result_holder["path"] = chosen
        root.destroy()

    available = download_available()
    ttk.Button(
        frame,
        text=("Download verified official release" if available
              else "Download unavailable for this platform. Browse to a local CLI."),
        state=tk.NORMAL if available else tk.DISABLED,
        command=on_download,
    ).pack(fill=tk.X, pady=4)
    ttk.Button(
        frame,
        text="Browse to a local BoardProof executable",
        command=on_browse,
    ).pack(fill=tk.X, pady=4)
    ttk.Button(frame, text="Cancel", command=root.destroy).pack(anchor=tk.E, pady=(10, 0))

    root.mainloop()
    return result_holder["path"]


# ---------------------------------------------------------------------------
# Interactive Results Window (wxPython Primary + Tkinter Fallback)
# ---------------------------------------------------------------------------


def launch_results_ui(controller: ResultsController) -> str:
    """Launch the best available interactive UI (`wx` -> `tk` -> browser HTML fallback)."""
    toolkit = detect_gui_toolkit()
    if toolkit == "wx":
        _run_wx_results_window(controller)
        return "wx"
    if toolkit == "tk":
        _run_tk_results_window(controller)
        return "tk"
    controller.open_html_report()
    return "browser"


def default_process_for(manufacturer: str) -> str:
    return "Project settings" if manufacturer == "Project settings" else "Standard"


def _run_wx_results_window(controller: ResultsController) -> None:
    import wx  # type: ignore[import-not-found]

    app = wx.GetApp() or wx.App(False)

    frame = wx.Frame(None, title="BoardProof Verification Results", size=(1020, 700))
    panel = wx.Panel(frame)
    root_sizer = wx.BoxSizer(wx.VERTICAL)

    # 1. Summary Strip
    summary_label = wx.StaticText(panel, label="")
    bold_font = summary_label.GetFont()
    bold_font.MakeBold()
    summary_label.SetFont(bold_font)
    root_sizer.Add(summary_label, 0, wx.ALL | wx.EXPAND, 8)

    # 2. Action Toolbar
    toolbar_sizer = wx.BoxSizer(wx.HORIZONTAL)
    toolbar_sizer.Add(wx.StaticText(panel, label="Manufacturer"), 0, wx.ALIGN_CENTER_VERTICAL | wx.RIGHT, 6)
    fab_choice = wx.Choice(panel, choices=controller.fab_choices())
    fab_choice.SetStringSelection(controller.selected_fab())
    toolbar_sizer.Add(fab_choice, 0, wx.ALIGN_CENTER_VERTICAL | wx.RIGHT, 8)
    toolbar_sizer.Add(wx.StaticText(panel, label="Silkscreen"), 0, wx.ALIGN_CENTER_VERTICAL | wx.RIGHT, 6)
    silk_choice = wx.Choice(panel, choices=list(SILKSCREEN))
    silk_choice.SetStringSelection(controller.selected_silkscreen())
    toolbar_sizer.Add(silk_choice, 0, wx.ALIGN_CENTER_VERTICAL | wx.RIGHT, 8)

    def update_process(evt: Any = None) -> None:
        name = fab_choice.GetStringSelection()
        if evt is not None:
            silk_choice.SetStringSelection(default_process_for(name))
        silk_choice.Enable(name in ("Project settings", "JLCPCB") or name.startswith("jlcpcb-"))

    fab_choice.Bind(wx.EVT_CHOICE, update_process)
    update_process()

    btn_rerun = wx.Button(panel, label="Re-run Check")
    btn_html = wx.Button(panel, label="Open Full HTML/SVG Report")
    toolbar_sizer.Add(btn_rerun, 0, wx.RIGHT, 6)
    toolbar_sizer.Add(btn_html, 0, wx.RIGHT, 6)

    # Capability-gated PCB_MARKER buttons (only shown when server supports PCB_MARKER creation!)
    marker_cap = controller.marker_capability()
    btn_place_markers: Any = None
    btn_clear_markers: Any = None
    if marker_cap.supported:
        btn_place_markers = wx.Button(panel, label="Place Board Markers")
        btn_clear_markers = wx.Button(panel, label="Clear BoardProof Markers")
        btn_place_markers.SetToolTip(
            "Place temporary [BoardProof <RULE>] markers on the board (clear before saving)."
        )
        btn_clear_markers.SetToolTip(
            "Remove only [BoardProof ...] markers without touching KiCad native DRC markers."
        )
        toolbar_sizer.Add(btn_place_markers, 0, wx.RIGHT, 6)
        toolbar_sizer.Add(btn_clear_markers, 0, wx.RIGHT, 6)

    root_sizer.Add(toolbar_sizer, 0, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 8)

    # 3. Filter Bar
    filter_sizer = wx.BoxSizer(wx.HORIZONTAL)
    filter_sizer.Add(wx.StaticText(panel, label="Engine:"), 0, wx.ALIGN_CENTER_VERTICAL | wx.RIGHT, 4)
    eng_choice = wx.Choice(panel, choices=[lbl for _, lbl in ENGINE_FILTER_CHOICES])
    eng_choice.SetSelection(0)
    filter_sizer.Add(eng_choice, 0, wx.RIGHT, 10)

    filter_sizer.Add(wx.StaticText(panel, label="Severity:"), 0, wx.ALIGN_CENTER_VERTICAL | wx.RIGHT, 4)
    sev_choice = wx.Choice(panel, choices=[lbl for _, lbl in SEVERITY_FILTER_CHOICES])
    sev_choice.SetSelection(0)
    filter_sizer.Add(sev_choice, 0, wx.RIGHT, 10)

    filter_sizer.Add(wx.StaticText(panel, label="Search:"), 0, wx.ALIGN_CENTER_VERTICAL | wx.RIGHT, 4)
    search_ctrl = wx.TextCtrl(panel)
    filter_sizer.Add(search_ctrl, 1, wx.EXPAND)
    root_sizer.Add(filter_sizer, 0, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 8)

    # 4. Findings Table
    list_ctrl = wx.ListCtrl(panel, style=wx.LC_REPORT | wx.LC_SINGLE_SEL | wx.BORDER_SUNKEN)
    list_ctrl.InsertColumn(0, "Severity", width=85)
    list_ctrl.InsertColumn(1, "Rule", width=85)
    list_ctrl.InsertColumn(2, "Engine", width=70)
    list_ctrl.InsertColumn(3, "Location", width=190)
    list_ctrl.InsertColumn(4, "Refs / Nets", width=170)
    list_ctrl.InsertColumn(5, "Title", width=380)
    root_sizer.Add(list_ctrl, 3, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 8)

    # 5. Details Pane + Copy Waiver Button
    detail_header = wx.BoxSizer(wx.HORIZONTAL)
    detail_header.Add(wx.StaticText(panel, label="Selected Finding Details"), 1, wx.ALIGN_CENTER_VERTICAL)
    btn_copy_waiver = wx.Button(panel, label="Copy boardproof.toml Waiver Template")
    btn_copy_waiver.Enable(False)
    detail_header.Add(btn_copy_waiver, 0)
    root_sizer.Add(detail_header, 0, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 8)

    details_ctrl = wx.TextCtrl(
        panel,
        style=wx.TE_MULTILINE | wx.TE_READONLY | wx.TE_WORDWRAP,
        size=(-1, 170),
    )
    root_sizer.Add(details_ctrl, 2, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 8)

    # 6. Engineering Disclaimer Footer
    disclaimer_lbl = wx.StaticText(panel, label=ENGINEERING_DISCLAIMER)
    disclaimer_lbl.Wrap(980)
    root_sizer.Add(disclaimer_lbl, 0, wx.LEFT | wx.RIGHT | wx.BOTTOM | wx.EXPAND, 8)

    status_bar = frame.CreateStatusBar()
    displayed_rows: list[DiagnosticItem] = []

    def copy_to_clipboard(text: str) -> None:
        if wx.TheClipboard.Open():
            try:
                wx.TheClipboard.SetData(wx.TextDataObject(text))
            finally:
                wx.TheClipboard.Close()
            status_bar.SetStatusText("Copied boardproof.toml waiver template to clipboard.")

    def selected_diagnostic() -> DiagnosticItem | None:
        idx = list_ctrl.GetFirstSelected()
        if 0 <= idx < len(displayed_rows):
            return displayed_rows[idx]
        return None

    def refresh_table() -> None:
        displayed_rows.clear()
        list_ctrl.DeleteAllItems()
        if controller.report is not None:
            summary_label.SetLabel(format_summary_strip(controller.report))
            summary_label.Wrap(max(400, panel.GetClientSize().width - 20))
            panel.Layout()
        for _eng, items in controller.grouped_diagnostics():
            for diag in items:
                row_idx = list_ctrl.InsertItem(
                    len(displayed_rows),
                    "WAIVED" if diag.is_waived else diag.severity.upper(),
                )
                list_ctrl.SetItem(row_idx, 1, diag.rule_id)
                list_ctrl.SetItem(row_idx, 2, diag.engine.upper())
                list_ctrl.SetItem(row_idx, 3, diag.location_display())
                refs_nets = ", ".join(list(diag.refs) + list(diag.nets))
                list_ctrl.SetItem(row_idx, 4, refs_nets)
                list_ctrl.SetItem(row_idx, 5, diag.title)
                displayed_rows.append(diag)
        btn_copy_waiver.Enable(False)
        status_bar.SetStatusText(f"Showing {len(displayed_rows)} finding(s).")

    def on_item_selected(_evt: Any) -> None:
        diag = selected_diagnostic()
        if diag is None:
            btn_copy_waiver.Enable(False)
            return
        btn_copy_waiver.Enable(True)
        highlight, details = controller.select_diagnostic(diag)
        details_ctrl.SetValue(details)
        if highlight is not None:
            status_bar.SetStatusText(highlight.message)

    def on_copy_waiver(_evt: Any) -> None:
        diag = selected_diagnostic()
        if diag is not None:
            copy_to_clipboard(controller.waiver_snippet_for(diag))

    def on_context_menu(evt: Any) -> None:
        diag = selected_diagnostic()
        if diag is None:
            return
        menu = wx.Menu()
        copy_item = menu.Append(wx.ID_ANY, "Copy boardproof.toml Waiver Template")
        frame.Bind(wx.EVT_MENU, on_copy_waiver, copy_item)
        list_ctrl.PopupMenu(menu)
        menu.Destroy()

    def on_filter_changed(_evt: Any) -> None:
        controller.engine_filter = ENGINE_FILTER_CHOICES[eng_choice.GetSelection()][0]
        controller.severity_filter = SEVERITY_FILTER_CHOICES[sev_choice.GetSelection()][0]
        controller.search_query = search_ctrl.GetValue()
        refresh_table()

    def on_rerun(_evt: Any) -> None:
        try:
            wx.BeginBusyCursor()
            if controller.run_check(
                manufacturer=fab_choice.GetStringSelection(), process=silk_choice.GetStringSelection()
            ) is None:
                return
            refresh_table()
            details_ctrl.SetValue("")
        except Exception as exc:  # noqa: BLE001
            wx.MessageBox(str(exc), "BoardProof Check Failed", wx.OK | wx.ICON_ERROR, frame)
        finally:
            if wx.IsBusy():
                wx.EndBusyCursor()

    def on_open_html(_evt: Any) -> None:
        try:
            controller.open_html_report()
            status_bar.SetStatusText("Opened offline HTML/SVG report in browser.")
        except Exception as exc:  # noqa: BLE001
            wx.MessageBox(str(exc), "Unable to Open Report", wx.OK | wx.ICON_ERROR, frame)

    if btn_place_markers is not None and btn_clear_markers is not None:

        def on_place_markers(_evt: Any) -> None:
            try:
                count = controller.place_markers()
                status_bar.SetStatusText(
                    f"Placed {count} [BoardProof] marker(s). Clear markers before saving."
                )
            except Exception as exc:  # noqa: BLE001
                wx.MessageBox(str(exc), "Marker Error", wx.OK | wx.ICON_ERROR, frame)

        def on_clear_markers(_evt: Any) -> None:
            try:
                count = controller.clear_markers()
                status_bar.SetStatusText(f"Cleared {count} [BoardProof] marker(s).")
            except Exception as exc:  # noqa: BLE001
                wx.MessageBox(str(exc), "Marker Error", wx.OK | wx.ICON_ERROR, frame)

        btn_place_markers.Bind(wx.EVT_BUTTON, on_place_markers)
        btn_clear_markers.Bind(wx.EVT_BUTTON, on_clear_markers)

    def on_close(evt: Any) -> None:
        controller.close()
        evt.Skip()

    list_ctrl.Bind(wx.EVT_LIST_ITEM_SELECTED, on_item_selected)
    list_ctrl.Bind(wx.EVT_CONTEXT_MENU, on_context_menu)
    btn_copy_waiver.Bind(wx.EVT_BUTTON, on_copy_waiver)
    eng_choice.Bind(wx.EVT_CHOICE, on_filter_changed)
    sev_choice.Bind(wx.EVT_CHOICE, on_filter_changed)
    search_ctrl.Bind(wx.EVT_TEXT, on_filter_changed)
    btn_rerun.Bind(wx.EVT_BUTTON, on_rerun)
    btn_html.Bind(wx.EVT_BUTTON, on_open_html)
    frame.Bind(wx.EVT_CLOSE, on_close)

    panel.SetSizer(root_sizer)
    refresh_table()
    frame.Centre()
    frame.Show()
    # A previous modal dialog can leave an App without a running event loop.
    if not wx.App.IsMainLoopRunning():
        app.MainLoop()


def _run_tk_results_window(controller: ResultsController) -> None:
    import tkinter as tk
    from tkinter import messagebox, ttk

    root = tk.Tk()
    root.title("BoardProof Verification Results")
    root.geometry("1020x700")

    main_frame = ttk.Frame(root, padding=8)
    main_frame.pack(fill=tk.BOTH, expand=True)

    summary_var = tk.StringVar(value="")
    ttk.Label(main_frame, textvariable=summary_var, wraplength=970, font=("TkDefaultFont", 10, "bold")).pack(
        fill=tk.X, pady=(0, 6)
    )

    # Action toolbar
    action_bar = ttk.Frame(main_frame)
    action_bar.pack(fill=tk.X, pady=(0, 6))

    ttk.Label(action_bar, text="Manufacturer").pack(side=tk.LEFT, padx=(0, 4))
    fab_var = tk.StringVar(value=controller.selected_fab())
    fab_box = ttk.Combobox(action_bar, textvariable=fab_var, values=controller.fab_choices(),
                           state="readonly", width=18)
    fab_box.pack(side=tk.LEFT, padx=(0, 8))
    ttk.Label(action_bar, text="Silkscreen").pack(side=tk.LEFT, padx=(0, 4))
    silk_var = tk.StringVar(value=controller.selected_silkscreen())
    silk_box = ttk.Combobox(action_bar, textvariable=silk_var, values=list(SILKSCREEN),
                            state="readonly", width=18)
    silk_box.pack(side=tk.LEFT, padx=(0, 8))

    def update_process(evt: Any = None) -> None:
        name = fab_var.get()
        if evt is not None:
            silk_var.set(default_process_for(name))
        enabled = name in ("Project settings", "JLCPCB") or name.startswith("jlcpcb-")
        silk_box.configure(state="readonly" if enabled else "disabled")

    fab_box.bind("<<ComboboxSelected>>", update_process)
    update_process()

    status_var = tk.StringVar(value="Ready.")
    displayed_rows: list[DiagnosticItem] = []

    # Filter bar
    filter_bar = ttk.Frame(main_frame)
    filter_bar.pack(fill=tk.X, pady=(0, 6))

    eng_var = tk.StringVar(value=ENGINE_FILTER_CHOICES[0][1])
    sev_var = tk.StringVar(value=SEVERITY_FILTER_CHOICES[0][1])
    search_var = tk.StringVar(value="")

    ttk.Label(filter_bar, text="Engine:").pack(side=tk.LEFT, padx=(0, 4))
    eng_box = ttk.Combobox(
        filter_bar,
        textvariable=eng_var,
        values=[lbl for _, lbl in ENGINE_FILTER_CHOICES],
        state="readonly",
        width=18,
    )
    eng_box.pack(side=tk.LEFT, padx=(0, 8))

    ttk.Label(filter_bar, text="Severity:").pack(side=tk.LEFT, padx=(0, 4))
    sev_box = ttk.Combobox(
        filter_bar,
        textvariable=sev_var,
        values=[lbl for _, lbl in SEVERITY_FILTER_CHOICES],
        state="readonly",
        width=18,
    )
    sev_box.pack(side=tk.LEFT, padx=(0, 8))

    ttk.Label(filter_bar, text="Search:").pack(side=tk.LEFT, padx=(0, 4))
    search_entry = ttk.Entry(filter_bar, textvariable=search_var)
    search_entry.pack(side=tk.LEFT, fill=tk.X, expand=True)

    # Table
    cols = ("severity", "rule", "engine", "location", "refs", "title")
    tree = ttk.Treeview(main_frame, columns=cols, show="headings", selectmode="browse")
    for col, heading, width in (
        ("severity", "Severity", 85),
        ("rule", "Rule", 85),
        ("engine", "Engine", 65),
        ("location", "Location", 190),
        ("refs", "Refs / Nets", 170),
        ("title", "Title", 380),
    ):
        tree.heading(col, text=heading)
        tree.column(col, width=width, anchor=tk.W)
    tree.pack(fill=tk.BOTH, expand=True, pady=(0, 6))

    # Details pane
    detail_hdr = ttk.Frame(main_frame)
    detail_hdr.pack(fill=tk.X)
    ttk.Label(detail_hdr, text="Selected Finding Details").pack(side=tk.LEFT)

    details_text = tk.Text(main_frame, height=10, wrap=tk.WORD, state=tk.DISABLED)
    details_text.pack(fill=tk.BOTH, expand=False, pady=(4, 6))

    ttk.Label(main_frame, text=ENGINEERING_DISCLAIMER, wraplength=980).pack(fill=tk.X, pady=(0, 4))
    ttk.Label(main_frame, textvariable=status_var, relief=tk.SUNKEN, anchor=tk.W).pack(fill=tk.X)

    def get_selected() -> DiagnosticItem | None:
        sel = tree.selection()
        if not sel:
            return None
        idx = int(sel[0])
        return displayed_rows[idx] if 0 <= idx < len(displayed_rows) else None

    def set_details(text: str) -> None:
        details_text.configure(state=tk.NORMAL)
        details_text.delete("1.0", tk.END)
        details_text.insert("1.0", text)
        details_text.configure(state=tk.DISABLED)

    def copy_waiver() -> None:
        diag = get_selected()
        if diag is None:
            return
        snippet = controller.waiver_snippet_for(diag)
        root.clipboard_clear()
        root.clipboard_append(snippet)
        status_var.set("Copied boardproof.toml waiver template to clipboard.")

    ttk.Button(detail_hdr, text="Copy boardproof.toml Waiver Template", command=copy_waiver).pack(
        side=tk.RIGHT
    )

    def refresh_table(*_args: Any) -> None:
        eng_idx = [lbl for _, lbl in ENGINE_FILTER_CHOICES].index(eng_var.get())
        sev_idx = [lbl for _, lbl in SEVERITY_FILTER_CHOICES].index(sev_var.get())
        controller.engine_filter = ENGINE_FILTER_CHOICES[eng_idx][0]
        controller.severity_filter = SEVERITY_FILTER_CHOICES[sev_idx][0]
        controller.search_query = search_var.get()

        displayed_rows.clear()
        for item_id in tree.get_children():
            tree.delete(item_id)
        if controller.report is not None:
            summary_var.set(format_summary_strip(controller.report))
        for _eng, items in controller.grouped_diagnostics():
            for diag in items:
                idx = len(displayed_rows)
                refs_nets = ", ".join(list(diag.refs) + list(diag.nets))
                tree.insert(
                    "",
                    tk.END,
                    iid=str(idx),
                    values=(
                        "WAIVED" if diag.is_waived else diag.severity.upper(),
                        diag.rule_id,
                        diag.engine.upper(),
                        diag.location_display(),
                        refs_nets,
                        diag.title,
                    ),
                )
                displayed_rows.append(diag)
        status_var.set(f"Showing {len(displayed_rows)} finding(s).")

    def on_select(_evt: Any) -> None:
        diag = get_selected()
        if diag is None:
            return
        highlight, details = controller.select_diagnostic(diag)
        set_details(details)
        if highlight is not None:
            status_var.set(highlight.message)

    def on_rerun() -> None:
        try:
            if controller.run_check(manufacturer=fab_var.get(), process=silk_var.get()) is None:
                return
            refresh_table()
            set_details("")
        except Exception as exc:  # noqa: BLE001
            messagebox.showerror("BoardProof Check Failed", str(exc), parent=root)

    def on_open_html() -> None:
        try:
            controller.open_html_report()
            status_var.set("Opened offline HTML/SVG report in browser.")
        except Exception as exc:  # noqa: BLE001
            messagebox.showerror("Unable to Open Report", str(exc), parent=root)

    ttk.Button(action_bar, text="Re-run Check", command=on_rerun).pack(side=tk.LEFT, padx=(0, 6))
    ttk.Button(action_bar, text="Open Full HTML/SVG Report", command=on_open_html).pack(
        side=tk.LEFT, padx=(0, 6)
    )

    marker_cap = controller.marker_capability()
    if marker_cap.supported:

        def on_place() -> None:
            try:
                count = controller.place_markers()
                status_var.set(
                    f"Placed {count} [BoardProof] marker(s). Clear markers before saving."
                )
            except Exception as exc:  # noqa: BLE001
                messagebox.showerror("Marker Error", str(exc), parent=root)

        def on_clear() -> None:
            try:
                count = controller.clear_markers()
                status_var.set(f"Cleared {count} [BoardProof] marker(s).")
            except Exception as exc:  # noqa: BLE001
                messagebox.showerror("Marker Error", str(exc), parent=root)

        ttk.Button(action_bar, text="Place Board Markers", command=on_place).pack(
            side=tk.LEFT, padx=(0, 6)
        )
        ttk.Button(action_bar, text="Clear BoardProof Markers", command=on_clear).pack(
            side=tk.LEFT, padx=(0, 6)
        )

    context_menu = tk.Menu(root, tearoff=0)
    context_menu.add_command(label="Copy boardproof.toml Waiver Template", command=copy_waiver)

    def on_right_click(evt: Any) -> None:
        row = tree.identify_row(evt.y)
        if row:
            tree.selection_set(row)
            context_menu.tk_popup(evt.x_root, evt.y_root)

    def on_close() -> None:
        controller.close()
        root.destroy()

    tree.bind("<<TreeviewSelect>>", on_select)
    tree.bind("<Button-3>", on_right_click)
    eng_box.bind("<<ComboboxSelected>>", refresh_table)
    sev_box.bind("<<ComboboxSelected>>", refresh_table)
    search_var.trace_add("write", refresh_table)
    root.protocol("WM_DELETE_WINDOW", on_close)

    refresh_table()
    root.mainloop()
