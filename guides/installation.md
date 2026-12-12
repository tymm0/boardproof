# Installing BoardProof

BoardProof ships as a single self-contained native executable (`< 12 MiB`) with **zero runtime dependencies**, **zero network I/O**, and **0% runtime AI**.

## KiCad 9 and 10

**Start with KiCad’s Plugin and Content Manager (PCM).** The v1.0.0 release, public PCM listing and Homebrew tap are pending. Until then you can [build from source](#building-from-source-rust-185) and [test a locally built PCM ZIP](kicad-pcm-submission.md).

1. Once listed, search for **BoardProof** in PCM, install it and apply the changes. KiCad sets up the plugin’s Python dependencies.
2. Enable **Preferences → Plugins → Enable KiCad API**. Open a saved board in PCB Editor and choose **Run BoardProof Check**.
3. If the CLI is missing, choose **Download verified official release** or browse to a local executable. The plugin only downloads the CLI with your permission. It verifies the archive and executable SHA-256 values before installation and checks the managed executable again before launch.

KiCad 8 users and anyone running checks from a terminal can use the CLI directly.

## macOS

The planned official tap will select a SHA-256-pinned archive for Apple Silicon or Intel. **After the tap is published**, install with `brew install tymm0/boardproof/boardproof`. To remove it, run `brew uninstall tymm0/boardproof/boardproof`. KiCad can find both Homebrew prefixes even when started from Finder.

The macOS CLI has a local ad hoc signature. Apple has not verified the publisher or notarized the binary. Gatekeeper may block a download, including one with a valid checksum. Keep security protections enabled. Prefer PCM or Homebrew when available, or build from source.

## Prebuilt Release Binaries

The six planned v1.0.0 archives are listed below. Windows executables are unsigned and may trigger SmartScreen warnings. Verify integrity and provenance before running a download.

| Platform | Architecture | Release Archive | Format |
| :--- | :--- | :--- | :--- |
| **Linux** (static musl) | `x86_64` | `boardproof-v1.0.0-x86_64-unknown-linux-musl.tar.gz` | `.tar.gz` |
| **Linux** (static musl) | `aarch64` / ARM64 | `boardproof-v1.0.0-aarch64-unknown-linux-musl.tar.gz` | `.tar.gz` |
| **macOS** | Apple Silicon (`arm64`) | `boardproof-v1.0.0-aarch64-apple-darwin.tar.gz` | `.tar.gz` |
| **macOS** | Intel (`x86_64`) | `boardproof-v1.0.0-x86_64-apple-darwin.tar.gz` | `.tar.gz` |
| **Windows** | `x86_64` | `boardproof-v1.0.0-x86_64-pc-windows-msvc.zip` | `.zip` |
| **Windows** | `aarch64` / ARM64 | `boardproof-v1.0.0-aarch64-pc-windows-msvc.zip` | `.zip` |

Download the archive for your platform along with `SHA256SUMS.txt` from the [GitHub Releases](https://github.com/tymm0/boardproof/releases) page.

### Verifying Checksums & Provenance

Before placing `boardproof` on your `PATH`, verify both the SHA-256 digest and its GitHub Artifact Build Provenance (SLSA) attestation:

**Linux / macOS:**

```bash
# 1. Verify archive integrity against SHA256SUMS.txt
sha256sum -c SHA256SUMS.txt --ignore-missing
# macOS example for Apple Silicon (substitute x86_64 for Intel)
grep -F '  boardproof-v1.0.0-aarch64-apple-darwin.tar.gz' SHA256SUMS.txt | shasum -a 256 -c -

# 2. Optional: verify cryptographic SLSA build provenance with GitHub CLI
gh attestation verify boardproof-v1.0.0-<target>.tar.gz --repo tymm0/boardproof
gh attestation verify SHA256SUMS.txt --repo tymm0/boardproof

# 3. Extract and install on Linux
tar -xzf boardproof-v1.0.0-<target>.tar.gz
sudo install -m 0755 boardproof-v1.0.0-<target>/boardproof /usr/local/bin/boardproof
boardproof --version
```

**Windows (PowerShell):**

```powershell
# 1. Compute SHA-256 and compare against SHA256SUMS.txt
Get-FileHash .\boardproof-v1.0.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256

# 2. Optional: verify SLSA build provenance with GitHub CLI
gh attestation verify .\boardproof-v1.0.0-x86_64-pc-windows-msvc.zip --repo tymm0/boardproof

# 3. Extract and add the extracted folder to your user PATH
Expand-Archive .\boardproof-v1.0.0-x86_64-pc-windows-msvc.zip -DestinationPath "$env:LOCALAPPDATA\BoardProof"
& "$env:LOCALAPPDATA\BoardProof\boardproof-v1.0.0-x86_64-pc-windows-msvc\boardproof.exe" --version
```

## Building from Source (Rust `1.85+`)

BoardProof builds cleanly with Cargo on Linux, macOS, and Windows:

```bash
git clone https://github.com/tymm0/boardproof.git
cd boardproof
cargo build --release --locked --bin boardproof
```

The stripped release executable is written to `target/release/boardproof` (`target\release\boardproof.exe` on Windows). To install directly into `$HOME/.cargo/bin`:

```bash
cargo install --path crates/boardproof-cli --locked
```

## Air-Gapped / Offline Environments

- **CLI:** Copy the verified `boardproof` (or `boardproof.exe`) executable to the offline workstation. `boardproof check` performs zero network I/O and never touches or modifies KiCad design files.
- **GitHub Action (self-hosted offline runners):** Pre-install `boardproof` on the runner and export `BOARDPROOF_BINARY_PATH=/path/to/boardproof`. See [action/README.md](../action/README.md).
- **KiCad 9/10 IPC Plugin:** See [plugins/kicad-ipc/README.md](../plugins/kicad-ipc/README.md) and [guides/kicad-pcm-submission.md](./kicad-pcm-submission.md) for offline wheelhouse installation and local binary selection.
