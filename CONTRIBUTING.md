# Contributing to BoardProof

Thank you for your interest in contributing to BoardProof! BoardProof is a local-first, deterministic KiCad 8/9/10 verification suite written in Rust under the **Apache License 2.0**.

Please follow the [Code of Conduct](CODE_OF_CONDUCT.md). Use [Discussions](https://github.com/tymm0/boardproof/discussions) for questions and the [issue forms](https://github.com/tymm0/boardproof/issues/new/choose) for bugs, incorrect findings, and feature requests. Use synthetic examples and review logs and reports for private design details before sharing them.

For suspected vulnerabilities, follow the [security policy](SECURITY.md) and report privately.

## Core Engineering Principles

1. **Exact Integer Geometry (`CoordNm = i64`):** All physical coordinates, widths, drills, and clearances are represented in integer nanometers (`1 mm = 1_000_000 nm`). Never parse coordinates through `f32` or rely on floating-point polygon booleans.
2. **Bit-for-Bit Determinism:** Identical inputs must produce byte-identical Terminal, JSON, SARIF, HTML, and Markdown outputs across Linux, macOS, and Windows and across `RAYON_NUM_THREADS=1` vs `8`. Use `BTreeMap`/`BTreeSet` for any ordered traversal and never write wall-clock timings to stdout or report files.
3. **Strict Crate Boundaries:**
   - `boardproof-sexpr`: pure span-preserving S-expression parser with zero EDA domain logic.
   - `boardproof-ir`: EDA-agnostic Cross-Domain Design Graph, integer polygon layer (`i_overlay`), and spatial R\*-tree (`rstar`) with zero KiCad syntax types.
   - `boardproof-kicad`: read-only KiCad 8–10 `.kicad_pro`, `.kicad_sch`, `.kicad_pcb`, and `.kicad_dru` loaders.
   - `boardproof-config`: `boardproof.toml` schema, built-in fab profiles, waivers, and rule catalog.
   - `boardproof-rules`: pure, read-only verification engines operating solely on `&AnalysisContext` (no filesystem, env, network, or clock access).
   - `boardproof-report`: deterministic Terminal, JSON v1, SARIF 2.1.0, Markdown, and offline HTML/SVG renderers.
   - `boardproof-cli`: CLI entrypoint and read-only output path safety validator.
4. **No $O(N^2)$ Board Scans:** Use `rstar` spatial queries for proximity and clearance checks.
5. **Read-Only on Design Files:** Never mutate `.kicad_pro`, `.kicad_sch`, `.kicad_pcb`, or `.kicad_dru` on disk.
6. **Zero Runtime AI & Open Physics Only:** Core execution performs zero network I/O and zero LLM calls. Thermal calculations use documented open physics equations via pure-Rust `libm` — never copy proprietary IPC or IEC lookup tables verbatim.

## Development Prerequisites

- **Rust `1.88+`** with `rustfmt` and `clippy` for `cargo xtask` and full workspace checks. The BoardProof crates still support Rust `1.85+` (edition `2024`).
- **CMake and a C/C++ toolchain** for the native editor. On Windows, the CMake bundled with Visual Studio works.
- **curl** to download missing corpus snapshots and pinned KiCad schemas for packaging.
- **Node.js `20+`** (for GitHub Action tests in `action/tests/action.test.mjs`)

## Running Tests & Quality Checks

From the repository root, run `cargo xtask verify` before opening a pull request. The Rust task runner checks the workspace, generated reference, Action, and native editor. Run `cargo xtask --help` to list individual tasks. To run the checks separately, use the commands below.

```bash
# Rust formatting, lints, and workspace test suite
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

# Keep generated rules documentation in sync with catalog.rs
cargo build --locked --bin boardproof
cargo xtask docs --bin target/debug/boardproof --check

# Release and corpus tests run with the workspace suite above
cargo xtask hygiene

# GitHub Action unit & integration tests
node --test action/tests/action.test.mjs

# Native editor, including mock IPC over local sockets or named pipes
cargo test --locked -p boardproof-native --features native
cargo clippy --locked -p boardproof-native --features native --all-targets -- -D warnings
```

## Adding or Modifying a Rule

Every rule change should include:
- At least one positive fail fixture and one clean pass (false-positive guard) fixture under `tests/fixtures/`.
- Waiver coverage and deterministic `insta` snapshot tests under `crates/boardproof-cli/tests/`.
- Updated `RuleCatalogEntry` metadata in `crates/boardproof-config/src/catalog.rs` with a valid `config_example` (automatically validated by `quality_gates.rs`), plus regenerated `guides/rules-reference.md`:
  ```bash
  cargo xtask docs --bin target/debug/boardproof
  ```

## Release Process & Code Signing

The release workflow builds six targets. To rehearse it, use a manual dispatch with `publish_release=false` or push a branch under `codex/release-dry-run/`. Branch rehearsals derive the version from Cargo. Manual rehearsals require a matching Cargo version and numeric PCM base version. All rehearsals use the same packaging checks as publication and retain only workflow artifacts. Use standard public GitHub-hosted runners within free allowances.

Before tagging, confirm that the final commit passed the release rehearsal and a full [Real-Board Corpus & KiCad Parity](https://github.com/tymm0/boardproof/actions/workflows/corpus-parity.yml) run. Use **Run workflow** on the candidate branch if it has no full pass yet. Publishing checks the exact commit for a successful scheduled or manual run that completed the 10-million-case fuzz job. A push smoke test or skipped night cannot satisfy this check.

Pushing the matching version tag starts publication. You can also select that tag for manual publication. Prereleases distribute the CLI only. Stable releases also include six native KiCad PCM packages.

1. **Version alignment:** Ensure `Cargo.toml` (`[workspace.package].version`), `plugins/kicad-native/metadata.json` (`versions[0].version`), and `CHANGELOG.md` match the target release version.
2. Both native macOS builds use `codesign --force --sign - --timestamp=none` on a copy of the final executable. Require the correct architecture, strict verification and an ad hoc signature before packaging. This conveys no Apple publisher trust. Windows builds are unsigned. No signing credentials are needed.
3. Enforce the CLI size limit, reproduce the Linux x86-64 build and verify all CLI and editor hashes. Check native package schemas, notices, executable identity and permissions. On both Mac architectures test the local Homebrew tap, signed editor window, live KiCad 9.0.9 and 10.0.8 selection readback and unchanged board. Staged extraction tests the editor independently of PCM permissions.
4. **Sync Action pins.** After publication, update `action/release-manifest.json` from the verified release manifest.
   ```bash
   cargo xtask sync --from-manifest boardproof-v1.0.0-manifest.json
   ```
5. **KiCad PCM submission.** Follow the [submission guide](./guides/kicad-pcm-submission.md) for each target's ZIP and metadata.
6. Once authorized, use the verified release manifest to render `Formula/boardproof.rb` for the planned `tymm0/homebrew-boardproof` tap. Review both archive URLs and digests. The generator writes to stdout and never publishes.
   ```bash
   cargo xtask homebrew boardproof-v1.0.0-manifest.json v1.0.0 > boardproof.rb
   ```
   Validate actual public PCM, Homebrew and release downloads separately on clean native hosts.

## Licensing

By contributing to BoardProof, you agree that your contributions will be licensed under the [Apache License 2.0](./LICENSE).
