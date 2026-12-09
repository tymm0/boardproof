# BoardProof

Local-first, deterministic PCB electrical, thermal, return-path, and DFM verification suite for **KiCad 8, 9, and 10** — built in Rust with **0% runtime AI**.

> **Status:** Early Development (Apache-2.0)

## Overview

BoardProof parses native KiCad `.kicad_pro`, `.kicad_sch` (including hierarchical sheets), and `.kicad_pcb` files directly on your machine or CI runner. Proprietary schematics and layouts never leave your environment.

### Core Verification Engines

Run all 33 rules with `boardproof check path/to/project.kicad_pro`, or select the electrical checks with `--engines ee`.

- **Semantic EE Linter:** Cross-domain schematic + PCB checks (decoupling capacitor proximity, USB-C independent 5.1 kΩ CC pull-downs & ESD, I²C pull-ups, switched inductive flyback diodes, crystal load caps/length, regulator bypass caps, MLCC voltage derating, and schematic-to-PCB drift).
- **Multi-Fab Pre-Flight DFM:** Standard 2-layer capability profiles for JLCPCB, PCBWay, OSH Park, and Eurocircuits plus assembly-yield checks (solder-mask slivers, silkscreen-over-pad, acid traps, small passive tombstoning asymmetry, via-in-pad).
- **Open-Physics Steady-State Trace & Via Thermal Check:** Transparent first-principles Joule heating and empirical steady-state $\Delta T$, DC IR-drop, narrow neck-down, and single-via bottleneck checks.
- **2-Layer Ground-Pour Return-Path Analyzer:** Opposite-side ground-pour split/void crossing detection and return-path detour loop area analysis for high-speed signals.

### Planned Delivery Surfaces
- Native `boardproof` CLI (Terminal, JSON, SARIF 2.1.0, and offline interactive HTML/SVG report)
- GitHub Action for hardware PR checks
- KiCad 9/10 Python IPC API plugin for live PCB Editor highlighting

## License

Apache License 2.0 (see [LICENSE](LICENSE)). Provided "AS IS", without warranty of any kind.

## Engineering Disclaimer

BoardProof is a deterministic engineering screening and verification aid intended to help surface common electrical, thermal, return-path, and manufacturing issues early. A passing run (`0` findings) indicates only that no enabled checks triggered—it does **not** guarantee that a design is defect-free, manufacturable, fire-safe, electrically safe, or compliant with any standard.

BoardProof is **not** designed or certified for safety-critical, life-support, medical, aerospace, automotive safety, or regulatory compliance sign-off, and does not replace qualified electrical engineering review, physical prototyping, or accredited laboratory testing (such as UL, IEC, FCC, or CE). Users remain solely responsible for verifying and validating their hardware designs.
