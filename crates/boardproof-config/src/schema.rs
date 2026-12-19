//! Complete typed `boardproof.toml` configuration schema (`schema_version = 1`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use crate::catalog::SELECTABLE_IDS as ALL_RULE_IDS;

/// Canonical list of all 4 core verification engine IDs.
pub const ALL_ENGINE_IDS: [&str; 4] = ["dfm", "ee", "rp", "thm"];

/// Supported configuration schema version.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

fn default_schema_version() -> u32 {
    SUPPORTED_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

/// Bulk copper resistivity in ohm-metres at the supplied Celsius temperature.
pub fn copper_resistivity_ohm_m(temp_c: f64) -> f64 {
    1.724e-8 * (1.0 + 0.00393 * (temp_c - 20.0))
}

fn default_ambient_temp_c() -> f64 {
    25.0
}

fn default_via_plating_um() -> f64 {
    20.0
}

fn default_max_temp_rise_c() -> f64 {
    20.0
}

fn default_max_ir_drop_percent() -> f64 {
    3.0
}

fn default_max_ir_drop_mv() -> f64 {
    100.0
}

fn default_k_external() -> f64 {
    0.048
}

fn default_k_internal() -> f64 {
    0.024
}

fn default_min_split_crossing_mm() -> f64 {
    0.90
}

fn default_pad_escape_margin_mm() -> f64 {
    1.0
}

fn default_max_detour_length_mm() -> f64 {
    10.0
}

fn default_max_detour_search_mm() -> f64 {
    40.0
}

fn default_max_loop_area_mm2() -> f64 {
    15.0
}

fn default_error_loop_area_mm2() -> f64 {
    50.0
}

fn default_min_coverage_pct() -> f64 {
    80.0
}

fn default_diff_pair_mismatch_mm() -> f64 {
    2.5
}

fn default_applicable_layers() -> Vec<u8> {
    vec![2]
}

/// Top-level `boardproof.toml` document (`schema_version = 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoardProofConfig {
    /// Configuration schema version (must be `1`).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Project entry point, variant, and ambient board parameters.
    #[serde(default)]
    pub project: ProjectConfig,
    /// Multi-fab DFM profile selection, overrides, and custom profiles.
    #[serde(default)]
    pub dfm: DfmConfig,
    /// Open-physics thermal trace and via settings.
    #[serde(default)]
    pub thermal: ThermalConfig,
    /// 2-layer ground-pour return-path analyzer settings.
    #[serde(default)]
    pub return_path: ReturnPathTomlConfig,
    /// Explicit per-net electrical annotations (`[nets."<name>"]`).
    #[serde(default)]
    pub nets: BTreeMap<String, NetConfig>,
    /// Net-class electrical annotations (`[net_classes."<name>"]`).
    #[serde(default)]
    pub net_classes: BTreeMap<String, NetClassConfig>,
    /// Per-component semantic overrides (`[components."<ref>"]`).
    #[serde(default)]
    pub components: BTreeMap<String, ComponentConfig>,
    /// Per-rule severity and threshold overrides (`[rules."<RULE_ID>"]`).
    #[serde(default)]
    pub rules: BTreeMap<String, RuleOverrideConfig>,
    /// Auditable rule suppression waivers (`[[waivers]]`).
    #[serde(default)]
    pub waivers: Vec<WaiverRule>,
    /// Validated additive top-level extension sections populated when loading with a [`crate::ConfigSchemaRegistry`].
    #[serde(skip)]
    pub extensions: BTreeMap<String, toml::Value>,
}

impl Default for BoardProofConfig {
    fn default() -> Self {
        Self {
            schema_version: SUPPORTED_SCHEMA_VERSION,
            project: ProjectConfig::default(),
            dfm: DfmConfig::default(),
            thermal: ThermalConfig::default(),
            return_path: ReturnPathTomlConfig::default(),
            nets: BTreeMap::new(),
            net_classes: BTreeMap::new(),
            components: BTreeMap::new(),
            rules: BTreeMap::new(),
            waivers: Vec::new(),
            extensions: BTreeMap::new(),
        }
    }
}

