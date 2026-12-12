# BoardProof Verification — KiCad 9/10 IPC API Plugin

An Apache-2.0, local-first KiCad 9 and KiCad 10 PCB Editor plugin (`org.boardproof.kicad-ipc`) powered by KiCad's official `kicad-python` (`kipy`) IPC API and the deterministic `boardproof` Rust CLI.

## Features

- **Zero Cloud & Zero Runtime AI:** Runs 100% locally against your `.kicad_pcb` and linked `.kicad_sch` files on disk.
- **Full Cross-Domain Checks Inside PCB Editor:** Runs all 33 deterministic rules across Semantic EE (`EE-001`–`EE-012`), Multi-Fab DFM (`DFM-001`–`DFM-012`), Open-Physics Thermal (`THM-001`–`THM-005`), and 2-Layer Return-Path (`RP-001`–`RP-004`).
- **Live Canvas Cross-Probing:** Click any PCB finding to select and highlight the involved footprints, pads, tracks, vias, or zones directly in the live KiCad PCB Editor (using `board.get_items_by_id(...)` on KiCad 10+ and scoped `board.get_items(types=...)` fallback on KiCad 9).
- **Offline HTML/SVG Board Viewer:** One-click launch of the standalone interactive HTML/SVG report.
- **Capability-Gated Board Markers:** Marker placement and BoardProof-only cleanup controls are enabled only when the connected KiCad IPC server advertises `PCB_MARKER` creation/deletion support.
- **Valid `boardproof.toml` Waiver Snippets:** Right-click any finding to copy a properly escaped TOML waiver template.

## Requirements & Compatibility

| Environment | Support |
| :--- | :--- |
| **KiCad 9 / 10 (PCB Editor, IPC API enabled)** | Full interactive toolbar action, results panel, live canvas highlighting, HTML/SVG viewer, and capability-gated markers. |
| **KiCad 9 / 10 (IPC API disabled)** | Displays setup instructions: *Enable KiCad IPC API in Preferences → Plugins → Enable KiCad API*. |
| **KiCad 8** | Use the standalone `boardproof check --html-out report.html` CLI and offline HTML/SVG viewer (KiCad 8 has no IPC API). |
| **KiCad Schematic Editor (9 / 10)** | Schematic and cross-domain EE checks execute automatically when launched from the PCB Editor or CLI. |

## Installation

Use [KiCad PCM](../../guides/installation.md) once listed. The public listing and Homebrew tap are pending. For local testing, use PCM’s **Install from File** with a validated ZIP. Enable the KiCad API and launch **Run BoardProof Check** in PCB Editor.

## Binary Discovery & Air-Gapped Setup

The plugin never downloads binaries silently in the background. It locates the Apache-2.0 `boardproof` CLI in deterministic priority order:

1. `BOARDPROOF_BIN` environment variable.
2. Explicit path saved in `${KICAD_CONFIG_HOME}/boardproof/settings.json`.
3. Managed cached binary in `${KICAD_CACHE_HOME}/boardproof/bin/boardproof[.exe]` (SHA-256 re-verified on every run).
4. System `PATH`.
5. On macOS, `/opt/homebrew/bin/boardproof` and `/usr/local/bin/boardproof`, native prefix first.
6. If automatic discovery finds no compatible executable, use **Browse** to select a local executable. From a source checkout, run `cargo build --locked --release --bin boardproof` in the repository root and select `target/release/boardproof` (`boardproof.exe` on Windows).

Automatic discovery skips broken or incompatible PATH and Homebrew installations. Explicit overrides take priority. A failed managed checksum stops discovery.

Downloads stay disabled until the packaged `release_manifest.json` supplies both the archive and executable SHA-256 digests for the platform. A download requires explicit consent. BoardProof verifies both digests before installation and checks the managed executable against the packaged digest before each launch.

## Running checks

**Project settings** uses the project's configuration. To override it, choose a manufacturer and click **Re-run Check**. BoardProof selects a profile using the board's copper layer count and outer copper weight. JLCPCB defaults to **Standard** silkscreen and also offers **High precision**. The summary shows the resolved profile and flags incomplete fabricator coverage when no profile matches.

The plugin checks the active document on every run. If the open board differs from the saved file, choose **Save and Run**, **Run on Saved Disk File**, or **Cancel**. A KiCad format conversion can cause this prompt even without manual edits.

For a direct launch from the plugin directory with KiCad running, use `python boardproof_kicad/main.py --fab jlcpcb --silkscreen high-precision`. Use `--board path/to/board.kicad_pcb` for offline analysis without IPC.

### Offline Python Dependency Setup

KiCad installs `requirements.txt` in an isolated environment. For offline setup, supply wheels for both pinned packages (`kicad-python` and `certifi`) and their dependencies. Run `pip install --no-index --find-links <wheelhouse> -r requirements.txt` in that environment.

KiCad’s bundled macOS Python can lack the trusted roots needed to reach GitHub. For CLI downloads the plugin adds [certifi 2026.11.20](https://pypi.org/project/certifi/2026.11.20/) to the default trusted roots for this request only. It checks the certificate chain and hostname and refuses non-HTTPS redirects. No trust settings are changed globally.

Certifi is an unmodified, separately installed [MPL-2.0 dependency](https://github.com/certifi/python-certifi/blob/master/LICENSE). The PCM ZIP contains a version pin. KiCad installs the CA bundle separately. If redistributing offline wheels, retain the license and notices and make the [matching source distribution](https://pypi.org/project/certifi/2026.11.20/#files) available to recipients.

## Running Tests

```bash
cargo build --locked --bin boardproof
cd plugins/kicad-ipc
python -m pip install -r requirements.txt pytest
python -m pytest
```

## Live KiCad 9 / 10 Pre-Release Smoke Checklist

Before tagging a release, verify against real installed KiCad 9 and KiCad 10 PCB Editors:

1. Enable **Preferences → Plugins → Enable KiCad API** and open a disposable project with known findings.
2. Click **Run BoardProof Check** on the PCB Editor toolbar.
3. On a four-layer board choose JLCPCB, compare Standard and High precision, and verify the four-layer profile. Make an unsaved edit, re-run, and check the saved-file and cancel paths.
4. Click a PCB finding (`RP-001`, `DFM-*`, `EE-*`) and confirm the target item(s) select/highlight live on the PCB canvas.
5. Click a Schematic-only finding and confirm the details pane displays the sheet path, references, and remediation guidance without error.
6. Confirm **Place Board Markers** / **Clear BoardProof Markers** remain hidden/disabled on KiCad 9.0.0 / 10.0.0 servers lacking `PCB_MARKER` factory support (and verify marker creation + BoardProof-only cleanup on any server version that supports them).
7. Click **Open Full HTML/SVG Report** and confirm the standalone offline report opens and its temporary directory is cleaned up on window close.
8. Right-click a finding, copy the `boardproof.toml` waiver template, and verify it parses cleanly with `boardproof check`.

## License & Disclaimer

Licensed under the **Apache License 2.0** (`Apache-2.0`).

> *BoardProof is a deterministic engineering verification aid. It helps surface common electrical, thermal, return-path, and manufacturing hazards early, but does not guarantee regulatory compliance or replace qualified engineering review and accredited lab testing (UL, IEC, FCC, CE).*
