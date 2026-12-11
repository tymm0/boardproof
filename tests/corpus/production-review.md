# Production accuracy review

Reviewed 2026-12-11 with KiCad 10.0.8 and the pinned corpus. The reviewer was
Codex using source inspection, independent geometry calculations and native
KiCad exports. No hardware was tested here and there was no second human review.

## Scope and results

The cohort consists of 20 two-layer and five four-layer projects. Each author
documents fabrication, assembly or hardware testing of the selected design.
Prototype builds qualify. This evidence does not establish production volume,
a byte-for-byte match to manufacturing files, or a fault-free design. Four
provisional candidates were replaced within the existing 150 pins because build
completion or correspondence to the selected variant was unclear.

- The C2C-64 log described a batch in progress. The replacement USB servo
  controller has a first-board self-test result.
- The SHA build photo did not resolve the switch variant. The replacement
  ESP ATX power board has a versioned photo matching the board title.
- The ZX Multisound evidence referred to rev A while the pin selected A2.
  The replacement ESP EV switch photo and layout both identify 1.1.0.
- The RGB-to-S-video photo did not identify rev C. The replacement handheld
  project documents assembly and testing of the selected prototype.

All projects were checked against the matching JLCPCB 1 oz profile with standard
silkscreen. A profile violation can be real under these settings even when the
board worked or was fabricated successfully elsewhere.

| Measure | Result | Release threshold |
| --- | ---: | ---: |
| Reviewed default error and warning diagnostics | 8,475 of 8,475 | No outstanding findings |
| Error cases charged as false positives | 14 / 404 (3.47%) | Below 5% |
| Warning cases charged as noise | 186 / 7,791 (2.39%) | Below 15% |
| Detected labeled production positives | 7,995 / 7,995 | Per rule, subject to sample size |
| Previously reported issues now correctly absent | 117 cases | No regression |
| Detected seeded defects | 96 / 96 | Three for each default error or warning rule |

The unit of scoring is a defect under one rule. For example, the two sides of a
through-hole can generate two reports of the same insufficient annular ring.
A stale explicit schematic path can generate both a missing footprint and a
missing symbol. Each counts once. An observation under different rules can
require different corrective actions and is scored separately.

The results describe this labeled set. They do not establish field recall.
Fourteen rules have at least five real positives when the six additional
trace-width labels are included. The remaining rules have sparse or absent
positive evidence. The mutation suite and synthetic fixtures test those
paths separately. The large number of silkscreen features means the aggregate
does not describe a typical board or each individual rule equally well.

## Independent checks and limitations

- Exported XML netlists and JSON DRC with schematic parity from temporary
  board copies using KiCad 10.0.8. Checked reference bindings, explicit UUID
  paths, pin connectivity, pull-ups, terminations and supply connections.
  The 28 stale EMG paths are real source synchronization defects even though
  matching references allow KiCad to pair the parts. They are counted once
  per reference. They do not imply 28 electrical opens.
- Parsed board source separately and reconstructed footprint placement,
  copper, drills, mask openings, line and arc paths, and saved zone polygons.
  Used Shapely 2.1.2 for independent geometric comparisons. Compared the
  selected decoupling pin and capacitor pad coordinates on all 16 placement
  findings. Return-path coverage includes floating fill as an upper bound.
- Searched beyond the emitted findings. Checked 7,454 explicit stroke widths,
  1,096 text heights and 1,740 plated through-hole pads against profile drill
  and annular ring limits. Excluded hidden items and filled graphics from
  standalone stroke checks. No additional violations surfaced in those scans.
  The independent routed-width check covered 75,285 segments and arcs on 147
  eligible boards, including the cohort, with 608 matches and no misses.
- Matched all 50 native silk-over-copper reports by object pair, including
  32 text intersections. Charged 149 other estimated text bounds and four
  custom pad cases without independent ink confirmation as noise. An
  unconfirmed result counts against precision even when the design might
  warrant further investigation. This convention also applies to uncertain
  return detours, pair inference and fill freshness.
- Remaining error noise includes six intervals over a USB ground plane with
  an annotated name, four missed I²C pull-ups, two intentional antenna contacts
  and two padless graphics. The aggregate pass leaves these limitations open.
  Supply assumptions on modules and connectors can also differ in a final
  assembly. This review does not exhaustively search for every possible
  missing electrical, thermal or return-path defect.

## Board results

Each project links to build evidence in the pinned upstream README.
TP and FP count detected defect cases and noise. TN counts clean regression
controls. No labeled production positives were missed.

