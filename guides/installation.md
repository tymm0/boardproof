# Installing BoardProof

BoardProof ships as a single self-contained native executable (`< 12 MiB`) with **zero runtime dependencies**, **zero network I/O**, and **0% runtime AI**.

## Prebuilt Release Binaries

Official GitHub Releases publish archives for six platform targets:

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
# (On macOS without GNU coreutils: shasum -a 256 -c SHA256SUMS.txt --ignore-missing)

# 2. Optional: verify cryptographic SLSA build provenance with GitHub CLI
gh attestation verify boardproof-v1.0.0-<target>.tar.gz --repo tymm0/boardproof
gh attestation verify SHA256SUMS.txt --repo tymm0/boardproof

# 3. Extract and install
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