/// `[project]` section of `boardproof.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    /// Optional KiCad project/board entry file path resolved relative to the config file directory.
    #[serde(default)]
    pub entry: Option<String>,
    /// Optional KiCad 10 Design Variant to evaluate (defaults to `"default"`).
    #[serde(default)]
    pub variant: Option<String>,
    /// Ambient board temperature in degrees Celsius (default: `25.0`).
    #[serde(default = "default_ambient_temp_c")]
    pub ambient_temp_c: f64,
    /// Default plated via barrel copper thickness in micrometers (default: `20.0`).
    #[serde(default = "default_via_plating_um")]
    pub default_via_plating_um: f64,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            entry: None,
            variant: None,
            ambient_temp_c: default_ambient_temp_c(),
            default_via_plating_um: default_via_plating_um(),
        }
    }
}

/// Single fabricator profile string or list of profile IDs for independent multi-fab evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FabProfileSelection {
    /// Single fabricator profile ID.
    Single(String),
    /// Multiple fabricator profile IDs evaluated independently.
    Multiple(Vec<String>),
}

impl FabProfileSelection {
    /// Normalize selection into an ordered list of profile IDs.
    #[must_use]
    pub fn into_vec(self) -> Vec<String> {
        match self {
            Self::Single(id) => vec![id],
            Self::Multiple(ids) => ids,
        }
    }

    /// Borrow selection as a list of profile IDs.
    #[must_use]
    pub fn as_vec(&self) -> Vec<String> {
        match self {
            Self::Single(id) => vec![id.clone()],
            Self::Multiple(ids) => ids.clone(),
        }
    }
}

/// Manufacturer whose built-in profiles can be matched to a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Fab {
    Jlcpcb,
    Pcbway,
    Oshpark,
    Eurocircuits,
}

impl Fab {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Jlcpcb => "jlcpcb",
            Self::Pcbway => "pcbway",
            Self::Oshpark => "oshpark",
            Self::Eurocircuits => "eurocircuits",
        }
    }
}

impl std::str::FromStr for Fab {
    type Err = serde::de::value::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::deserialize(serde::de::value::StrDeserializer::new(s))
    }
}

/// Ordered legend printing process. Standard uses the profile's native limits.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Silkscreen {
    #[default]
    Standard,
    HighPrecision,
}

impl Silkscreen {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::HighPrecision => "high-precision",
        }
    }
}

impl std::str::FromStr for Silkscreen {
    type Err = serde::de::value::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::deserialize(serde::de::value::StrDeserializer::new(s))
    }
}

/// `[dfm]` section of `boardproof.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DfmConfig {
    /// Manufacturer for automatic stackup matching.
    pub fab: Option<Fab>,
    /// Silkscreen process selected for the order.
    #[serde(default)]
    pub silkscreen: Silkscreen,
    /// Explicit profile or list, mutually exclusive with fab.
    #[serde(default)]
    pub fab_profile: Option<FabProfileSelection>,
    /// Force fab-tier DFM checks even when board layer count mismatches profile `applicable_layers`.
    #[serde(default)]
    pub allow_layer_mismatch: bool,
    /// Fine-grained parameter overrides applied on top of selected fab profile(s).
    #[serde(default)]
    pub overrides: DfmOverrides,
    /// User-defined fabricator capability profiles (`[dfm.custom_profiles."<name>"]`).
    #[serde(default)]
    pub custom_profiles: BTreeMap<String, CustomFabProfile>,
}

