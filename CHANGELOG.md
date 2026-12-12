# Changelog

All notable changes to BoardProof are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] - 2026-12-11

Initial stable public release of **BoardProof** (`Apache-2.0`) — a local-first, deterministic PCB & schematic verification suite for **KiCad 8, 9, and 10** with 0% runtime AI and zero network I/O.

### Added

#### Core Architecture & KiCad 8–10 Ingestion
- Span-preserving iterative S-expression parser (`boardproof-sexpr`) with exact integer-nanometer coordinate arithmetic (`CoordNm = i64`, `1 mm = 1_000_000 nm`).
- EDA-agnostic Cross-Domain Design Graph (`boardproof-ir`) with `i_overlay` integer-grid polygon booleans, monotonic arc discretization (`<= 5 µm` chord error), and `rstar` spatial R\*-trees (zero $O(N^2)$ board scans).
- Full read-only ingestion for KiCad 8, 9, and 10 `.kicad_pro`, `.kicad_sch` (single-root, hierarchical multi-instance, bus expansion, and KiCad 10 multi-root peer sheets + local power symbols + Design Variants), `.kicad_pcb` (numbered and KiCad 10 name-only nets, per-layer padstacks, pad copper offsets, trapezoids, custom pads, Bézier `Edge.Cuts`, teardrops, and 4-state zone freshness), and optional `.kicad_dru`.
- Verified 100% schematic netlist parity against `kicad-cli sch export netlist` across synthetic fixtures and hierarchical/multi-root open-hardware boards.

#### Verification Engines (33 Core Rules + 3 Audit Diagnostics)
- **Semantic EE Cross-Domain Linter (`EE-001`–`EE-012`):** IC decoupling presence & bounded Pareto PCB placement, USB-C independent 5.1 kΩ `CC1`/`CC2` pull-downs & short detection, USB ESD presence & connector-before-MCU placement, I²C pull-up presence & parallel resistance / rail mismatch, switched inductive load flyback diodes (`L298` / `ULN2003` aware), quartz crystal load capacitors & trace length, voltage regulator `VIN`/`VOUT` bypass capacitors, floating active-low reset/enable pins, MLCC voltage derating (`V_rated` vs `V_max`), and schematic-to-PCB synchronization drift (`EE-012`).
- **Multi-Fab Pre-Flight DFM Engine (`DFM-001`–`DFM-012`):** Independent multi-fab evaluation across 6 built-in profiles (`jlcpcb-2l-1oz`, `jlcpcb-2l-2oz`, `jlcpcb-4l-1oz`, `pcbway-2l-1oz`, `oshpark-2l-1oz`, `eurocircuits-2l-class6`) plus JLCPCB standard & high-precision silkscreen selection, custom profiles, and layer-agnostic assembly checks (trace width, copper spacing with analytic arcs & net-tie exemptions, drill/slot diameters, per-layer annular ring with Eurocircuits `TOOLSIZE` offset, copper-to-edge clearance, rotated hole-to-hole spacing, solder mask dams, silkscreen-over-pad & legibility, acute copper acid traps, small SMD passive tombstoning asymmetry, via-in-pad, and `Edge.Cuts` outline validation).
- **Open-Physics Steady-State Thermal Engine (`THM-001`–`THM-005`):** Transparent open-physics Joule heating via pinned pure-Rust `libm`, segmentation-invariant pour subtraction, 1D nodal conductance IR-drop solver with certified landmark bounds, narrow trace neck-down detection, layer-contracted parallel via current capacity, and consolidated unannotated power-rail advisories.
- **2-Layer Ground-Pour Return-Path Analyzer (`RP-001`–`RP-004`):** Opposite-side ground-pour split/void crossing detection (preserving distinct ground domains and excluding floating islands), lazy bounded Dijkstra detour length & Shoelace loop area analysis, primary reference net coverage & zone freshness checks, and differential pair length-mismatch / asymmetric split crossing detection.

#### Delivery Surfaces & Configuration
- **Native CLI (`boardproof`):** `check`, `init`, `list-rules`, `explain <RULE_ID>`, `fab-profiles`, `schema` (JSON Schema Draft 2020-12), strict exit codes (`0`/`1`/`2`/`3`), read-only output path collision validator (extension, symlink, and hard-link safe), and auditable waivers with `--as-of` and `--strict-waivers`.
- **Report Formats:** Bit-for-bit deterministic Terminal, JSON (`boardproof.report.v1`), OASIS SARIF `2.1.0`, GitHub-Flavored Markdown, and self-contained zero-CDN offline **Interactive HTML/SVG Board Viewer** (`--html-out`).
- **Official GitHub Action (`action/action.yml`):** Runner-local-by-default privacy mode, variant-scoped idempotent PR comments, optional SARIF Code Scanning upload, HTML/JSON artifact upload, and SHA-256 verified binary installation.
- **KiCad 9/10 Python IPC API Plugin (`plugins/kicad-ipc/`):** Apache-2.0 PCM package (`org.boardproof.kicad-ipc`) with live PCB canvas click-to-highlight (KiCad 10 `get_items_by_id` + KiCad 9 `get_items` fallback), capability-gated board markers, offline HTML/SVG viewer launcher, and TOML waiver snippet generator.
- **Release Engineering:** Six-target release pipeline with ad hoc macOS signing, native KiCad and Homebrew checks, and unsigned Windows builds (`.github/workflows/release.yml`), reproducible Linux build check, `SHA256SUMS.txt`, SLSA / GitHub Artifact Build Provenance attestations, and KiCad PCM packaging and schema validation tooling.
- The macOS plugin discovers both Homebrew prefixes and uses pinned Mozilla CA roots for verified HTTPS downloads.
