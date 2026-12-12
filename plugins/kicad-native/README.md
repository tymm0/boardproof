# BoardProof for the KiCad PCB Editor

BoardProof runs the Rust verification engines inside a desktop application launched by KiCad. It works on saved design files. The package needs no Python interpreter, pip or separate BoardProof CLI at runtime. Public catalog installation and automatic upgrades remain unverified.

## Choose a package

Match both the operating system and processor of the machine running KiCad. PCM filters operating systems, so check the processor in the filename yourself. The ZIP uses a separate package identifier for each combination. The Linux GUI targets glibc and uses system graphics libraries.

| System | Intel/AMD 64-bit | ARM64 | Minimum for PCM |
| --- | --- | --- | --- |
| Windows | `x86_64-pc-windows-msvc` | `aarch64-pc-windows-msvc` | KiCad 9 |
| Linux | `x86_64-unknown-linux-gnu` | `aarch64-unknown-linux-gnu` | KiCad 10.0.1 |
| macOS | `x86_64-apple-darwin` | `aarch64-apple-darwin` | KiCad 10.0.1 |

KiCad 9.0.9 on Linux and macOS removes executable permission when unpacking a PCM ZIP. Use KiCad 10.0.1 or later for PCM on those systems. With KiCad 8, or if you cannot upgrade, run the standalone CLI and open the offline HTML report.

## Install and verify

1. Keep the previous ZIP and its trusted checksum for rollback. Check the archive against a trusted SHA-256 before installing it. Remove any other BoardProof plugin through PCM first to avoid duplicate toolbar actions.
2. In **Plugin and Content Manager**, choose **Install from File**, select the matching ZIP and apply changes. Enable **Preferences → Plugins → Enable KiCad API** and restart KiCad.
3. Open a disposable project in PCB Editor, wait for the board to load, and choose **Run BoardProof Check**. An unsaved-change prompt can also appear after KiCad converts a board in memory. Choose **Run on Saved Disk File** to analyze the existing files without saving or **Cancel** to return.
4. Choose project settings or a manufacturer and silkscreen process. Re-run the check. Click a finding to select its PCB items, open the HTML report, or copy a waiver template. Save and Run asks KiCad to save. If that save cannot be verified, explicitly choose the disk copy or cancel.
5. For an upgrade test, use a newer ZIP for the same target. Check that the package ID stays the same and the installed executable matches the new binary SHA-256. For rollback, remove the plugin through PCM, apply changes, then reinstall the previous verified ZIP. Recheck the toolbar and project settings after restarting. Record any reinstall or permission failure separately from IPC results.

macOS executables use local ad hoc signatures. These do not establish Apple trust or notarization. If Gatekeeper blocks launch, keep system protections enabled and use the CLI or build locally. Windows executables have no Authenticode signature.

## Developer build

Use the repository's pinned release Rust toolchain, CMake and the native build tools for your target. The artifact workflow builds and tests six native variants. Its Python tooling checks the KiCad schemas and prepares notices on the build machine. Only the native executable, metadata, icons, licenses and notices go into the PCM ZIP. The workflow verifies ZIP contents and hashes. Testing the actual PCM installation, including the installed file permissions and update behavior, is a separate step.

Build the native binary and run the IPC and GUI tests from the repository root. With CMake 4 and the bundled NNG source, set the environment variable `CMAKE_POLICY_VERSION_MINIMUM=3.5`. Use a CMake version that supports your installed compiler.

```sh
cargo test --locked -p boardproof-native --features native
cargo build --release --locked -p boardproof-native --features native
```

For example, package a locally built Windows x64 executable with the following commands. Install `jsonschema==4.25.1` on the build machine to check the pinned KiCad schemas.

```sh
python scripts/release/native_notices.py --target x86_64-pc-windows-msvc --out target/notices.txt
python scripts/release/package_native_pcm.py --target x86_64-pc-windows-msvc --version 1.0.0 --binary target/release/boardproof-kicad.exe --notices target/notices.txt --require-official-schemas --out-zip target/boardproof-native-windows-x64.zip
```