/// `[dfm.overrides]` fine-grained capability overrides in millimeters.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DfmOverrides {
    /// Override minimum copper trace width (mm).
    pub min_trace_width_mm: Option<f64>,
    /// Override recommended copper trace width warning threshold (mm).
    pub recommended_trace_width_mm: Option<f64>,
    /// Override minimum copper-to-copper spacing (mm).
    pub min_copper_spacing_mm: Option<f64>,
    /// Override recommended copper-to-copper spacing warning threshold (mm).
    pub recommended_copper_spacing_mm: Option<f64>,
    /// Override minimum PTH/via drill diameter (mm).
    pub min_pth_drill_mm: Option<f64>,
    /// Override recommended PTH/via drill diameter warning threshold (mm).
    pub recommended_pth_drill_mm: Option<f64>,
    /// Override minimum NPTH drill diameter (mm).
    pub min_npth_drill_mm: Option<f64>,
    /// Override minimum plated slot width (mm).
    pub min_slot_width_mm: Option<f64>,
    /// Override minimum non-plated milled slot width (mm).
    pub min_npth_slot_width_mm: Option<f64>,
    /// Override minimum PTH pad annular ring width (mm).
    pub min_pth_annular_ring_mm: Option<f64>,
    /// Override recommended PTH pad annular ring width (mm).
    pub recommended_pth_annular_ring_mm: Option<f64>,
    /// Override minimum via annular ring width (mm).
    pub min_via_annular_ring_mm: Option<f64>,
    /// Override recommended via annular ring width (mm).
    pub recommended_via_annular_ring_mm: Option<f64>,
    /// Override finished-hole-to-production-drill toolsize offset (mm).
    pub drill_toolsize_offset_mm: Option<f64>,
    /// Override minimum copper-to-board-edge clearance (mm).
    pub min_copper_to_edge_mm: Option<f64>,
    /// Override minimum hole-to-hole drill edge spacing (mm).
    pub min_hole_to_hole_mm: Option<f64>,
    /// Override minimum solder mask dam / sliver width (mm).
    pub min_solder_mask_dam_mm: Option<f64>,
    /// Override minimum silkscreen stroke width (mm).
    pub min_silkscreen_stroke_mm: Option<f64>,
    /// Override minimum silkscreen text height (mm).
    pub min_silkscreen_text_height_mm: Option<f64>,
    /// Override minimum silkscreen-to-pad clearance (mm).
    pub min_silkscreen_to_pad_mm: Option<f64>,
    /// Override whether via-in-pad (VIPPO) is allowed without warning.
    pub allow_via_in_pad: Option<bool>,
}

/// `[dfm.custom_profiles."<name>"]` custom fabricator capability profile definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CustomFabProfile {
    /// Copper layer counts this custom profile applies to (default: `[2]`).
    #[serde(default = "default_applicable_layers")]
    pub applicable_layers: Vec<u8>,
    /// Optional outer copper weight in oz/ft² (e.g. `1.0`, `2.0`).
    pub applicable_copper_oz: Option<f64>,
    /// Human-readable specification source description.
    pub source: Option<String>,
    /// Optional URL to the fabricator capability sheet.
    pub source_url: Option<String>,
    /// Revision date or label (alias for `spec_revision_date`).
    pub revision: Option<String>,
    /// Specification revision date (`YYYY-MM-DD`).
    pub spec_revision_date: Option<String>,
    /// Minimum trace width (mm).
    pub min_trace_width_mm: f64,
    /// Optional recommended trace width warning threshold (mm).
    pub recommended_trace_width_mm: Option<f64>,
    /// Minimum copper-to-copper spacing (mm).
    pub min_copper_spacing_mm: f64,
    /// Optional recommended copper-to-copper spacing warning threshold (mm).
    pub recommended_copper_spacing_mm: Option<f64>,
    /// Minimum PTH/via drill diameter (mm).
    pub min_pth_drill_mm: f64,
    /// Optional recommended PTH/via drill diameter warning threshold (mm).
    pub recommended_pth_drill_mm: Option<f64>,
    /// Optional minimum NPTH drill diameter (mm).
    pub min_npth_drill_mm: Option<f64>,
    /// Optional minimum plated slot width (mm).
    pub min_slot_width_mm: Option<f64>,
    /// Optional minimum non-plated slot width (mm).
    pub min_npth_slot_width_mm: Option<f64>,
    /// Minimum component PTH annular ring width (mm).
    pub min_pth_annular_ring_mm: f64,
    /// Optional recommended PTH annular ring width (mm).
    pub recommended_pth_annular_ring_mm: Option<f64>,
    /// Optional minimum via annular ring width (mm; defaults to `min_pth_annular_ring_mm`).
    pub min_via_annular_ring_mm: Option<f64>,
    /// Optional recommended via annular ring width (mm).
    pub recommended_via_annular_ring_mm: Option<f64>,
    /// Optional drill-to-toolsize offset (mm; default `0.0`).
    pub drill_toolsize_offset_mm: Option<f64>,
    /// Optional minimum copper-to-edge clearance (mm).
    pub min_copper_to_edge_mm: Option<f64>,
    /// Optional minimum hole-to-hole edge spacing (mm).
    pub min_hole_to_hole_mm: Option<f64>,
    /// Optional minimum solder mask dam width (mm).
    pub min_solder_mask_dam_mm: Option<f64>,
    /// Optional minimum silkscreen stroke width (mm).
    pub min_silkscreen_stroke_mm: Option<f64>,
    /// Optional minimum silkscreen text height (mm).
    pub min_silkscreen_text_height_mm: Option<f64>,
    /// Optional minimum silkscreen-to-pad clearance (mm).
    pub min_silkscreen_to_pad_mm: Option<f64>,
    /// Optional via-in-pad allowance (default: `false`).
    pub allow_via_in_pad: Option<bool>,
}

