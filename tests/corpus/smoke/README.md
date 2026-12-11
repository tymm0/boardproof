# Real-Board Smoke Corpus

This directory contains a small, curated set of real open-source KiCad 8, 9, and 10 hardware projects used as offline regression, determinism, and seeded-mutation tests in `cargo test` and CI.

Every project included here is permissively licensed (`MIT`) and retains its upstream license file (`LICENSE.upstream`) alongside its pinned source repository and commit SHA in [`MANIFEST.json`](MANIFEST.json).

The [review records](../license-review.json) give the upstream paths and
source hashes. Offline tests check the original relative paths and file contents
after normalizing checkout line endings. The iCE40 fixture also keeps the
[component terms](pcb_dev_fpga_ice40/COMPONENTS.upstream) shipped with three
parts. Keep them embedded in the board and do not distribute standalone models.

| Board | Upstream Repository | License | Layers | KiCad Era | Coverage Focus |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `asynchronous_spdif_mixer` | `DADDesign-Projects/Asynchronous-SPDIF-Mixer` | MIT | 2L | KiCad 8/9 | `RP-001`–`RP-004`, 2L DFM, EE, THM |
| `pcb_dev_fpga_ice40` | `shishir-dey/pcb-dev-fpga-iCE40` | MIT | 2L | KiCad 10 | 2L `DFM-004`/`008`/`012`, cross-domain EE |
| `plant133` | `chl33/Plant133` | MIT | 4L | KiCad 9 | `EE-001`/`003`/`004`/`005`/`009`/`010`, 4L DFM guard |
| `bldc_motor` | `brenocq/bldc-motor` | MIT | 4L | KiCad 9 | Solder-mask-opened copper tracks, `DFM-010`, `EE-002`/`003` |
| `ultrasound_imaging_system` | `peteryazdi/Ultrasound-Imaging-System` | MIT | 4L | KiCad 10 | Multi-sheet KiCad 10 schematic + 4L PCB |
| `reflow` | `windsorschmidt/reflow` | MIT | 2L | KiCad 9 | `THM-003` neckdown, return paths and hierarchical connectivity |

For the larger pinned permissive real-world corpus (fetched on demand and in scheduled CI), see the [corpus runner and verification guide](../README.md) and the [pinned manifest](../corpus.toml).