| Project | Layers | Findings | TP | FP | TN |
| --- | ---: | ---: | ---: | ---: | ---: |
| [APrymas/Capacitance-Frequency-Meter](https://github.com/APrymas/Capacitance-Frequency-Meter/blob/aadcdcb34a7ead229a3f81b926125d4e7ec415d8/README.md#L285) | 2 | 155 | 132 | 1 | 0 |
| [Blaze-Pascal/EKA-PiF-MIFA](https://github.com/Blaze-Pascal/EKA-PiF-MIFA/blob/06b2926c94d0f25d2a4ccb460808a3ad01394e52/README.md#L12) | 2 | 76 | 71 | 3 | 10 |
| [christrotter/shift-register-spi-breakout-pcb](https://github.com/christrotter/shift-register-spi-breakout-pcb/blob/543dd90f1a7e95949d31d4c137593244efef5a07/README.md#L2) | 2 | 306 | 288 | 2 | 39 |
| [EPSILON0-dev/RP2040-Breakout-Board](https://github.com/EPSILON0-dev/RP2040-Breakout-Board/blob/41f79c094de0aa41f793149ba0a23ab9ead1d70a/README.md#L26) | 4 | 160 | 155 | 0 | 1 |
| [GuitarML/GuitarPedalPCBs](https://github.com/GuitarML/GuitarPedalPCBs/blob/e2fa7e1e22f4939215cfbb1d5a3df2a66068275e/README.md#L16) | 2 | 1211 | 1188 | 17 | 0 |
| [ucandevices/UsbServoController](https://github.com/ucandevices/UsbServoController/blob/382eebbbf1d6891d55d51399ef901d547cb87e90/README.md#L28) | 2 | 294 | 289 | 1 | 0 |
| [KabukiFlux/jammanator-pi](https://github.com/KabukiFlux/jammanator-pi/blob/eb255ef7f721f010dc8bf5f18f9b4d2f332142de/README.md#L16) | 2 | 688 | 644 | 40 | 8 |
| [karimf1/rover-panel-pcb](https://github.com/karimf1/rover-panel-pcb/blob/a490f61c8799ceeffdd381ed55eea2ac40007e7d/README.md#L218) | 2 | 409 | 381 | 3 | 4 |
| [nithinmathewjoji/Schrodinger-Clock-PCB-Watch-](https://github.com/nithinmathewjoji/Schrodinger-Clock-PCB-Watch-/blob/af106ab6ee9e37c93b48bd7fb0791977e0c89e4b/README.md#L98) | 2 | 382 | 360 | 10 | 0 |
| [peteryazdi/Ultrasound-Imaging-System](https://github.com/peteryazdi/Ultrasound-Imaging-System/blob/4450590e7da674adf7062181046ff9b4343c547f/README.md#L16) | 4 | 620 | 618 | 2 | 0 |
| [rspolyak/desk-dashboard-hw](https://github.com/rspolyak/desk-dashboard-hw/blob/ac9215c901c108fe3ef9a0adf32f3f1deeae7aab/README.md#L12) | 2 | 225 | 208 | 1 | 2 |
| [Rufilla/LuckFox-Core3506-Carrier](https://github.com/Rufilla/LuckFox-Core3506-Carrier/blob/4ee8e5eeee8fb1a358938ae20f48981fb4edc498/README.md#L12) | 4 | 436 | 410 | 26 | 8 |
| [siddhipatel911/memory-game-pcb](https://github.com/siddhipatel911/memory-game-pcb/blob/0484afbbd9dc901f3f81c86c57b85be82a109d4f/README.md#L49) | 2 | 63 | 63 | 0 | 0 |
| [valletw/esp-atx-power](https://github.com/valletw/esp-atx-power/blob/aa33f61b839b2c357b7aa94e3c55a752e198a9f3/README.md#L10) | 4 | 308 | 304 | 4 | 5 |
| [trailcurrentoss/TrailCurrentTapper](https://github.com/trailcurrentoss/TrailCurrentTapper/blob/6d712082b826e7bce6c6c9ef913df5203d8183e4/README.md#L3) | 2 | 221 | 202 | 7 | 4 |
| [valletw/esp-ev-switch](https://github.com/valletw/esp-ev-switch/blob/a9668be206ddb923b118392ab78e19509476b037/README.md#L13) | 4 | 661 | 607 | 6 | 6 |
| [VorosEgyes/ArcDice](https://github.com/VorosEgyes/ArcDice/blob/c64009b940ea0e2b2636cacc5477faeaefb37970/README.md#L69) | 2 | 227 | 224 | 3 | 4 |
| [skarrmann/cata](https://github.com/skarrmann/cata/blob/8fb436607312dbf1c1ca020b248e4d9a29030977/README.md#L9) | 2 | 358 | 228 | 50 | 2 |
| [j0ono0/handheld_game_console_prototype_01](https://github.com/j0ono0/handheld_game_console_prototype_01/blob/782130f8a551a895caa24d1e500f544e2dc47422/readme.md#L29) | 2 | 92 | 81 | 11 | 4 |
| [qetad13/atmega128-pov-display](https://github.com/qetad13/atmega128-pov-display/blob/fd53b05ad0e49c1803cdc88bee043897d5d0d1cf/README.md#L9) | 2 | 592 | 588 | 4 | 20 |
| [KabukiFlux/Scart-Megadrive-2-12v-cable](https://github.com/KabukiFlux/Scart-Megadrive-2-12v-cable/blob/aac8729000a8ba76105e10e2019ae9eaa3c6e0b4/README.md#L20) | 2 | 111 | 108 | 3 | 0 |
| [MateoHadzimustafic/Operational-Amplifier-Test-Board](https://github.com/MateoHadzimustafic/Operational-Amplifier-Test-Board/blob/2f3b44034b9401fc5c1097f316edc9ae1221572a/README.md#L11) | 2 | 54 | 54 | 0 | 0 |
| [weymanxu/rp2040-macropad-firmware](https://github.com/weymanxu/rp2040-macropad-firmware/blob/2cd12da9f7730d8db7bf24ec253b9e74ad4e3ed0/README.md#L18) | 2 | 101 | 100 | 1 | 0 |
| [scottdube/deskhack](https://github.com/scottdube/deskhack/blob/d2e91399565da0d8d5a1ee1cf2da4a973a6b6f07/README.md#L130) | 2 | 128 | 127 | 1 | 0 |
| [Pai-88/emg-robotic-hand](https://github.com/Pai-88/emg-robotic-hand/blob/bef095206a465600af7eece538104dffbcee11aa/README.md#L7) | 2 | 597 | 565 | 4 | 0 |

## Rule results

The first four columns after the rule count production cases. Extra positives
are independently labeled issues from outside the 25 boards. Seed results
compare each injected defect with a separate control. A zero in both the TP
and FN columns means production recall is unknown for that rule. THM-005 is
informational by default and has no seeded release requirement.

| Rule | TP | FP | TN | FN | Extra positives detected | Seeds detected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| DFM-001 | 0 | 0 | 0 | 0 | 6/6 | 3/3 |
| DFM-002 | 20 | 2 | 34 | 0 | - | 3/3 |
| DFM-003 | 24 | 0 | 0 | 0 | - | 3/3 |
| DFM-004 | 215 | 0 | 0 | 0 | - | 3/3 |
| DFM-005 | 17 | 0 | 0 | 0 | - | 3/3 |
| DFM-006 | 3 | 0 | 0 | 0 | - | 3/3 |
| DFM-007 | 8 | 0 | 16 | 0 | - | 3/3 |
| DFM-008 | 7061 | 153 | 0 | 0 | - | 3/3 |
| DFM-009 | 362 | 1 | 0 | 0 | - | 3/3 |
| DFM-010 | 0 | 0 | 0 | 0 | - | 3/3 |
| DFM-011 | 29 | 0 | 0 | 0 | - | 3/3 |
| DFM-012 | 0 | 0 | 0 | 0 | - | 3/3 |
| EE-001 | 6 | 2 | 0 | 0 | - | 3/3 |
| EE-002 | 16 | 0 | 0 | 0 | - | 3/3 |
| EE-003 | 0 | 0 | 1 | 0 | - | 3/3 |
| EE-004 | 4 | 1 | 0 | 0 | - | 3/3 |
| EE-005 | 2 | 4 | 0 | 0 | - | 3/3 |
| EE-006 | 0 | 0 | 0 | 0 | - | 3/3 |
| EE-007 | 0 | 0 | 0 | 0 | - | 3/3 |
| EE-008 | 0 | 0 | 0 | 0 | - | 3/3 |
| EE-009 | 1 | 0 | 0 | 0 | - | 3/3 |
| EE-010 | 1 | 5 | 1 | 0 | - | 3/3 |
| EE-011 | 0 | 0 | 0 | 0 | - | 3/3 |
| EE-012 | 65 | 2 | 65 | 0 | - | 3/3 |
| RP-001 | 138 | 6 | 0 | 0 | - | 3/3 |
| RP-002 | 0 | 9 | 0 | 0 | - | 3/3 |
| RP-003 | 23 | 10 | 0 | 0 | - | 3/3 |
| RP-004 | 0 | 5 | 0 | 0 | - | 3/3 |
| THM-001 | 0 | 0 | 0 | 0 | - | 3/3 |
| THM-002 | 0 | 0 | 0 | 0 | - | 3/3 |
| THM-003 | 0 | 0 | 0 | 0 | - | 3/3 |
| THM-004 | 0 | 0 | 0 | 0 | - | 3/3 |
| THM-005 | 0 | 0 | 0 | 0 | - | - |

One additional clean DFM-009 control outside the cohort also passed.
