# BoardProof

Local-first, deterministic PCB electrical, thermal, return-path, and DFM verification suite for **KiCad 8, 9, and 10** — written in Rust with **0% runtime AI** and **zero network I/O**.

[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

## Why BoardProof?

KiCad's built-in ERC and DRC catch connectivity and design-rule violations, but real hardware respins often come from cross-domain electrical mistakes, fabricator-specific DFM limits, steady-state thermal bottlenecks, and broken 2-layer ground return paths.

BoardProof parses native KiCad `.kicad_pro`, `.kicad_sch` (including hierarchical and KiCad 10 multi-root sheets), `.kicad_pcb`, and `.kicad_dru` files **read-only** directly on your workstation or CI runner. Proprietary schematics and layouts never leave your environment, and identical inputs produce **bit-for-bit identical** reports across Linux, macOS, and Windows.

## Verification Engines (33 Rules)

| Engine | Rules | What It Checks |
| :--- | :---: | :--- |
| **Semantic EE Linter (`ee`)** | `EE-001`–`EE-012` | IC decoupling presence & bounded PCB placement, USB-C independent 5.1 kΩ `CC1`/`CC2` pull-downs, USB ESD presence & connector-before-MCU order, I²C pull-ups & rail mismatch, inductive flyback diodes, crystal load caps & trace length, regulator `VIN`/`VOUT` bypass caps, floating active-low reset/enable pins, MLCC voltage derating, and schematic-to-PCB drift (`EE-012`). |
| **Multi-Fab Pre-Flight DFM (`dfm`)** | `DFM-001`–`DFM-012` | Independent multi-fab checks across **JLCPCB** (2L 1 oz / 2 oz & 4L 1 oz), **PCBWay**, **OSH Park**, and **Eurocircuits** (`TOOLSIZE` offset), custom profiles, plus solder-mask dams, silkscreen-over-pad & legibility, acute copper acid traps, small SMD passive tombstoning asymmetry, via-in-pad, and `Edge.Cuts` validation. |
| **Open-Physics Thermal (`thm`)** | `THM-001`–`THM-005` | Transparent first-principles steady-state trace $\Delta T$, 1D nodal conductance DC IR-drop, segmentation-invariant narrow neck-down bottlenecks, layer-contracted parallel via current ratings, and unannotated power-rail advisories. |
| **2-Layer Return-Path (`rp`)** | `RP-001`–`RP-004` | High-speed trace crossings over opposite-side ground-pour splits/voids (preserving `GND`/`AGND`/`DGND` domains and excluding floating islands), bounded Dijkstra detour length & Shoelace loop area, ground reference coverage & stale/unfilled zone advisories, and differential pair length/split asymmetry. |

See the complete [Rules & Fabricator Profiles Reference](guides/rules-reference.md) or run `boardproof explain <RULE_ID>` in your terminal.

## Quick Start

Download the CLI or [native PCB Editor plugin](plugins/kicad-native/README.md) from [BoardProof v1.0.0](https://github.com/tymm0/boardproof/releases/tag/v1.0.0). The plugin includes the verification engine. In KiCad’s Plugin and Content Manager (PCM), choose **Install from File** and select the plugin ZIP for your OS and CPU. See the [Installation Guide](guides/installation.md) for checksums, platform support and source builds.

```bash
# 1. Inspect a KiCad project and scaffold boardproof.toml
boardproof init path/to/project.kicad_pro --fab jlcpcb

# 2. Run all applicable engines with terminal output + offline interactive HTML/SVG viewer
boardproof check path/to/project.kicad_pro --fab jlcpcb --html-out report.html

# 3. Inspect any rule's equations, thresholds, and config snippet
boardproof explain THM-001

# 4. List built-in fabricator capability tables
boardproof fab-profiles
```

### Choose a Manufacturer & Silkscreen Process

Run `boardproof init --fab jlcpcb` to save your manufacturer, or pass `--fab jlcpcb` for a single run. BoardProof reads the board's copper layer count and selects a compatible profile (assuming 1 oz outer copper when KiCad omits thickness and reporting that assumption). With no manufacturer or supported stackup, independent checks still run and the report explains the gap. Use `--fab-profile` to pin specific tiers or evaluate multiple manufacturers independently.

Silkscreen defaults to the manufacturer's standard process. For a JLCPCB high-precision order (`0.10 mm` stroke / `0.8 mm` text height vs `0.15 mm` / `1.0 mm` standard), pass `--silkscreen high-precision` or save it in `boardproof.toml`:

```toml
[dfm]
fab = "jlcpcb"
silkscreen = "high-precision"
```

The built-in 4-layer JLCPCB profile covers rigid FR-4, 1 oz outer copper, green mask, and routed edges. [JLCPCB Silkscreen Specifications](https://jlcpcb.com/blog/character-design-specifications) · [JLCPCB Rigid PCB Capabilities](https://jlcpcb.com/capabilities/Capabilities)

## Delivery Surfaces

1. **Native CLI & Offline HTML/SVG Viewer (`boardproof`):**
   - Outputs deterministic **Terminal**, **JSON** (`boardproof.report.v1`), **OASIS SARIF 2.1.0**, **GitHub-Flavored Markdown**, and a zero-CDN standalone **Interactive HTML/SVG Board Viewer** (`--html-out`) with zoom/pan, per-layer copper/silkscreen toggles, exact diagnostic overlays, and a Waived Findings Audit Drawer.
   - Strict CI exit codes: `0` pass, `1` verification findings at/above `--fail-on`, `2` CLI/config/path-safety error, `3` I/O or KiCad parse error.
2. **Official GitHub Action ([`action/README.md`](action/README.md)):**
   - **Runner-local by default:** all publishing flags (`log-findings`, `write-step-summary`, `post-pr-comment`, `upload-sarif`, `upload-html-artifact`) default to `false` so private hardware findings stay strictly on the runner until opted in.
   - Supports variant-scoped idempotent PR comments, GitHub Code Scanning SARIF upload, and offline HTML/JSON report artifacts.
3. **KiCad 9/10 PCB Editor**
   - The [native Rust plugin](plugins/kicad-native/README.md) runs the same verification pipeline in a desktop window, with live selection, saved-file checks, filtering, waiver copying and the offline HTML viewer. The native package runs without a separate CLI installation.
   - Use KiCad 9 or 10 on Windows and KiCad 10.0.1 or later on Linux and macOS for PCM installation. Older installations can use the CLI and offline viewer.

## Documentation

- [Installation & Checksum / SLSA Verification](guides/installation.md)
- [Configuration Guide (`boardproof.toml` & Waivers)](guides/configuration.md)
- [Complete 33-Rule & Fabricator Profiles Reference](guides/rules-reference.md)
- [GitHub Action Setup](action/README.md)
- [KiCad 9/10 IPC Plugin Guide](plugins/kicad-native/README.md)
- [KiCad PCM Packaging & Official Submission Guide](guides/kicad-pcm-submission.md)
- [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)
- [Code of Conduct](CODE_OF_CONDUCT.md) · [Security Policy](SECURITY.md)

## License

BoardProof is licensed under the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE) for attribution.
The [third-party test boards](tests/corpus/README.md) retain their upstream permissive licenses.
BoardProof is provided "AS IS", without warranty of any kind.

## Engineering Disclaimer

BoardProof is a deterministic engineering screening and verification aid intended to help surface common electrical, thermal, return-path, and manufacturing issues early. A passing run (`0` findings) indicates only that no enabled checks triggered—it does **not** guarantee that a design is defect-free, manufacturable, fire-safe, electrically safe, or compliant with any standard.

BoardProof is **not** designed or certified for safety-critical, life-support, medical, aerospace, automotive safety, or regulatory compliance sign-off, and does not replace qualified electrical engineering review, physical prototyping, or accredited laboratory testing (such as UL, IEC, FCC, or CE). Users remain solely responsible for verifying and validating their hardware designs.
