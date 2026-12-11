//! Shared rule metadata catalog for `list-rules`, `explain`, and SARIF rule descriptors.

use crate::suggest_closest;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Diagnostic severity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// High-confidence electrical, DFM, thermal, or return-path failure.
    Error,
    /// Elevated respin, EMI, surcharge, or reliability risk.
    Warning,
    /// Advisory notice or optimization tip.
    Info,
}

impl Severity {
    /// Canonical severity rank (`error` = 0, `warning` = 1, `info` = 2).
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Error => 0,
            Self::Warning => 1,
            Self::Info => 2,
        }
    }
}

impl Ord for Severity {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl PartialOrd for Severity {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Intrinsic detection certainty of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// Proven mathematically from exact geometry, fab limits, or structural netlist facts.
    Exact,
    /// Strong structural match or conservative analytical screening on a proven series path.
    High,
    /// Relies on naming/role classification heuristics or bounded screening.
    Medium,
}

/// Static metadata describing a single verification rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDescriptor {
    /// Permanent Rule ID (e.g., `"RP-001"`).
    pub id: &'static str,
    /// Owning engine ID (e.g., `"rp"`).
    pub engine: &'static str,
    /// Default severity when not overridden by user configuration.
    pub default_severity: Severity,
    /// Short human-readable title.
    pub summary: &'static str,
    /// Detailed rationale and remediation overview.
    pub description: &'static str,
}

/// Engineering domain evaluated by a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuleDomain {
    /// Schematic-only electrical graph & value analysis.
    Schematic,
    /// PCB layout geometry, fabrication, thermal, or return-path analysis.
    Pcb,
    /// Combined schematic topology + PCB physical geometry analysis.
    CrossDomain,
    /// Configuration and waiver auditing.
    Config,
}

impl RuleDomain {
    /// Human-readable label for tables and documentation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Schematic => "schematic",
            Self::Pcb => "pcb",
            Self::CrossDomain => "cross-domain",
            Self::Config => "config",
        }
    }
}

/// Complete static documentation entry for a single BoardProof rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RuleCatalogEntry {
    /// Permanent Rule ID (e.g. `"THM-001"`).
    pub id: &'static str,
    /// Short engine identifier (`"ee"`, `"dfm"`, `"thm"`, `"rp"`).
    pub engine: &'static str,
    /// Human-readable engine name.
    pub engine_name: &'static str,
    /// Engineering domain (`schematic`, `pcb`, `cross-domain`).
    pub domain: RuleDomain,
    /// Default severity before user overrides.
    pub default_severity: Severity,
    /// Intrinsic detection certainty.
    pub confidence: Confidence,
    /// Short one-line title (`< 100` chars).
    pub summary: &'static str,
    /// Engineering rationale explaining why the issue matters.
    pub rationale: &'static str,
    /// Summary of the deterministic detection algorithm.
    pub detection: &'static str,
    /// Governing open-physics equations, tolerance windows, or default thresholds.
    pub thresholds_and_equations: &'static str,
    /// Actionable remediation guidance.
    pub remediation: &'static str,
    /// Copy-paste `boardproof.toml` configuration snippet.
    pub config_example: &'static str,
}

impl RuleCatalogEntry {
    /// Profile and waiver diagnostics describe applicability and audit state.
    pub fn is_meta(&self) -> bool {
        self.domain == RuleDomain::Config || self.id == "DFM-PROFILE"
    }

    /// Convert this catalog entry into a compact [`RuleDescriptor`].
    #[must_use]
    pub const fn as_descriptor(&self) -> RuleDescriptor {
        RuleDescriptor {
            id: self.id,
            engine: self.engine,
            default_severity: self.default_severity,
            summary: self.summary,
            description: self.rationale,
        }
    }
}

