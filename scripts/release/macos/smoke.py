"""Native release checks using the staged PCM files and a disposable board."""

from functools import partial
from http.server import HTTPServer, SimpleHTTPRequestHandler
from itertools import zip_longest
import json
import os
import runpy
import tempfile
from pathlib import Path
import shutil
import ssl
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

root = Path(os.environ["RUNNER_TEMP"])
plugin = Path(os.environ["PLUGIN"])
workspace = Path(os.environ["GITHUB_WORKSPACE"])
sys.path.insert(0, str(plugin))

from boardproof_kicad import cli_bridge as cli, ipc_bridge as ipc, ui

assert plugin.resolve() in Path(cli.__file__).resolve().parents
os.environ["KICAD_CONFIG_HOME"] = str(root / "gui/config")
os.environ["KICAD_CACHE_HOME"] = str(root / "gui/cache")
brew_cli = shutil.which("boardproof")
os.environ["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"


def check_brew():
    assert brew_cli and not shutil.which("boardproof")
    found = cli.discover_binary()
    assert found.source == "homebrew" and found.path.samefile(brew_cli)
    print("Homebrew discovered with Finder-style PATH", found.path)


def check_github_tls():
    # No local test CA or trust override for these real HTTPS handshakes.
    os.environ.pop("SSL_CERT_FILE", None)
    for url in ("https://github.com/tymm0/boardproof", "https://release-assets.githubusercontent.com/"):
        try:
            request = urllib.request.Request(url, method="HEAD")
            with cli._download_opener().open(request, timeout=30) as response:
                assert response.status == 200
        except urllib.error.HTTPError as exc:
            # The asset host has no index. This tests TLS only.
            if url != "https://release-assets.githubusercontent.com/" or exc.code != 404:
                raise
        print("Verified TLS", url)


def expect_certificate_error(url):
    try:
        cli._default_fetch_bytes(url, timeout=5)
    except cli.BoardProofCliError as exc:
        assert isinstance(exc.__cause__.reason, ssl.SSLCertVerificationError), exc
        print("Rejected certificate", exc)
    else:
        raise AssertionError(f"Accepted invalid TLS connection to {url}")


def install_and_check():
    assert cli.discover_binary() is None and cli.download_available()
    check_github_tls()
    try:
        cli.download_and_install_binary(fetch_fn=lambda _: b"tampered archive")
    except cli.ChecksumVerificationError:
        assert not cli.get_managed_binary_path().exists()
    else:
        raise AssertionError("Tampered archive accepted")
    handler = partial(SimpleHTTPRequestHandler, directory=str(workspace / "release-assets"))
    with HTTPServer(("127.0.0.1", 0), handler) as server:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(root / "cert", root / "key")
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"https://localhost:{server.server_port}"
        expect_certificate_error(url)
        os.environ["SSL_CERT_FILE"] = str(root / "cert")
        expect_certificate_error(f"https://127.0.0.1:{server.server_port}")

        # Only replace the download host. Run the staged action in one process.
        ui.download_and_install_binary = partial(cli.download_and_install_binary, base_url_override=url)
        exercise_entrypoint()
        server.shutdown()
    found = cli.discover_binary()
    assert found.source == "managed_cache" and found.path.samefile(cli.get_managed_binary_path())
    assert found.path.read_bytes() == (root / "verified-cli").read_bytes()
    if sys.platform == "darwin":
        subprocess.run(["codesign", "--verify", "--strict", found.path], check=True)
    print("Verified first-run installation", found)


def report_disk_difference(bridge, board):
    # Inspect this public fixture only. Keep the production safety decision intact.
    api = bridge._board
    print("Modified APIs", [name for name in ("is_modified", "modified") if hasattr(api, name)])
    saved = board.read_text(encoding="utf-8").strip().splitlines()
    live = api.get_as_string().strip().splitlines()
    for number, (old, new) in enumerate(zip_longest(saved, live, fillvalue=""), 1):
        if old != new:
            print(f"First serialization difference at line {number}: {old[:100]!r} -> {new[:100]!r}")
            break
    return bridge.has_unsaved_changes(board)


def exercise_entrypoint():
    import wx

    for attempt in range(12):
        try:
            bridge = ipc.KicadIpcBridge.connect()
            board = bridge.get_board_path()
            break
        except ipc.KicadIpcError:
            if attempt == 11:
                raise
            time.sleep(3)

    assert bridge.server_version.as_tuple == tuple(map(int, os.environ["KVER"].split(".")))
    assert board.samefile(root / "project/Plant1337.kicad_pcb")
    original = (workspace / "tests/corpus/smoke/plant133/Plant1337.kicad_pcb").read_bytes()
    assert board.read_bytes() == original
    differs = report_disk_difference(bridge, board)
    bridge._board.clear_selection()
    events = []
    errors = []
    reports = []
    existing = set(Path(tempfile.gettempdir()).glob("boardproof-kicad-*/report.html"))

    def click_button(window, label):
        button = next(child for panel in window.GetChildren() for child in panel.GetChildren()
                      if isinstance(child, wx.Button) and child.GetLabel().startswith(label))
        assert button.IsEnabled()
        button.Command(wx.CommandEvent(wx.EVT_BUTTON.typeId, button.GetId()))

    class Setup(wx.Dialog):
        def ShowModal(self):
            def consent():
                try:
                    assert not cli.get_managed_binary_path().exists()
                    events.append("download")
                    click_button(self, "Download")
                except Exception as exc:
                    errors.append(exc)
                    self.EndModal(wx.ID_CANCEL)
            wx.CallLater(500, consent)
            return super().ShowModal()

    class SavePrompt(wx.MessageDialog):
        def ShowModal(self):
            assert "Save Board" in self.GetTitle()
            if "disk" not in events:
                events.append("disk")
                return wx.ID_NO
            events.append("cancel")
            return wx.ID_CANCEL

    class Results(wx.Frame):
        def Show(self, show=True):
            shown = super().Show(show)
            if show:
                wx.CallLater(500, self.select_finding)
            return shown

        def select_finding(self):
            try:
                assert self.IsShown() and "BoardProof" in self.GetTitle()
                assert wx.App.IsMainLoopRunning()
                events.append("results")
                reports.extend(set(Path(tempfile.gettempdir()).glob("boardproof-kicad-*/report.html")) - existing)
                assert len(reports) == 1 and reports[0].stat().st_size > 0
                table = next(child for panel in self.GetChildren() for child in panel.GetChildren()
                             if isinstance(child, wx.ListCtrl))
                print("Plant1337 findings", table.GetItemCount())
                assert table.GetItemCount() == 367
                row = next(i for i in range(table.GetItemCount()) if table.GetItemText(i, 1) == "DFM-005")
                table.Select(row)
                wx.CallLater(500, self.confirm_selection)
            except Exception as exc:
                errors.append(exc)
                self.Close()

        def confirm_selection(self):
            try:
                # The first Plant1337 DFM-005 row is the SDA1 board-edge violation.
                actual = {ipc.extract_item_uuid(item) for item in bridge._board.get_selection()}
                print("Canvas selection read back from KiCad", actual)
                assert actual == {"c6472e4f-8b0a-45b5-a115-5ab168118d0a"}, actual
                assert "Selected 1 item" in self.GetStatusBar().GetStatusText()
                events.append("selected")
                if differs:
                    click_button(self, "Re-run Check")
                assert reports[0].is_file()
            except Exception as exc:
                errors.append(exc)
            finally:
                self.Close()

    def unexpected(message, *args, **kwargs):
        raise RuntimeError(f"Unexpected message box: {message}")

    # Drive native controls without supplying an App, controller, or event loop.
    wx.Dialog, wx.MessageDialog, wx.Frame = Setup, SavePrompt, Results
    wx.MessageBox = unexpected
    action = json.loads((plugin / "plugin.json").read_text())["actions"][0]
    entrypoint = plugin / action["entrypoint"]
    sys.argv = [str(entrypoint), "--fab", "jlcpcb"]
    try:
        runpy.run_path(str(entrypoint), run_name="__main__")
    except SystemExit as exc:
        if exc.code != 0:
            raise
    if errors:
        raise errors[0]
    print("Packaged plugin lifecycle", events)
    expected = ["download", "disk", "results", "selected", "cancel"] if differs else [
        "download", "results", "selected"
    ]
    assert events == expected
    assert not reports[0].exists()
    assert board.read_bytes() == original


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Smoke checks require Python assertions")
    print("Staged plugin", cli.__file__, sys.executable)
    {"brew": check_brew, "install": install_and_check}[sys.argv[1]]()
