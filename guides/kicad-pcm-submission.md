# KiCad PCM Packaging & Official Submission Guide

The BoardProof KiCad 9/10 IPC API plugin (`org.boardproof.kicad-ipc`, located in `plugins/kicad-ipc/`) is an **Apache-2.0** package designed for KiCad's official Plugin and Content Manager (PCM) repository.

## PCM Package Layout

Running `scripts/release/package_pcm.py` produces a reproducible, ISO 21320-1 compliant `.zip` archive following KiCad's IPC plugin layout:

```text
org.boardproof.kicad-ipc-1.0.0.zip
├── metadata.json                # Root PCM manifest (runtime: "ipc", license: "Apache-2.0")
├── resources/
│   └── icon.png                 # 64x64 PCM store icon
└── plugins/
    ├── plugin.json              # KiCad IPC API v1 manifest (scopes: ["pcb"], Python >= 3.9)
    ├── requirements.txt         # Pinned kicad-python and certifi dependencies
    ├── release_manifest.json    # Pinned SHA-256 digests for official boardproof CLI binaries
    ├── LICENSE                  # Apache License 2.0
    ├── NOTICE
    ├── resources/
    │   ├── icon.png             # 64x64 light toolbar icon
    │   └── icon-dark.png        # 64x64 dark toolbar icon
    └── boardproof_kicad/
        ├── __init__.py
        ├── main.py
        ├── cli_bridge.py
        ├── ipc_bridge.py
        ├── ui.py
        └── waiver.py
```

## Building & Validating the PCM Archive Locally

```bash
# Install schema validator dependencies
python3 -m pip install -r plugins/kicad-ipc/requirements.txt jsonschema pytest

# Package and validate against KiCad's official api.v1, pcm.v1, and pcm.v2 JSON schemas
python3 scripts/release/package_pcm.py \
  --version 1.0.0 \
  --out-zip dist/org.boardproof.kicad-ipc-1.0.0.zip \
  --submission-metadata-out dist/pcm-submission-metadata.json \
  --validate \
  --require-official-schemas
```

To embed pinned CLI binary checksums from a built release manifest:

```bash
python3 scripts/release/package_pcm.py \
  --version 1.0.0 \
  --release-manifest dist/boardproof-v1.0.0-manifest.json \
  --out-zip dist/org.boardproof.kicad-ipc-1.0.0.zip \
  --submission-metadata-out dist/pcm-submission-metadata.json \
  --validate \
  --require-official-schemas
```

## Testing Locally via KiCad "Install from File"

1. Open KiCad 9 or KiCad 10 and enable **Preferences → Plugins → Enable KiCad API**.
2. Open **Plugin and Content Manager** → click **Install from File...** → select `org.boardproof.kicad-ipc-1.0.0.zip`.
3. Open a `.kicad_pcb` project in the PCB Editor and click **Run BoardProof Check** on the toolbar.
4. Walk through the live smoke checklist in [plugins/kicad-ipc/README.md](../plugins/kicad-ipc/README.md).

## Air-Gapped / Offline Bootstrap

- KiCad installs pinned `kicad-python` and `certifi` requirements. For offline wheelhouses include both packages and their dependencies and follow the [licensing and setup instructions](../plugins/kicad-ipc/README.md#offline-python-dependency-setup).
- **Rust CLI binary:** The plugin never downloads binaries silently. If `boardproof` is already on `PATH`, set via `BOARDPROOF_BIN`, or selected via **Browse...** in the first-run dialog, the plugin executes 100% offline. If the user explicitly chooses to download the official release binary, both the archive SHA-256 and extracted executable SHA-256 are verified strictly against `release_manifest.json` before execution (and re-verified on every launch).

## Public installation gate

The [four native feasibility jobs](https://github.com/tymm0/boardproof/actions/runs/48904842225) used a local tap, staged PCM files and local HTTPS archives. Repeat the full install with the public PCM catalog, actual GitHub release redirects and the published Homebrew tap when available. On Apple Silicon and Intel, test both KiCad 9 and 10 with clean environments, consent, hash verification, results, highlighting and unchanged board files. Record the versions, hashes and results before marking public installation verified.

## Official KiCad PCM Repository Submission Checklist

Before opening a Merge Request against `https://gitlab.com/kicad/addons/metadata`:

1. **Apache-2.0 & Zero-Nag Audit:** Confirm `package_pcm.py --validate --require-official-schemas` passes with zero errors (`LICENSE` is Apache-2.0, zero commercial prompts, zero paywalls, zero nag banners).
2. **Release Assets Live:** Verify `org.boardproof.kicad-ipc-<version>.zip` is published on the matching GitHub Release and its `download_sha256` matches `SHA256SUMS.txt`.
3. **Prepare MR Directory:** In your fork of `kicad/addons/metadata`, create `packages/org.boardproof.kicad-ipc/` containing:
   - `metadata.json` — copied directly from the release's `pcm-submission-metadata.json` (includes exact `download_url`, `download_sha256`, `download_size`, and `install_size`).
   - `icon.png` — copied from `plugins/kicad-ipc/resources/icon.png` (`64x64` PNG).
4. **Live Editor Verification:** Confirm live click-to-highlight selection, schematic finding display, HTML viewer launch, waiver template copy, and capability-gated marker controls on real KiCad 9 and KiCad 10 PCB Editors.
5. **Submit Merge Request** referencing the tagged GitHub Release and SHA-256 checksums.