/// `[thermal]` section of `boardproof.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ThermalConfig {
    /// Maximum allowable steady-state temperature rise in °C (default: `20.0`).
    #[serde(default = "default_max_temp_rise_c")]
    pub max_temp_rise_c: f64,
    /// Maximum allowable DC IR voltage drop percentage of rail voltage (default: `3.0`).
    #[serde(default = "default_max_ir_drop_percent")]
    pub max_ir_drop_percent: f64,
    /// Maximum allowable absolute DC IR voltage drop in millivolts (default: `100.0`).
    #[serde(default = "default_max_ir_drop_mv")]
    pub max_ir_drop_mv: f64,
    /// External-layer open classical power-law constant (default: `0.048`).
    #[serde(default = "default_k_external")]
    pub k_external: f64,
    /// Internal-layer open classical power-law constant (default: `0.024`).
    #[serde(default = "default_k_internal")]
    pub k_internal: f64,
    /// Enable parsing inline net-name current suffixes such as `_3A` or `_2500mA` (default: `true`).
    #[serde(default = "default_true")]
    pub parse_net_name_currents: bool,
}

impl Default for ThermalConfig {
    fn default() -> Self {
        Self {
            max_temp_rise_c: default_max_temp_rise_c(),
            max_ir_drop_percent: default_max_ir_drop_percent(),
            max_ir_drop_mv: default_max_ir_drop_mv(),
            k_external: default_k_external(),
            k_internal: default_k_internal(),
            parse_net_name_currents: true,
        }
    }
}

/// `[[return_path.diff_pairs]]` explicit differential pair entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffPairConfig {
    /// Positive leg net name (e.g. `"USB_D+"`).
    pub pos: String,
    /// Negative leg net name (e.g. `"USB_D-"`).
    pub neg: String,
    /// Maximum allowed intra-pair length mismatch in millimeters (default: `2.5`).
    #[serde(default = "default_diff_pair_mismatch_mm")]
    pub max_length_mismatch_mm: f64,
}