/// Analysis rules followed by profile and waiver audit diagnostics.
const RULE_CATALOG: &[RuleCatalogEntry] = &[
    // ── Engine 1: Semantic EE Cross-Domain Linter (EE-001 .. EE-012) ──────────────────────
    RuleCatalogEntry {
        id: "EE-001",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "Missing decoupling capacitor on IC power pin",
        rationale: "Active ICs draw fast switching current transients on power rails. Without local bypass capacitance to ground, supply inductance causes voltage droop, ground bounce, and spurious resets.",
        detection: "Inspects every fitted active IC (U*/IC*, >= 4 pins) and groups power input pins by supply rail. Verifies at least one fitted decoupling capacitor (1 nF - 100 uF) connects between that rail and ground directly or across a 1-hop ferrite bead / 0R jumper.",
        thresholds_and_equations: "Bypass capacitor value window: 1 nF <= C <= 100 uF. Skips VREF/VSENSE/FB/COMP sense pins, DNP parts, and multi-unit duplicates.",
        remediation: "Place a 100 nF ceramic decoupling capacitor between the IC power rail and GND near the supply pin.",
        config_example: "[rules.\"EE-001\"]\nseverity = \"warning\"",
    },
    RuleCatalogEntry {
        id: "EE-002",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::CrossDomain,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "Decoupling capacitor placed too far from IC power pin",
        rationale: "Long traces and multiple via transitions between an IC supply pin and its decoupling capacitor add parasitic loop inductance, rendering high-frequency bypassing ineffective.",
        detection: "Performs an R*-tree Euclidean prefilter followed by a bounded source-aware Pareto (copper_distance, via_count) Dijkstra search from each fitted IC power pin to candidate decoupling capacitors on the same rail.",
        thresholds_and_equations: "Defaults: d_euclid <= 5.0 mm, d_copper <= 8.0 mm, N_via <= 1. Failing-pin reporting search bound: 50.0 mm.",
        remediation: "Move a 100 nF decoupling capacitor within 5.0 mm Euclidean / 8.0 mm copper distance of the IC power pin with at most 1 via transition.",
        config_example: "[rules.\"EE-002\"]\nseverity = \"warning\"\nmax_euclidean_mm = 5.0\nmax_trace_mm = 8.0\nmax_vias = 1",
    },
    RuleCatalogEntry {
        id: "EE-003",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Error,
        confidence: Confidence::High,
        summary: "USB-C sink missing independent 5.1 kOhm CC1/CC2 pull-downs",
        rationale: "USB-C sources only enable VBUS after detecting Rd (5.1 kOhm) on CC1 or CC2. Shorting CC1 and CC2 to a single shared resistor breaks E-marked USB-C cables and USB-PD negotiation.",
        detection: "Unconditionally verifies CC1 and CC2 are distinct nets on every fitted USB-C receptacle (before any role or PD-controller exemption). For discrete sinks, solves equivalent DC resistance Req to ground independently on CC1 and CC2.",
        thresholds_and_equations: "USB Type-C Table 4-28 Rd = 5.1 kOhm: +/-10% [4.59 kOhm, 5.61 kOhm] for power-detecting sinks; +/-20% [4.08 kOhm, 6.12 kOhm] for passive default-power sinks.",
        remediation: "Give CC1 and CC2 completely separate nets and terminate each pin to GND through its own independent 5.1 kOhm resistor.",
        config_example: "[components.\"J1\"]\nusb_c_role = \"sink\"\nusb_c_power_detect = false",
    },
    RuleCatalogEntry {
        id: "EE-004",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::CrossDomain,
        default_severity: Severity::Warning,
        confidence: Confidence::Medium,
        summary: "USB ESD protection missing or placed too far from connector",
        rationale: "External USB receptacles are directly exposed to human-body ESD strikes. Protection clamps must sit between the receptacle and the MCU before surge energy spreads across the board.",
        detection: "Detects USB receptacles with active D+/D- nets connected to an IC, checks for a TVS/ESD clamp tied to D+, D-, and GND, and verifies PCB copper distance and connector-before-MCU placement order.",
        thresholds_and_equations: "Default max_connector_distance_mm = 12.0 mm; require_esd = true.",
        remediation: "Add a low-capacitance USB ESD array (e.g. USBLC6-2SC6) within 12.0 mm of the USB receptacle along the path to the MCU.",
        config_example: "[rules.\"EE-004\"]\nmax_connector_distance_mm = 12.0\nrequire_esd = true",
    },
    RuleCatalogEntry {
        id: "EE-005",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Error,
        confidence: Confidence::High,
        summary: "I2C bus (SDA/SCL) missing pull-up resistor",
        rationale: "I2C drivers are open-drain and can only pull the bus low. Without pull-up resistors to a supply rail, SDA/SCL float and communication fails completely.",
        detection: "Detects I2C SDA/SCL nets by net naming or >= 2 IC pins named SDA/SCL, and checks that each line has at least one fitted pull-up resistor to a non-ground power rail.",
        thresholds_and_equations: "At least 1 fitted pull-up resistor required on both SDA and SCL unless [nets.<name>].offboard_pullups = true.",
        remediation: "Add pull-up resistors (typically 2.2 kOhm - 4.7 kOhm) from both SDA and SCL to the bus logic supply rail.",
        config_example: "[nets.\"I2C_SDA\"]\noffboard_pullups = false",
    },
    RuleCatalogEntry {
        id: "EE-006",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "I2C pull-up resistor value outside recommended range",
        rationale: "Too-low effective parallel pull-up resistance exceeds I2C VOL sink current limits (especially when multiple breakout boards double-populate pull-ups); too-high resistance violates bus rise-time limits.",
        detection: "Computes parallel equivalent resistance Reff = (sum(1 / Ri))^-1 across all fitted pull-up resistors on SDA and SCL and checks for voltage-domain mismatch between SDA and SCL pull-up rails.",
        thresholds_and_equations: "Reff = 1 / sum(1 / R_i). Recommended window: 1000 Ohm <= Reff <= 10000 Ohm; SDA and SCL must share the same pull-up rail.",
        remediation: "Adjust or depopulate redundant pull-up resistors so effective parallel resistance sits between 1 kOhm and 10 kOhm on a matching supply rail.",
        config_example: "[rules.\"EE-006\"]\nmin_ohms = 1000.0\nmax_ohms = 10000.0",
    },
    RuleCatalogEntry {
        id: "EE-007",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Error,
        confidence: Confidence::Medium,
        summary: "Switched inductive load missing flyback / freewheeling diode",
        rationale: "Switching off current through a relay coil, solenoid, or motor induces a large V = L * di/dt flyback spike that destroys switching transistors and driver ICs.",
        detection: "Identifies switched relays, solenoids, motors, or configured inductive loads; verifies anti-parallel flyback diode polarity (or 4-diode H-bridge clamp on L298/discrete bridges) and ULN2003/ULN2803 COM-pin supply connection.",
        thresholds_and_equations: "Exempts verified monolithic MOSFET drivers (DRV88*, TB6612, TMC22*) and SMPS/EMI filter inductors. L298/L298N is NOT exempt.",
        remediation: "Place a fast-recovery or Schottky flyback diode in anti-parallel across the coil (cathode to positive supply, anode to switch) or tie ULN2003 COM to the load supply rail.",
        config_example: "[components.\"L2\"]\ninductive_load = true",
    },
    RuleCatalogEntry {
        id: "EE-008",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::CrossDomain,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "Crystal / resonator missing load capacitors or excessive trace length",
        rationale: "Passive quartz crystals require matched load capacitors to sustain oscillation at frequency; long crystal traces add stray capacitance and radiate clock harmonics.",
        detection: "Identifies passive quartz crystals (excluding active oscillators and 3-pin ceramic resonators with integrated caps), checks load capacitors on both crystal pins, and measures PCB copper length to MCU clock pins.",
        thresholds_and_equations: "Defaults: load capacitor range 4 pF - 47 pF; max_trace_mm = 15.0 mm.",
        remediation: "Add datasheet-specified load capacitors (typically 8 pF - 22 pF) to GND on both crystal pins and place the crystal within 15.0 mm of the MCU.",
        config_example: "[rules.\"EE-008\"]\nmax_trace_mm = 15.0\nmin_load_pf = 4.0\nmax_load_pf = 47.0",
    },
    RuleCatalogEntry {
        id: "EE-009",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "Voltage regulator missing input or output bypass capacitor",
        rationale: "Linear LDOs and switching regulators require input and output capacitors for loop stability and transient response; omitting them causes oscillation or brownouts.",
        detection: "Identifies linear and switching voltage regulators and verifies at least one fitted bypass capacitor (>= 100 nF if parsed) to ground on both VIN and VOUT (tracing past buck inductors).",
        thresholds_and_equations: "Requires fitted input and output capacitor >= 100 nF to GND.",
        remediation: "Add the datasheet-recommended input and output bulk/ceramic capacitors close to the regulator VIN, VOUT, and GND pins.",
        config_example: "[rules.\"EE-009\"]\nseverity = \"warning\"",
    },
    RuleCatalogEntry {
        id: "EE-010",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Warning,
        confidence: Confidence::Medium,
        summary: "Floating active-low reset or enable pin (NRST/EN)",
        rationale: "An undriven high-impedance reset or enable input drifts with ambient noise, causing random resets, non-booting MCUs, or disabled regulators.",
        detection: "Scans input/bidirectional IC pins matching reset/enable naming patterns (NRST, RESET, EN, SHDN, CE, MR) and verifies connection to a pull resistor, driving output, rail, RC reset network, or explicit no_connect.",
        thresholds_and_equations: "Debug-only SWD/JTAG reset headers downgrade to info. Use [components.<ref>].internal_pullup = true for ICs with strong internal pulls.",
        remediation: "Add a pull-up or pull-down resistor (typically 10 kOhm) or drive the pin from a supervisor/MCU GPIO.",
        config_example: "[components.\"U1\"]\ninternal_pullup = true",
    },
    RuleCatalogEntry {
        id: "EE-011",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::Schematic,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "MLCC capacitor voltage rating margin too low (DC-bias derating risk)",
        rationale: "Class II MLCC dielectrics (X5R/X7R) lose 50-80% of nominal capacitance near their rated voltage, and operating above V_rated causes catastrophic dielectric breakdown.",
        detection: "Compares each power-rail capacitor's rated voltage V_rated against the rail's maximum operating voltage V_max (preferring explicit max_voltage_v; never silently assuming 5 V on VBUS/VIN/VBAT).",
        thresholds_and_equations: "V_rated <= V_max -> error (over-voltage). V_rated < min_derating_factor * V_max (default 1.5x) -> warning.",
        remediation: "Select a capacitor rated at least 1.5x - 2.0x the maximum rail voltage (e.g. >= 35 V on a 20 V USB-PD VBUS rail).",
        config_example: "[nets.\"+5V_VBUS\"]\nvoltage_v = 5.0\nmax_voltage_v = 20.0\n\n[rules.\"EE-011\"]\nmin_derating_factor = 1.5",
    },
    RuleCatalogEntry {
        id: "EE-012",
        engine: "ee",
        engine_name: "Semantic EE Linter",
        domain: RuleDomain::CrossDomain,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Schematic-to-PCB component or netlist synchronization drift",
        rationale: "Sending a PCB to fabrication after editing the schematic without running Update PCB from Schematic (F8) produces boards that do not match the circuit.",
        detection: "Compares schematic on_board components (including DNP footprints) and canonicalized pad-set netlists against the loaded .kicad_pcb layout.",
        thresholds_and_equations: "Exact structural equivalence on (RefDes, PinNumber) pad-set partitions (immune to cosmetic synthetic net renames).",
        remediation: "Run Update PCB from Schematic (F8) in KiCad, resolve missing/extra footprints or swapped nets, and re-save both files.",
        config_example: "[rules.\"EE-012\"]\nseverity = \"error\"",
    },
    // ── Engine 2: Multi-Fab Pre-Flight DFM Engine (DFM-001 .. DFM-012) ────────────────────
    RuleCatalogEntry {
        id: "DFM-001",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Copper trace width below fab limit",
        rationale: "Traces narrower than a fabricator's standard etch capability trigger expensive advanced-process surcharges or open circuits from over-etching.",
        detection: "Evaluates every TrackSegment (line and arc) width and CopperZone min_thickness independently against each applicable fab profile's min_trace_width_nm (error) and recommended_trace_width_nm (warning).",
        thresholds_and_equations: "Examples: jlcpcb-4l-1oz 0.090 mm; jlcpcb-2l-1oz 0.127 mm; jlcpcb-2l-2oz 0.160 mm; pcbway-2l-1oz 0.100 mm (warn 0.152 mm); oshpark-2l-1oz 0.1524 mm; eurocircuits-2l-class6 0.125 mm (warn 0.150 mm).",
        remediation: "Widen the offending track or zone min_thickness to meet or exceed the selected fabricator's minimum trace width.",
        config_example: "[dfm]\nfab_profile = [\"jlcpcb-2l-1oz\"]\n\n[dfm.overrides]\nmin_trace_width_mm = 0.15",
    },
    RuleCatalogEntry {
        id: "DFM-002",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Copper-to-copper spacing below fab limit",
        rationale: "Insufficient clearance between different-net copper causes etching bridges, copper shorts, or fab CAM holds and surcharges.",
        detection: "Queries the per-layer copper R*-tree at max active spacing radius across all profiles and computes exact primitive-to-primitive Euclidean clearance (respecting per-layer padstacks, pad offsets, analytic arcs, and KiCad net-tie exemptions).",
        thresholds_and_equations: "Examples: jlcpcb-4l-1oz 0.090 mm; jlcpcb-2l-1oz 0.127 mm; jlcpcb-2l-2oz 0.160 mm; pcbway-2l-1oz 0.100 mm (warn 0.152 mm); oshpark-2l-1oz 0.1524 mm; eurocircuits-2l-class6 0.125 mm (warn 0.150 mm).",
        remediation: "Increase spacing between the highlighted different-net copper features to meet the target fabricator's minimum clearance.",
        config_example: "[dfm.overrides]\nmin_copper_spacing_mm = 0.15",
    },
    RuleCatalogEntry {
        id: "DFM-003",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Mechanical drill diameter below fab limit",
        rationale: "Drills smaller than a fab's standard mechanical bit size trigger micro-drill surcharges or CAM rejection.",
        detection: "Checks every Via drill, PTH pad drill, NPTH pad drill, and oval/slotted drill width independently against each applicable profile's min_pth_drill_nm, min_npth_drill_nm, and slot width limits.",
        thresholds_and_equations: "Examples (PTH / NPTH): jlcpcb 0.300 / 0.500 mm; pcbway 0.200 (warn 0.300) / 0.500 mm; oshpark 0.254 / 0.500 mm; eurocircuits 0.250 / 0.450 mm.",
        remediation: "Increase the via or pad drill diameter to meet the selected fabricator's standard mechanical drill minimum.",
        config_example: "[dfm.overrides]\nmin_pth_drill_mm = 0.30\nmin_npth_drill_mm = 0.50",
    },
    RuleCatalogEntry {
        id: "DFM-004",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Annular ring width below fab limit",
        rationale: "Narrow annular rings suffer drill breakout due to normal mechanical registration tolerances, severing trace-to-barrel connections.",
        detection: "Evaluates every Via and PTH pad on every copper layer where it has copper, computing exact minimum distance from effective drill contour (inflated by drill_toolsize_offset_nm / 2) to the per-layer padstack copper contour.",
        thresholds_and_equations: "Separate PTH vs via limits. Eurocircuits applies +0.100 mm TOOLSIZE offset strictly paired with its 0.125 mm OAR limit. JLCPCB 2L: PTH 0.180 mm (warn 0.254 mm), via 0.130 mm (warn 0.150 mm).",
        remediation: "Enlarge the pad/via copper diameter or reduce the drill hole size so the annular ring meets the fabricator limit on every copper layer.",
        config_example: "[dfm.overrides]\nmin_pth_annular_ring_mm = 0.18\nmin_via_annular_ring_mm = 0.13",
    },
    RuleCatalogEntry {
        id: "DFM-005",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Copper-to-board-edge / cutout clearance violation",
        rationale: "Copper too close to routed Edge.Cuts outlines or internal slots gets torn, exposed, or shorted during depanelization and V-scoring.",
        detection: "Queries the Edge.Cuts R*-tree against all per-layer copper primitives (tracks, pads, vias, copper graphics, zone rings) while exempting castellated holes and tagged edge-connector fingers.",
        thresholds_and_equations: "Examples: jlcpcb/pcbway 0.300 mm; oshpark 0.381 mm (15 mil); eurocircuits 0.250 mm.",
        remediation: "Pull copper pours, tracks, or pads back from Edge.Cuts by at least the fabricator's copper-to-edge minimum.",
        config_example: "[dfm.overrides]\nmin_copper_to_edge_mm = 0.35",
    },
    RuleCatalogEntry {
        id: "DFM-006",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Hole-to-hole drill edge spacing violation",
        rationale: "Drill holes placed too closely fracture the fiberglass web between barrels, and overlapping drills snap CNC carbide drill bits.",
        detection: "Queries the Drill R*-tree for every distinct hole pair (round or rotated oval/slotted capsule, invariant to pad copper offsets) and computes exact edge-to-edge separation.",
        thresholds_and_equations: "d_edge <= 0 -> overlapping drill error; d_edge < min_hole_to_hole_nm (0.254 mm standard, 0.250 mm Eurocircuits) -> error.",
        remediation: "Separate the adjacent vias or through-hole pads so drill wall-to-wall clearance exceeds the fab minimum.",
        config_example: "[dfm.overrides]\nmin_hole_to_hole_mm = 0.254",
    },
    RuleCatalogEntry {
        id: "DFM-007",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Solder mask dam / sliver too narrow between pads",
        rationale: "Thin solder mask slivers between adjacent different-net pads flake off during developing and leave exposed copper prone to solder bridging during reflow.",
        detection: "Computes exposed F.Mask/B.Mask pad openings and queries the R*-tree for different-net pairs separated by 0 < d_dam < min_solder_mask_dam_nm (emitting info for intentionally ganged fine-pitch mask openings).",
        thresholds_and_equations: "Defaults: 0.100 mm (0.1016 mm OSH Park). Set flag_ganged_mask = true to escalate merged fine-pitch openings.",
        remediation: "Reduce solder mask expansion margin, narrow pads slightly, or intentionally gang-open the mask on fine-pitch IC leads.",
        config_example: "[rules.\"DFM-007\"]\nflag_ganged_mask = false",
    },
    RuleCatalogEntry {
        id: "DFM-008",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Silkscreen over exposed pad or illegible stroke/text size",
        rationale: "Silkscreen ink printed over solder pads contaminates solder joints; ultra-thin strokes or tiny text smudge into unreadable blobs.",
        detection: "Checks visible F.SilkS/B.SilkS strokes and text (respecting hide yes) against matching-side exposed solder mask openings and minimum stroke/text height limits.",
        thresholds_and_equations: "JLCPCB standard stroke/height >= 0.15/1.0 mm, high-precision >= 0.10/0.8 mm. Both use 0.15 mm silk-to-pad clearance. Other manufacturers use their profile limits.",
        remediation: "Move silkscreen references off exposed pads and increase stroke width / text height to meet fabricator legibility limits.",
        config_example: "[dfm]\nfab = \"jlcpcb\"\nsilkscreen = \"high-precision\"",
    },
    RuleCatalogEntry {
        id: "DFM-009",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Acute copper trace junction angle (acid-trap etch risk)",
        rationale: "Sharp acute copper corners trap chemical etchant during fabrication and can corrode traces over time.",
        detection: "Inspects per-layer net copper vertices where straight tracks meet or enter rectangular pads at angle < min_angle_deg, ignoring KiCad teardrops and discretized arc chords.",
        thresholds_and_equations: "Default min_angle_deg = 60.0 degrees.",
        remediation: "Re-route the junction using 90-degree or 135-degree (45-degree mitered) entry angles.",
        config_example: "[rules.\"DFM-009\"]\nmin_angle_deg = 60.0",
    },
    RuleCatalogEntry {
        id: "DFM-010",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "Small SMD passive asymmetric pad thermal relief (tombstoning risk)",
        rationale: "During reflow soldering of 0201/0402/0603 passives, a pad tied solidly to a large copper plane melts later than an opposite pad on a thin trace, causing surface tension to stand the part upright.",
        detection: "Identifies 2-pad SMD passives (span <= 2.4 mm) and compares connected copper mass within 1.5 mm of each pad for solid-pour or >= 3x width asymmetry against a <= 0.30 mm trace.",
        thresholds_and_equations: "Defaults: max_package_span_mm = 2.4 mm, max_copper_width_ratio = 3.0.",
        remediation: "Enable thermal relief spokes on the ground/power pour connection or balance trace widths entering both pads.",
        config_example: "[rules.\"DFM-010\"]\nseverity = \"warning\"\nmax_package_span_mm = 2.4\nmax_copper_width_ratio = 3.0",
    },
    RuleCatalogEntry {
        id: "DFM-011",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Unfilled via-in-pad on standard non-VIPPO fab profile",
        rationale: "Open vias inside standard SMD pads wick molten solder away into the barrel during reflow, causing starved or open solder joints unless costly plugged/plated VIPPO is ordered.",
        detection: "When profile.allow_via_in_pad == false, flags vias whose drill overlaps an SMD pad while exempting large central IC thermal exposed pads (>= 4.0 mm^2).",
        thresholds_and_equations: "Default exempt_thermal_pad_min_area_mm2 = 4.0 mm^2.",
        remediation: "Offset the via outside the SMD pad using a short dog-bone trace, or switch to a VIPPO-capable custom fab profile.",
        config_example: "[rules.\"DFM-011\"]\nexempt_thermal_pad_min_area_mm2 = 4.0",
    },
    RuleCatalogEntry {
        id: "DFM-012",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "Unclosed, malformed, or duplicate Edge.Cuts board outline",
        rationale: "Fabricators cannot generate CNC routing toolpaths from missing, open, duplicated, or self-intersecting Edge.Cuts outlines.",
        detection: "Validates stitched Edge.Cuts topology across board (gr_*) and footprint (fp_*) primitives including lines, arcs, rectangles, polygons, and cubic Beziers.",
        thresholds_and_equations: "Endpoint snap tolerance = 0.010 mm (10_000 nm). Fails on zero Edge.Cuts primitives, open gaps > 0.01 mm, duplicate segments, or self-intersections.",
        remediation: "Close the dangling Edge.Cuts endpoints cleanly on the grid and remove duplicate or overlapping outline segments.",
        config_example: "[rules.\"DFM-012\"]\nseverity = \"error\"",
    },
    // ── Engine 3: Open-Physics Thermal Trace & Via Engine (THM-001 .. THM-005) ────────────
    RuleCatalogEntry {
        id: "THM-001",
        engine: "thm",
        engine_name: "Open-Physics Thermal Engine",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::High,
        summary: "Trace segment temperature rise (delta-T) exceeds conservative budget",
        rationale: "Carrying high DC current through an undersized copper trace causes excessive Joule heating (I^2 * R), risking delamination, solder fatigue, or board charring.",
        detection: "Subtracts wider same-layer same-net copper pours via exact integer polygon booleans to find segmentation-invariant exposed intervals, resolves series-trunk vs multi-branch topology (exempting high-Z sense stubs), and computes steady-state delta-T via deterministic pure-Rust libm.",
        thresholds_and_equations: "Open classical steady-state model (no proprietary IPC-2152 tables):\n  A_mil2 = (W_mm * t_cu_mm) / 0.00064516\n  delta_T = (I / (k * A_mil2^0.725))^(1 / 0.44)\n  Defaults: k_ext = 0.048 (F.Cu/B.Cu), k_int = 0.024 (In*.Cu), max_temp_rise_c = 20.0 C, min_exposed_length_mm = 0.50 mm.\n  rho(T) = 1.724e-8 * (1 + 0.00393 * (T - 20 C)) Ohm*m; R = rho(T) * L_m / A_m2; P = I^2 * R. T = ambient + delta_T. Required area in mil^2 is (I / (k * delta_T_limit^0.44))^(1/0.725).",
        remediation: "Widen the highlighted exposed trace chain to at least required_width_mm, use heavier copper (2 oz), or pour a wider polygon over the path.",
        config_example: "[thermal]\nmax_temp_rise_c = 20.0\nk_external = 0.048\nk_internal = 0.024\n\n[nets.\"+5V_VBUS\"]\ncurrent_a = 2.5\nsource_refs = [\"J1\"]",
    },
    RuleCatalogEntry {
        id: "THM-002",
        engine: "thm",
        engine_name: "Open-Physics Thermal Engine",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::High,
        summary: "Net DC voltage drop (IR drop) exceeds budget",
        rationale: "Long or narrow power routes accumulate series resistance that drops supply voltage below IC minimum operating margins at full load.",
        detection: "Computes effective copper resistance R(T) on the net's 1D track+via network using nodal conductance solve (G*v = i) for parallel paths or certified bounds when source/load roles are ambiguous.",
        thresholds_and_equations: "rho(T) = 1.724e-8 * [1 + 0.00393 * (T - 20 C)] Ohm*m; R(T) = rho(T) * L / A; V_drop = I * R(T). For parallel branches, solve the grounded conductance network at the branch operating temperatures. Pads and connected pours are ideal contacts in this 1D model.\nDefaults: max_ir_drop_percent = 3.0%, max_ir_drop_mv = 100.0 mV.",
        remediation: "Widen the power distribution traces, shorten the route between source and load, or add parallel copper pours/vias.",
        config_example: "[thermal]\nmax_ir_drop_percent = 3.0\nmax_ir_drop_mv = 100.0",
    },
    RuleCatalogEntry {
        id: "THM-003",
        engine: "thm",
        engine_name: "Open-Physics Thermal Engine",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::High,
        summary: "High-current net narrow trace neck-down bottleneck",
        rationale: "A single accidentally thin trace segment inserted along an otherwise wide power bus becomes a localized hotspot and voltage-drop choke point.",
        detection: "Applies to nets with declared I >= 0.5 A or wide KiCad netclasses (nominal track width >= 0.50 mm). Merges contiguous exposed narrow intervals (W < 0.5 * W_nom) before comparing against min_neckdown_length_mm.",
        thresholds_and_equations: "W < 0.5 * W_nom over merged exposed length > 1.0 mm (exempt when known current I is thermally adequate at W; warning for geometry-only unknown-current wide netclasses).",
        remediation: "Widen the necked-down segment to match the rest of the power bus or verify the branch only feeds a low-current sense load.",
        config_example: "[rules.\"THM-003\"]\nmin_neckdown_length_mm = 1.0",
    },
    RuleCatalogEntry {
        id: "THM-004",
        engine: "thm",
        engine_name: "Open-Physics Thermal Engine",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::High,
        summary: "Via / layer-transition current bottleneck",
        rationale: "A single thin-plated via barrel has a much smaller copper cross-section than a wide power trace and can overheat or fuse open under multi-amp currents.",
        detection: "Builds a layer-contracted copper-region graph and groups parallel vias within via_cluster_radius_mm ONLY when they bridge the exact same pair of conductive regions (never summing series down-and-back vias).",
        thresholds_and_equations: "A_via = pi * (D_hole * t_plate + t_plate^2) (default t_plate = 20 um).\nI_via = 0.048 * (A_via_mm2/0.00064516)^0.725 * delta_T_limit^0.44; R_via = rho(T) * barrel_length / A_via (SI).\nCluster rating: I_cluster = eta(N) * sum(I_via,i), eta(1)=1.0, eta(2)=0.90, eta(>=3)=0.85; cluster radius = 3.0 mm.",
        remediation: "Add parallel stitching vias bridging the exact same source and destination copper regions (at least recommended_via_count total).",
        config_example: "[project]\ndefault_via_plating_um = 20.0\n\n[rules.\"THM-004\"]\nvia_cluster_radius_mm = 3.0",
    },
    RuleCatalogEntry {
        id: "THM-005",
        engine: "thm",
        engine_name: "Open-Physics Thermal Engine",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Info,
        confidence: Confidence::Medium,
        summary: "Power net missing current annotation (advisory)",
        rationale: "BoardProof never guesses arbitrary currents on power rails. Listing unannotated power nets helps engineers declare realistic rail currents for thermal verification.",
        detection: "Collects detected PowerRail nets that have no current declared in [nets.*], [net_classes.*], or inline net-name suffixes (_3A, _500mA) and emits one consolidated info diagnostic.",
        thresholds_and_equations: "Inline net-name suffix pattern: _(?P<val>\\d+(?:\\.\\d+)?)(?P<unit>mA|A)$ when thermal.parse_net_name_currents = true.",
        remediation: "Declare expected steady-state current_a (and optional source_refs / max_voltage_v) under [nets.\"<name>\"] in boardproof.toml.",
        config_example: "[rules.\"THM-005\"]\nseverity = \"info\"",
    },
    // ── Engine 4: 2-Layer Ground-Pour Return-Path Analyzer (RP-001 .. RP-004) ─────────────
    RuleCatalogEntry {
        id: "RP-001",
        engine: "rp",
        engine_name: "2-Layer Return-Path Analyzer",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Error,
        confidence: Confidence::Exact,
        summary: "High-speed trace crosses a split or void in opposite-side ground pour",
        rationale: "High-frequency signal return currents flow directly beneath the signal trace on the opposite copper layer. Crossing a cut, slot, domain split, or floating copper void forces return current into a wide radiating loop, causing EMI failures and signal ringing.",
        detection: "Projects each target high-speed trace centerline onto terminal-connected opposite-layer ground islands (preserving distinct GND/AGND/DGND identities and excluding floating islands), merges continuous uncovered intervals, trims pad_escape_margin_mm, and classifies gap_topology and split_type.",
        thresholds_and_equations: "Applies to 2-copper-layer boards (skipped cleanly on 4+L). Defaults: min_split_crossing_mm = 0.90 mm, pad_escape_margin_mm = 1.0 mm, optional edge_proximity_margin_mm = 0.0 mm.",
        remediation: "Reroute opposite-side crossing tracks away from the high-speed signal, bridge the ground pour beneath the crossing, or tie split domains cleanly.",
        config_example: "[return_path]\nauto_detect_nets = true\nreference_nets = [\"GND\", \"DGND\", \"AGND\"]\nmin_split_crossing_mm = 0.90\npad_escape_margin_mm = 1.0",
    },
    RuleCatalogEntry {
        id: "RP-002",
        engine: "rp",
        engine_name: "2-Layer Return-Path Analyzer",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Return-path detour loop area / detour length exceeds threshold",
        rationale: "Radiated EMI scales proportionally with enclosed signal-to-return current loop area. Long opposite-layer cuts create slot antennas even when the gap width itself is small.",
        detection: "For each interior RP-001 crossing, checks global Reference Connectivity Graph reachability first (proving disconnected islands) and runs a lazy bounded Dijkstra detour search to measure shortest return length L_ret and Shoelace loop area A_loop.",
        thresholds_and_equations: "Defaults: max_detour_length_mm = 10.0 mm, max_detour_search_mm = 40.0 mm, max_loop_area_mm2 = 15.0 mm^2 (warning), error_loop_area_mm2 = 50.0 mm^2 (error).",
        remediation: "Place a return-path bridge trace or stitching via pair right beside the signal crossing to collapse the enclosed return loop.",
        config_example: "[return_path]\nmax_detour_length_mm = 10.0\nmax_detour_search_mm = 40.0\nmax_loop_area_mm2 = 15.0\nerror_loop_area_mm2 = 50.0",
    },
    RuleCatalogEntry {
        id: "RP-003",
        engine: "rp",
        engine_name: "2-Layer Return-Path Analyzer",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "High-speed trace lacks continuous opposite-side ground reference coverage",
        rationale: "Traces routed over large unpoured regions or stale/unfilled ground zones lack controlled impedance and low-inductance return paths.",
        detection: "Computes each high-speed net's opposite-side coverage ratio over its single primary connected ground net (and also checks for unfilled or stale cached ground zone fills).",
        thresholds_and_equations: "Defaults: min_coverage_pct = 80.0% for nets >= 10.0 mm (excluding 1.0 mm pad escape). Unfilled or stale cached ground fills emit an immediate RP-003 advisory.",
        remediation: "Pour and refill (press B in KiCad) a continuous ground zone on the opposite copper layer covering at least 80% of the high-speed signal.",
        config_example: "[return_path]\nmin_coverage_pct = 80.0\n\n[rules.\"RP-003\"]\nmin_net_length_mm = 10.0",
    },
    RuleCatalogEntry {
        id: "RP-004",
        engine: "rp",
        engine_name: "2-Layer Return-Path Analyzer",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "2-layer differential pair asymmetric split crossing or length mismatch",
        rationale: "Intra-pair skew or one leg crossing a ground split while its partner stays over solid ground converts differential signals into common-mode EMI.",
        detection: "Detects differential pairs by KiCad naming conventions (*_P/*_N, *+/*-, *_DP/*_DM, CANH/CANL) or [[return_path.diff_pairs]], checking intra-pair copper length delta and asymmetric RP-001 split crossings.",
        thresholds_and_equations: "Default max_length_mismatch_mm = 2.5 mm (configurable per pair in [[return_path.diff_pairs]]).",
        remediation: "Length-match the differential pair legs within max_length_mismatch_mm and keep both legs routed symmetrically over continuous ground.",
        config_example: "[[return_path.diff_pairs]]\npos = \"USB_D+\"\nneg = \"USB_D-\"\nmax_length_mismatch_mm = 2.5",
    },
    RuleCatalogEntry {
        id: "DFM-PROFILE",
        engine: "dfm",
        engine_name: "Multi-Fab Pre-Flight DFM",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Fabricator profile applicability or stackup mismatch",
        rationale: "Fabricator capabilities depend strictly on copper layer count and outer copper weight (e.g., 2-layer 1 oz vs 2 oz vs 4-layer). Applying an incompatible profile produces misleading pass/fail verdicts.",
        detection: "With no manufacturer or profile selected, BoardProof adds a project note only. A selected manufacturer with no compatible profile or an explicit profile with a layer mismatch produces an informational diagnostic. Measured outer copper thicker than the selected profile allows produces a warning.",
        thresholds_and_equations: "An explicit layer mismatch skips DFM-001 through DFM-007 and DFM-011 unless [dfm].allow_layer_mismatch or --force-fab-profile is enabled. DFM-008 requires a resolved profile even when the layers differ. DFM-009, DFM-010 and DFM-012 run independently of profile selection.",
        remediation: "Select a matching manufacturer with --fab / [dfm].fab, choose a compatible profile with --fab-profile, or define a matching custom profile under [dfm.custom_profiles.<id>].",
        config_example: "[dfm]\nfab = \"jlcpcb\"\nsilkscreen = \"standard\"\nallow_layer_mismatch = false",
    },
    RuleCatalogEntry {
        id: "WAIVER-EXPIRED",
        engine: "config",
        engine_name: "Waiver audit",
        domain: RuleDomain::Config,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Configured waiver has expired",
        rationale: "Time-bounded waivers prevent temporary prototype exceptions from silently remaining active forever in production hardware revisions.",
        detection: "Evaluates every [[waivers]] entry with an ISO-8601 expires date (YYYY-MM-DD) against the run's effective date (--as-of or current UTC date) and emits WAIVER-EXPIRED when effective_date > expires.",
        thresholds_and_equations: "Waiver is expired when as_of_date > expires (strictly after the expiry date). Pass --as-of YYYY-MM-DD in CI for bit-for-bit reproducible evaluation of dated waivers.",
        remediation: "Re-evaluate the underlying finding: fix the hardware issue and remove the waiver, or extend the expires date with an updated engineering justification.",
        config_example: "[[waivers]]\nrule = \"DFM-011\"\nrefs = [\"U1\"]\nreason = \"Thermal pad vias approved for current prototype build.\"\nexpires = \"2027-12-31\"",
    },
    RuleCatalogEntry {
        id: "WAIVER-UNUSED",
        engine: "config",
        engine_name: "Waiver audit",
        domain: RuleDomain::Config,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Configured waiver matched zero diagnostics",
        rationale: "Stale waivers left behind after a board fix or refdes rename obscure audit trails and can accidentally silence unrelated future defects.",
        detection: "When --strict-waivers is enabled, inspects all active (non-expired) [[waivers]] entries in boardproof.toml that matched zero diagnostics during the run.",
        thresholds_and_equations: "Triggered only when --strict-waivers is active and an unexpired waiver matches 0 diagnostics in the evaluated variant.",
        remediation: "Remove obsolete [[waivers]] entries from boardproof.toml or verify that their rule, refs, nets, layer, variant, and fingerprint selectors match the intended finding.",
        config_example: "[[waivers]]\nrule = \"RP-001\"\nnets = [\"USB_D+\"]\nreason = \"Verified return bridge on connector shield pad.\"",
    },
];

/// Complete registry, including profile and waiver diagnostics.
pub const fn all_rule_catalog() -> &'static [RuleCatalogEntry] {
    RULE_CATALOG
}

/// Look up a diagnostic by canonical ID.
pub fn find_rule_catalog(id: &str) -> Option<&'static RuleCatalogEntry> {
    RULE_CATALOG
        .iter()
        .find(|rule| rule.id.eq_ignore_ascii_case(id.trim()))
}

/// Suggest a nearby registered ID.
pub fn suggest_rule_id(id: &str) -> Option<&'static str> {
    let ids: Vec<_> = RULE_CATALOG.iter().map(|r| r.id).collect();
    suggest_closest(id, &ids)
}

/// Look up metadata for emitted results.
pub fn find_rule_descriptor(id: &str) -> Option<RuleDescriptor> {
    find_rule_catalog(id).map(RuleCatalogEntry::as_descriptor)
}

/// Selectable IDs. Waiver-audit results are emitted after waiver matching.
pub static SELECTABLE_IDS: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| {
        RULE_CATALOG
            .iter()
            .filter(|r| r.domain != RuleDomain::Config)
            .map(|r| r.id)
            .collect()
    });