/// `[return_path]` section in `boardproof.toml` (millimeter user-facing units).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReturnPathTomlConfig {
    /// Automatically detect high-speed/clock/USB nets by name and role (default: `true`).
    #[serde(default = "default_true")]
    pub auto_detect_nets: bool,
    /// Explicit reference ground net names (distinct domain identities preserved; never unioned).
    #[serde(default)]
    pub reference_nets: Vec<String>,
    /// Explicit high-speed signal net names to analyze.
    #[serde(default)]
    pub high_speed_nets: Vec<String>,
    /// Explicit KiCad net class names treated as high-speed signals.
    #[serde(default)]
    pub high_speed_net_classes: Vec<String>,
    /// Signal net names explicitly excluded from return-path analysis.
    #[serde(default)]
    pub ignore_nets: Vec<String>,
    /// Minimum uncovered split crossing length in millimeters before reporting `RP-001` (default: `0.90`).
    #[serde(default = "default_min_split_crossing_mm")]
    pub min_split_crossing_mm: f64,
    /// Distance around component pads ignored as pad escape in millimeters (default: `1.0`).
    #[serde(default = "default_pad_escape_margin_mm")]
    pub pad_escape_margin_mm: f64,
    /// Optional lateral pour-edge proximity warning margin in millimeters (default: `0.0`, disabled).
    #[serde(default)]
    pub edge_proximity_margin_mm: f64,
    /// Maximum acceptable return-path detour length in millimeters for `RP-002` (default: `10.0`).
    #[serde(default = "default_max_detour_length_mm")]
    pub max_detour_length_mm: f64,
    /// Maximum Dijkstra search bound for `RP-002` in millimeters (default: `40.0`).
    #[serde(default = "default_max_detour_search_mm")]
    pub max_detour_search_mm: f64,
    /// Warning threshold for enclosed return-path loop area in mm² (default: `15.0`).
    #[serde(default = "default_max_loop_area_mm2")]
    pub max_loop_area_mm2: f64,
    /// Error threshold for enclosed return-path loop area in mm² (default: `50.0`).
    #[serde(default = "default_error_loop_area_mm2")]
    pub error_loop_area_mm2: f64,
    /// Minimum continuous opposite-side ground reference coverage percentage for `RP-003` (default: `80.0`).
    #[serde(default = "default_min_coverage_pct")]
    pub min_coverage_pct: f64,
    /// Explicit differential pairs evaluated by `RP-004`.
    #[serde(default)]
    pub diff_pairs: Vec<DiffPairConfig>,
}

impl Default for ReturnPathTomlConfig {
    fn default() -> Self {
        Self {
            auto_detect_nets: true,
            reference_nets: Vec::new(),
            high_speed_nets: Vec::new(),
            high_speed_net_classes: Vec::new(),
            ignore_nets: Vec::new(),
            min_split_crossing_mm: default_min_split_crossing_mm(),
            pad_escape_margin_mm: default_pad_escape_margin_mm(),
            edge_proximity_margin_mm: 0.0,
            max_detour_length_mm: default_max_detour_length_mm(),
            max_detour_search_mm: default_max_detour_search_mm(),
            max_loop_area_mm2: default_max_loop_area_mm2(),
            error_loop_area_mm2: default_error_loop_area_mm2(),
            min_coverage_pct: default_min_coverage_pct(),
            diff_pairs: Vec::new(),
        }
    }
}

/// Electrical role classification override for a net in `[nets.*]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetRoleConfig {
    /// Power supply rail.
    Power,
    /// Ground / return reference net.
    Ground,
    /// General digital or analog signal.
    Signal,
    /// High-speed clock signal.
    Clock,
    /// Differential pair leg.
    DiffPair,
    /// I²C bus line (`SDA`/`SCL`).
    I2c,
    /// USB data line (`D+`/`D-`).
    Usb,
}

/// `[nets."<name>"]` per-net electrical annotation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetConfig {
    /// Preferred opposite-side reference for measuring this signal's ground coverage.
    pub primary_ref_net: Option<String>,
    /// Explicit net role override.
    pub role: Option<NetRoleConfig>,
    /// Nominal / startup voltage in Volts (used for `THM-002` IR-drop percentage).
    pub voltage_v: Option<f64>,
    /// Maximum operating voltage in Volts (used for `EE-011` MLCC derating, e.g. USB-PD `20.0`).
    pub max_voltage_v: Option<f64>,
    /// Declared steady-state current in Amperes.
    pub current_a: Option<f64>,
    /// Optional per-net maximum temperature rise override in °C.
    pub max_temp_rise_c: Option<f64>,
    /// Optional component reference designators establishing power source pads for thermal rules.
    #[serde(default)]
    pub source_refs: Vec<String>,
    /// Opt-in flag indicating I²C pull-ups are located off-board (exempts `EE-005`).
    pub offboard_pullups: Option<bool>,
    /// Opt-in flag marking a bulk-only power rail (exempts `EE-002` local decoupling placement).
    pub bulk_only: Option<bool>,
}

/// `[net_classes."<name>"]` net-class electrical annotation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetClassConfig {
    /// Nominal voltage in Volts.
    pub voltage_v: Option<f64>,
    /// Maximum operating voltage in Volts.
    pub max_voltage_v: Option<f64>,
    /// Declared steady-state current in Amperes.
    pub current_a: Option<f64>,
    /// Optional maximum temperature rise override in °C.
    pub max_temp_rise_c: Option<f64>,
}

/// Explicit USB-C port role override for `[components.*]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum UsbCRole {
    /// Upstream-facing power sink (requires independent 5.1 kΩ CC1/CC2 pull-downs).
    Sink,
    /// Downstream-facing power source.
    Source,
    /// Dual-role port (DRP).
    Drp,
}

/// `[components."<ref>"]` component semantic override.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentConfig {
    /// Explicit USB-C port role (`"sink"`, `"source"`, `"drp"`).
    pub usb_c_role: Option<UsbCRole>,
    /// True enforces ±10% Rd tolerance (power-detecting sink); false allows ±20% passive sink per USB-C Table 4-28.
    pub usb_c_power_detect: Option<bool>,
    /// Force `EE-007` inductive-load flyback diode verification on this component.
    pub inductive_load: Option<bool>,
    /// Mark component as bulk-only for decoupling checks (`EE-002`).
    pub bulk_only: Option<bool>,
    /// Exempt board-edge grounding/shielding pads on this component from `DFM-005`.
    pub edge_grounding_exempt: Option<bool>,
    /// Indicate strong internal pull-up on reset/enable pins (`EE-010`).
    pub internal_pullup: Option<bool>,
}

/// Configured severity override for a rule in `[rules."<RULE_ID>"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RuleSeveritySetting {
    /// Emit findings at `error` severity.
    Error,
    /// Emit findings at `warning` severity.
    Warning,
    /// Emit findings at `info` severity.
    Info,
    /// Disable rule execution completely.
    Off,
}

/// `[rules."<RULE_ID>"]` per-rule severity and threshold overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleOverrideConfig {
    /// Effective severity override (`"error"`, `"warning"`, `"info"`, or `"off"`).
    pub severity: Option<RuleSeveritySetting>,
    /// Optional explicit enable/disable toggle (`enabled = false` is equivalent to `severity = "off"`).
    pub enabled: Option<bool>,

    // EE-002 decoupling placement
    /// Maximum Euclidean distance from IC power pin to decoupling capacitor (mm, `EE-002`).
    pub max_euclidean_mm: Option<f64>,
    /// Maximum copper trace length (mm, `EE-002` / `EE-008`).
    pub max_trace_mm: Option<f64>,
    /// Maximum allowed via transitions to decoupling capacitor (`EE-002`).
    pub max_vias: Option<u32>,
    /// Maximum failing-pin search bound in mm (`EE-002`).
    pub report_search_limit_mm: Option<f64>,

    // EE-004 USB ESD
    /// Maximum copper distance from USB connector to ESD clamp (mm, `EE-004`).
    pub max_connector_distance_mm: Option<f64>,
    /// Whether an ESD clamp is required on USB data lines (`EE-004`).
    pub require_esd: Option<bool>,

    // EE-006 I2C pull-ups
    /// Minimum effective I²C pull-up resistance in Ohms (`EE-006`).
    pub min_ohms: Option<f64>,
    /// Maximum effective I²C pull-up resistance in Ohms (`EE-006`).
    pub max_ohms: Option<f64>,

    // EE-008 crystal load caps
    /// Minimum crystal load capacitance in picofarads (`EE-008`).
    pub min_load_pf: Option<f64>,
    /// Maximum crystal load capacitance in picofarads (`EE-008`).
    pub max_load_pf: Option<f64>,

    // EE-011 MLCC voltage derating
    /// Minimum rated-to-operating voltage derating multiplier (`EE-011`, default `1.5`).
    pub min_derating_factor: Option<f64>,

    // DFM-007 / DFM-009 / DFM-010 / DFM-011
    /// Flag intentionally ganged/merged fine-pitch solder mask openings (`DFM-007`).
    pub flag_ganged_mask: Option<bool>,
    /// Minimum acceptable copper junction angle in degrees (`DFM-009`, default `60.0`).
    pub min_angle_deg: Option<f64>,
    /// Maximum SMD passive pad-to-pad span checked for tombstoning in mm (`DFM-010`, default `2.4`).
    pub max_package_span_mm: Option<f64>,
    /// Maximum copper-width asymmetry ratio for tombstoning detection (`DFM-010`, default `3.0`).
    pub max_copper_width_ratio: Option<f64>,
    /// Minimum central thermal pad area in mm² exempt from via-in-pad warning (`DFM-011`, default `4.0`).
    pub exempt_thermal_pad_min_area_mm2: Option<f64>,

    // THM-001..THM-004 & RP-003
    /// Minimum exposed trace length in mm before flagging `THM-001` (default `0.50`).
    pub min_exposed_length_mm: Option<f64>,
    /// Maximum landmark diameter refinement sweeps for `THM-002`.
    pub max_refinement_sweeps: Option<u32>,
    /// Minimum contiguous narrow neck-down length in mm for `THM-003` (default `1.0`).
    pub min_neckdown_length_mm: Option<f64>,
    /// Radius in mm for grouping electrically parallel vias in `THM-004` (default `3.0`).
    pub via_cluster_radius_mm: Option<f64>,
    /// Minimum routed net length in mm evaluated by `RP-003` (default `10.0`).
    pub min_net_length_mm: Option<f64>,
    /// Validated additive parameters for externally registered rules.
    #[serde(skip)]
    pub extra: BTreeMap<String, toml::Value>,
}
impl RuleOverrideConfig {
    /// Decode validated extra parameters for this rule into a typed struct `T`.
    pub fn extra_as<T: serde::de::DeserializeOwned>(&self) -> Result<T, toml::de::Error> {
        let mut table = toml::Table::new();
        for (k, v) in &self.extra {
            table.insert(k.clone(), v.clone());
        }
        toml::Value::Table(table).try_into()
    }
    /// Effective pull-up resistance limits, in ohms.
    pub fn pullup_range(&self) -> (f64, f64) {
        (
            self.min_ohms.unwrap_or(1000.0),
            self.max_ohms.unwrap_or(10000.0),
        )
    }
    /// Effective crystal load capacitance limits, in picofarads.
    pub fn load_capacitance_range(&self) -> (f64, f64) {
        (
            self.min_load_pf.unwrap_or(4.0),
            self.max_load_pf.unwrap_or(47.0),
        )
    }
}

/// `[[waivers]]` auditable rule suppression entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaiverRule {
    /// Exact Rule ID (e.g. `"DFM-011"`) or wildcard prefix (e.g. `"DFM-*"`).
    pub rule: String,
    /// Optional component reference designators (diagnostic must reference ALL listed refs).
    #[serde(default)]
    pub refs: Vec<String>,
    /// Optional net names (diagnostic must involve AT LEAST ONE listed net).
    #[serde(default)]
    pub nets: Vec<String>,
    /// Optional exact 16-hex-char diagnostic fingerprint pin.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// Optional exact match against `diagnostic.location.scope` (layer or sheet path).
    #[serde(default)]
    pub layer: Option<String>,
    /// Optional KiCad 10 Design Variant restriction (omitted = applies to all variants).
    #[serde(default)]
    pub variants: Option<Vec<String>>,
    /// Mandatory human-authored engineering justification (minimum 8 non-whitespace characters).
    pub reason: String,
    /// Optional author identifier.
    #[serde(default)]
    pub author: Option<String>,
    /// Optional ISO-8601 expiration date (`YYYY-MM-DD`).
    #[serde(default)]
    pub expires: Option<String>,
}
