//! Configuration schema (`boardproof.toml`), built-in fabricator profiles, and auditable waiver matching.

pub mod catalog;
pub mod discover;
pub mod profiles;
pub mod registry;
pub mod schema;
pub mod validate;
pub mod waiver;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use miette::Diagnostic;
use schemars::r#gen::SchemaSettings;
use schemars::schema::{RootSchema, Schema};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use discover::{
    DiscoveredConfig, discover_config_path, resolve_project_entry, search_dir_for_target,
};
pub use profiles::{
    BUILTIN_FAB_PROFILE_IDS, FabProfile, builtin_fab_profiles, find_builtin_profile, mm_to_nm,
};
pub use registry::{
    CORE_TOP_LEVEL_KEYS, ConfigRegistryError, ConfigSchemaRegistry, ExtensionSectionSpec,
    ExtensionValidationContext, ExtensionValidator, PathStep, RESERVED_ENGINE_IDS,
    RESERVED_RULE_EXTENSION_KEYS, RuleExtensionSpec, is_reserved_engine_id, is_valid_engine_id,
    is_valid_fab_profile_id, is_valid_rule_id, is_valid_section_name,
};
pub use schema::{
    ALL_ENGINE_IDS, ALL_RULE_IDS, BoardProofConfig, ComponentConfig, CustomFabProfile, DfmConfig,
    DfmOverrides, DiffPairConfig, Fab, FabProfileSelection, NetClassConfig, NetConfig,
    NetRoleConfig, ProjectConfig, ReturnPathTomlConfig, RuleOverrideConfig, RuleSeveritySetting,
    SUPPORTED_SCHEMA_VERSION, Silkscreen, ThermalConfig, UsbCRole, WaiverRule,
};
pub use validate::{
    ConfigDiagnostic, byte_offset_to_line_col, edit_distance, parse_and_validate_toml,
    parse_and_validate_toml_with_registry, suggest_closest,
};
pub use waiver::{
    ExpiredWaiverInfo, IsoDate, MIN_WAIVER_REASON_LEN, MatchedWaiver, UnusedWaiverInfo,
    WaiverMatchInput, WaiverMatcher, rule_pattern_matches, waiver_matches,
};

/// Errors returned while loading, validating, or resolving `boardproof.toml` and CLI config overrides.
#[derive(Debug, Error, Diagnostic)]
pub enum ConfigError {
    /// Explicit `--config` file path does not exist or is not a file.
    #[error("configuration file not found: {}", path.display())]
    NotFound {
        /// Missing path passed to `--config`.
        path: PathBuf,
    },
    /// Failed to read a configuration file from disk.
    #[error("failed to read configuration file {}: {source}", path.display())]
    Io {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// Invalid TOML syntax, unknown key, or schema validation failure with source span.
    #[error(transparent)]
    #[diagnostic(transparent)]
    Validation(#[from] Box<ConfigDiagnostic>),
    /// Invalid CLI override (e.g., unknown `--fab-profile`, unknown rule ID, or invalid `--as-of`).
    #[error("{message}")]
    InvalidOverride {
        /// Human-readable description of the invalid override.
        message: String,
        /// Optional suggestion hint.
        #[help]
        help: Option<String>,
    },
}

/// Resolved return-path parameters in exact integer nanometers (for geometry/rule engines).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReturnPathConfig {
    /// Explicit reference ground net names (distinct domain identities preserved).
    pub reference_nets: Vec<String>,
    /// Explicit high-speed signal net names.
    pub high_speed_nets: Vec<String>,
    /// Explicit high-speed KiCad net class names.
    pub high_speed_net_classes: Vec<String>,
    /// Explicitly ignored signal net names.
    pub ignore_nets: Vec<String>,
    /// Automatically detect high-speed/clock/USB nets.
    pub auto_detect_nets: bool,
    /// Minimum uncovered split crossing length (nm).
    pub min_split_crossing_nm: i64,
    /// Pad escape margin around component pads (nm).
    pub pad_escape_margin_nm: i64,
    /// Optional lateral pour-edge proximity warning margin (nm; `0` disables).
    pub edge_proximity_margin_nm: i64,
    /// Maximum acceptable return-path detour length (nm).
    pub max_detour_length_nm: i64,
    /// Maximum bounded Dijkstra search distance (nm).
    pub max_detour_search_nm: i64,
    /// Warning threshold for enclosed return-path loop area (mm²).
    pub max_loop_area_mm2: f64,
    /// Error threshold for enclosed return-path loop area (mm²).
    pub error_loop_area_mm2: f64,
    /// Minimum opposite-side ground coverage percentage (`0.0..=100.0`).
    pub min_coverage_pct: f64,
    /// Explicit differential pairs.
    pub diff_pairs: Vec<DiffPairConfig>,
}

impl Default for ReturnPathConfig {
    fn default() -> Self {
        Self {
            reference_nets: Vec::new(),
            high_speed_nets: Vec::new(),
            high_speed_net_classes: Vec::new(),
            ignore_nets: Vec::new(),
            auto_detect_nets: true,
            min_split_crossing_nm: 900_000,
            pad_escape_margin_nm: 1_000_000,
            edge_proximity_margin_nm: 0,
            max_detour_length_nm: 10_000_000,
            max_detour_search_nm: 40_000_000,
            max_loop_area_mm2: 15.0,
            error_loop_area_mm2: 50.0,
            min_coverage_pct: 80.0,
            diff_pairs: Vec::new(),
        }
    }
}

impl From<&ReturnPathTomlConfig> for ReturnPathConfig {
    fn from(raw: &ReturnPathTomlConfig) -> Self {
        Self {
            reference_nets: raw.reference_nets.clone(),
            high_speed_nets: raw.high_speed_nets.clone(),
            high_speed_net_classes: raw.high_speed_net_classes.clone(),
            ignore_nets: raw.ignore_nets.clone(),
            auto_detect_nets: raw.auto_detect_nets,
            min_split_crossing_nm: mm_to_nm(raw.min_split_crossing_mm),
            pad_escape_margin_nm: mm_to_nm(raw.pad_escape_margin_mm),
            edge_proximity_margin_nm: mm_to_nm(raw.edge_proximity_margin_mm),
            max_detour_length_nm: mm_to_nm(raw.max_detour_length_mm),
            max_detour_search_nm: mm_to_nm(raw.max_detour_search_mm),
            max_loop_area_mm2: raw.max_loop_area_mm2,
            error_loop_area_mm2: raw.error_loop_area_mm2,
            min_coverage_pct: raw.min_coverage_pct,
            diff_pairs: raw.diff_pairs.clone(),
        }
    }
}

/// CLI override flags merged on top of `boardproof.toml` (highest precedence).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliOverrides {
    pub fab: Option<Fab>,
    pub silkscreen: Option<Silkscreen>,
    /// Override active fabricator profile IDs (`--fab-profile`).
    pub fab_profiles: Option<Vec<String>>,
    /// Force fab-tier DFM rules on mismatched layer counts (`--force-fab-profile`).
    pub force_fab_profile: bool,
    /// Restrict executed engine IDs (`--engines`, e.g. `["ee", "rp"]`).
    pub engines: Option<Vec<String>>,
    /// Force-enable specific Rule IDs (`--enable-rule`).
    pub enable_rules: Vec<String>,
    /// Force-disable specific Rule IDs (`--disable-rule`).
    pub disable_rules: Vec<String>,
    /// Override KiCad 10 Design Variant (`--variant`).
    pub variant: Option<String>,
}

/// Effective resolved configuration passed immutably to verification engines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveConfig {
    /// Schema version (`1`).
    pub schema_version: u32,
    #[serde(default)]
    pub fab: Option<Fab>,
    #[serde(default)]
    pub silkscreen: Silkscreen,
    #[serde(default)]
    pub fab_note: Option<String>,
    /// Active fabricator profile IDs evaluated independently by the DFM engine.
    pub fab_profiles: Vec<String>,
    /// Resolved fabricator capability profiles (in exact integer nanometers, with `[dfm.overrides]` applied).
    pub resolved_fab_profiles: Vec<FabProfile>,
    /// Allow applying fab-tier rules even when board copper layer count mismatches profile.
    pub allow_layer_mismatch: bool,
    /// Optional KiCad 10 Design Variant override.
    pub variant: Option<String>,
    /// Ambient temperature (°C).
    pub ambient_temp_c: f64,
    /// Default plated via barrel thickness (µm).
    pub default_via_plating_um: f64,
    /// Thermal engine settings.
    pub thermal: ThermalConfig,
    /// Return-path engine settings in exact nanometers.
    pub return_path: ReturnPathConfig,
    /// Per-net electrical annotations.
    pub nets: BTreeMap<String, NetConfig>,
    /// Per-net-class electrical annotations.
    pub net_classes: BTreeMap<String, NetClassConfig>,
    /// Per-component semantic overrides.
    pub components: BTreeMap<String, ComponentConfig>,
    /// Per-rule severity and threshold overrides.
    pub rules: BTreeMap<String, RuleOverrideConfig>,
    /// Validated `[[waivers]]` entries from `boardproof.toml`.
    pub waivers: Vec<WaiverRule>,
    /// Enabled engine identifiers (`dfm`, `ee`, `rp`, `thm`).
    pub enabled_engines: BTreeSet<String>,
    /// Rule IDs explicitly enabled via `--enable-rule`.
    pub force_enabled_rules: BTreeSet<String>,
    /// Rule IDs explicitly disabled via `--disable-rule`.
    pub force_disabled_rules: BTreeSet<String>,
    /// Validated additive top-level extension sections forwarded from `boardproof.toml`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, toml::Value>,
}

impl Default for EffectiveConfig {
    fn default() -> Self {
        Self::default_v1()
    }
}

impl EffectiveConfig {
    /// Construct the default v1 configuration (independent checks, all four engines enabled).
    #[must_use]
    pub fn default_v1() -> Self {
        Self {
            schema_version: SUPPORTED_SCHEMA_VERSION,
            fab: None,
            silkscreen: Silkscreen::Standard,
            fab_note: None,
            fab_profiles: vec![],
            resolved_fab_profiles: vec![],
            allow_layer_mismatch: false,
            variant: None,
            ambient_temp_c: 25.0,
            default_via_plating_um: 20.0,
            thermal: ThermalConfig::default(),
            return_path: ReturnPathConfig::default(),
            nets: BTreeMap::new(),
            net_classes: BTreeMap::new(),
            components: BTreeMap::new(),
            rules: BTreeMap::new(),
            waivers: Vec::new(),
            enabled_engines: ALL_ENGINE_IDS.iter().map(|s| (*s).to_owned()).collect(),
            force_enabled_rules: BTreeSet::new(),
            force_disabled_rules: BTreeSet::new(),
            extensions: BTreeMap::new(),
        }
    }

    /// Resolve without a PCB using the default core schema registry.
    pub fn resolve(raw: &BoardProofConfig, cli: &CliOverrides) -> Result<Self, ConfigError> {
        Self::resolve_for_board(raw, cli, 0, None)
    }

    /// Resolve without a PCB using an explicit [`ConfigSchemaRegistry`].
    pub fn resolve_with_registry(
        raw: &BoardProofConfig,
        cli: &CliOverrides,
        registry: &ConfigSchemaRegistry,
    ) -> Result<Self, ConfigError> {
        Self::resolve_for_board_with_registry(raw, cli, 0, None, registry)
    }

    /// Resolve manufacturer profiles after KiCad ingestion using the default core schema registry.
    /// Only explicit outer copper thickness participates in matching. Absent stackup data uses the 1 oz tier.
    pub fn resolve_for_board(
        raw: &BoardProofConfig,
        cli: &CliOverrides,
        layers: u8,
        outer_nm: Option<i64>,
    ) -> Result<Self, ConfigError> {
        Self::resolve_for_board_with_registry(
            raw,
            cli,
            layers,
            outer_nm,
            &ConfigSchemaRegistry::core(),
        )
    }

    /// Resolve manufacturer profiles and overrides after KiCad ingestion using an explicit
    /// [`ConfigSchemaRegistry`].
    pub fn resolve_for_board_with_registry(
        raw: &BoardProofConfig,
        cli: &CliOverrides,
        layers: u8,
        outer_nm: Option<i64>,
        registry: &ConfigSchemaRegistry,
    ) -> Result<Self, ConfigError> {
        let invalid = |msg: &str| ConfigError::InvalidOverride {
            message: msg.to_owned(),
            help: None,
        };
        if cli.fab.is_some() && cli.fab_profiles.is_some() {
            return Err(invalid("choose either --fab or --fab-profile"));
        }
        let fab = cli
            .fab
            .or(raw.dfm.fab)
            .filter(|_| cli.fab_profiles.is_none());
        let pinned = cli
            .fab_profiles
            .clone()
            .or_else(|| {
                raw.dfm
                    .fab_profile
                    .as_ref()
                    .map(FabProfileSelection::as_vec)
            })
            .filter(|_| fab.is_none());
        let silkscreen = cli.silkscreen.unwrap_or(raw.dfm.silkscreen);
        let all_builtin_profiles = registry.all_builtin_fab_profiles();
        let mut fab_note = None;
        let selected_profile_ids = if let Some(ids) = pinned {
            if ids.is_empty() || ids.iter().any(|id| !is_valid_fab_profile_id(id)) {
                return Err(invalid(
                    "fab_profile requires at least one canonical profile ID (non-empty, without whitespace, control characters, or commas)",
                ));
            }
            ids
        } else if let Some(manufacturer) = fab {
            if silkscreen == Silkscreen::HighPrecision && manufacturer != Fab::Jlcpcb {
                return Err(invalid(
                    "high-precision silkscreen requires a JLCPCB profile",
                ));
            }
            let thickness = outer_nm.unwrap_or(35_000);
            let matched =
                manufacturer.matching_profile_in(&all_builtin_profiles, layers, thickness);
            if layers > 0 {
                if matched.is_none() {
                    fab_note = Some(format!(
                        "No matching {} profile for {layers} copper layers and {} µm outer copper. Fabricator checks skipped.",
                        manufacturer.as_str(),
                        thickness as f64 / 1000.0
                    ));
                } else if outer_nm.is_none() {
                    fab_note = Some("Assumed 1 oz outer copper for profile selection.".into());
                }
            }
            matched.into_iter().collect()
        } else {
            if silkscreen == Silkscreen::HighPrecision {
                return Err(invalid(
                    "choose JLCPCB with --fab or [dfm].fab to use high-precision silkscreen",
                ));
            }
            if layers > 0 {
                fab_note = Some(
                    "Choose a manufacturer with --fab or [dfm].fab to enable fabricator checks."
                        .into(),
                );
            }
            vec![]
        };

        let builtin_ids = registry.all_builtin_fab_profile_ids();
        let mut known_profiles: Vec<&str> = builtin_ids.iter().map(String::as_str).collect();
        for custom_id in raw.dfm.custom_profiles.keys() {
            if !is_valid_fab_profile_id(custom_id) {
                return Err(ConfigError::InvalidOverride {
                    message: format!("invalid custom profile ID `{custom_id}`"),
                    help: Some(
                        "Use a non-empty profile ID without whitespace, control characters, or commas."
                            .to_owned(),
                    ),
                });
            }
            if registry.is_builtin_fab_profile(custom_id) {
                return Err(ConfigError::InvalidOverride {
                    message: format!(
                        "custom profile `{custom_id}` conflicts with a built-in profile"
                    ),
                    help: Some("Choose a distinct custom profile ID.".to_owned()),
                });
            }
            known_profiles.push(custom_id.as_str());
        }

        let mut resolved_fab_profiles = Vec::with_capacity(selected_profile_ids.len());
        let mut dedup_ids = Vec::with_capacity(selected_profile_ids.len());
        let mut seen = BTreeSet::new();
        for id in selected_profile_ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            let mut base = if let Some(builtin) = registry.find_builtin_fab_profile(&id) {
                builtin
            } else if let Some(custom) = raw.dfm.custom_profiles.get(&id) {
                FabProfile::from_custom(id.clone(), custom)
            } else {
                let help = suggest_closest(&id, &known_profiles)
                    .map(|s| format!("Did you mean \"{s}\"?"))
                    .or_else(|| Some(format!("Available profiles: {}", known_profiles.join(", "))));
                return Err(ConfigError::InvalidOverride {
                    message: format!("unknown fabricator profile `{id}`"),
                    help,
                });
            };
            if silkscreen == Silkscreen::HighPrecision {
                if base.fab != Some(Fab::Jlcpcb) {
                    return Err(invalid(
                        "high-precision silkscreen requires a JLCPCB profile for every selection",
                    ));
                }
                // JLCPCB character-design-specifications, revised 2026-12-08.
                base.min_silkscreen_stroke_nm = 100_000;
                base.min_silkscreen_text_height_nm = 800_000;
            }
            let profile = base.with_overrides(&raw.dfm.overrides);
            if let Some(field) = profile.inverted_recommendation() {
                return Err(ConfigError::InvalidOverride {
                    message: format!(
                        "profile `{id}` requires recommended_{field}_mm >= min_{field}_mm"
                    ),
                    help: Some("Check the selected profile and [dfm.overrides].".to_owned()),
                });
            }
            resolved_fab_profiles.push(profile);
            dedup_ids.push(id);
        }

        let engine_id_refs: Vec<&str> = registry.engine_ids().iter().map(String::as_str).collect();
        let enabled_engines: BTreeSet<String> = match &cli.engines {
            Some(engines) if !engines.is_empty() => {
                let mut set = BTreeSet::new();
                for eng in engines {
                    let lower = eng.trim().to_ascii_lowercase();
                    if !engine_id_refs.contains(&lower.as_str()) {
                        let help = suggest_closest(&lower, &engine_id_refs)
                            .map(|s| format!("Did you mean \"{s}\"?"))
                            .or_else(|| {
                                Some(format!("Valid engines: {}", engine_id_refs.join(", ")))
                            });
                        return Err(ConfigError::InvalidOverride {
                            message: format!("unknown verification engine `{eng}`"),
                            help,
                        });
                    }
                    set.insert(lower);
                }
                set
            }
            _ => registry.engine_ids().iter().cloned().collect(),
        };

        let mut force_enabled_rules = BTreeSet::new();
        for rule_id in &cli.enable_rules {
            let canonical = canonicalize_rule_id_with_registry(rule_id, registry)?;
            force_enabled_rules.insert(canonical);
        }

        let mut force_disabled_rules = BTreeSet::new();
        for rule_id in &cli.disable_rules {
            let canonical = canonicalize_rule_id_with_registry(rule_id, registry)?;
            force_disabled_rules.insert(canonical);
        }

        let variant = cli.variant.clone().or_else(|| raw.project.variant.clone());

        Ok(Self {
            schema_version: raw.schema_version,
            fab,
            fab_note,
            silkscreen,
            fab_profiles: dedup_ids,
            resolved_fab_profiles,
            allow_layer_mismatch: raw.dfm.allow_layer_mismatch || cli.force_fab_profile,
            variant,
            ambient_temp_c: raw.project.ambient_temp_c,
            default_via_plating_um: raw.project.default_via_plating_um,
            thermal: raw.thermal.clone(),
            return_path: ReturnPathConfig::from(&raw.return_path),
            nets: raw.nets.clone(),
            net_classes: raw.net_classes.clone(),
            components: raw.components.clone(),
            rules: raw.rules.clone(),
            waivers: raw.waivers.clone(),
            enabled_engines,
            force_enabled_rules,
            force_disabled_rules,
            extensions: raw.extensions.clone(),
        })
    }

    /// Decode a validated extension section into a typed Rust struct `T`, if present.
    pub fn extension_as<T: serde::de::DeserializeOwned>(
        &self,
        section: &str,
    ) -> Result<Option<T>, toml::de::Error> {
        match self.extensions.get(section) {
            Some(value) => value.clone().try_into().map(Some),
            None => Ok(None),
        }
    }

    /// Returns whether a given engine ID is enabled for execution.
    #[must_use]
    pub fn is_engine_enabled(&self, engine_id: &str) -> bool {
        self.enabled_engines.contains(engine_id)
    }

    /// Returns whether a given Rule ID is enabled after applying config and CLI overrides.
    ///
    /// Precedence (highest wins):
    /// 1. `--disable-rule`
    /// 2. `--enable-rule`
    /// 3. `[rules.<ID>]` (`severity = "off"` or `enabled = false`)
    /// 4. Engine enabled in `--engines`
    #[must_use]
    pub fn is_rule_enabled(&self, rule_id: &str, engine_id: &str) -> bool {
        if self.force_disabled_rules.contains(rule_id) {
            return false;
        }
        if self.force_enabled_rules.contains(rule_id) {
            return true;
        }
        if !self.is_engine_enabled(engine_id) {
            return false;
        }
        if let Some(ov) = self.rules.get(rule_id) {
            if ov.enabled == Some(false) || ov.severity == Some(RuleSeveritySetting::Off) {
                return false;
            }
        }
        true
    }

    /// Returns the configured severity override for a rule, if any.
    #[must_use]
    pub fn rule_severity_override(&self, rule_id: &str) -> Option<RuleSeveritySetting> {
        self.rules.get(rule_id).and_then(|ov| ov.severity)
    }

    /// Returns true if any configured `[[waivers]]` entry carries an `expires` date.
    #[must_use]
    pub fn has_dated_waivers(&self) -> bool {
        self.waivers.iter().any(|w| w.expires.is_some())
    }
}

fn canonicalize_rule_id_with_registry(
    raw: &str,
    registry: &ConfigSchemaRegistry,
) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    if let Some(canonical) = registry
        .selectable_rule_ids()
        .iter()
        .find(|id| id.eq_ignore_ascii_case(trimmed))
    {
        return Ok(canonical.clone());
    }
    let candidates: Vec<&str> = registry
        .selectable_rule_ids()
        .iter()
        .map(String::as_str)
        .collect();
    let help = suggest_closest(trimmed, &candidates)
        .map(|s| format!("Did you mean \"{s}\"?"))
        .or_else(|| Some("Run `boardproof list-rules` to see all valid Rule IDs.".to_owned()));
    Err(ConfigError::InvalidOverride {
        message: format!("unknown rule ID `{trimmed}`"),
        help,
    })
}

/// Loaded raw configuration together with its discovery provenance.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    /// How and where the configuration was located.
    pub source: DiscoveredConfig,
    /// Parsed and validated raw `boardproof.toml` schema.
    pub config: BoardProofConfig,
}

impl LoadedConfig {
    /// Resolve `[project].entry` relative to the config file directory, if set.
    #[must_use]
    pub fn resolved_project_entry(&self) -> Option<PathBuf> {
        self.config
            .project
            .entry
            .as_deref()
            .map(|entry| resolve_project_entry(self.source.path(), entry))
    }
}

/// Parse and strictly validate a `boardproof.toml` string using the core schema registry.
pub fn load_config_from_str(
    source_name: &str,
    content: &str,
) -> Result<BoardProofConfig, ConfigError> {
    load_config_from_str_with_registry(source_name, content, &ConfigSchemaRegistry::core())
}

/// Parse and strictly validate a `boardproof.toml` string using an explicit [`ConfigSchemaRegistry`].
pub fn load_config_from_str_with_registry(
    source_name: &str,
    content: &str,
    registry: &ConfigSchemaRegistry,
) -> Result<BoardProofConfig, ConfigError> {
    parse_and_validate_toml_with_registry(source_name, content, registry)
        .map_err(ConfigError::Validation)
}

/// Load and strictly validate a `boardproof.toml` file from disk using the core schema registry.
pub fn load_config_file(path: &Path) -> Result<BoardProofConfig, ConfigError> {
    load_config_file_with_registry(path, &ConfigSchemaRegistry::core())
}

/// Load and strictly validate a `boardproof.toml` file from disk using an explicit [`ConfigSchemaRegistry`].
pub fn load_config_file_with_registry(
    path: &Path,
    registry: &ConfigSchemaRegistry,
) -> Result<BoardProofConfig, ConfigError> {
    if !path.is_file() {
        return Err(ConfigError::NotFound {
            path: path.to_path_buf(),
        });
    }
    let content = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let name = path.to_string_lossy().replace('\\', "/");
    load_config_from_str_with_registry(&name, &content, registry)
}

/// Discover and load `boardproof.toml` using canonical precedence rules and the core schema registry.
pub fn discover_and_load(
    explicit_config: Option<&Path>,
    target: &Path,
) -> Result<LoadedConfig, ConfigError> {
    discover_and_load_with_registry(explicit_config, target, &ConfigSchemaRegistry::core())
}

/// Discover and load `boardproof.toml` using canonical precedence rules and an explicit [`ConfigSchemaRegistry`].
pub fn discover_and_load_with_registry(
    explicit_config: Option<&Path>,
    target: &Path,
    registry: &ConfigSchemaRegistry,
) -> Result<LoadedConfig, ConfigError> {
    let source = discover_config_path(explicit_config, target);
    let config = match source.path() {
        Some(path) => load_config_file_with_registry(path, registry)?,
        None => BoardProofConfig::default(),
    };
    Ok(LoadedConfig { source, config })
}

/// Generate a JSON Schema (Draft 2020-12) for [`BoardProofConfig`] with core settings only.
#[must_use]
pub fn export_json_schema() -> RootSchema {
    export_json_schema_with_registry(&ConfigSchemaRegistry::core())
}

/// Generate a JSON Schema (Draft 2020-12) for [`BoardProofConfig`] including any additive
/// extension sections and rule parameter schemas registered in `registry`.
#[must_use]
pub fn export_json_schema_with_registry(registry: &ConfigSchemaRegistry) -> RootSchema {
    let mut settings = SchemaSettings::draft2019_09();
    settings.meta_schema = Some("https://json-schema.org/draft/2020-12/schema".to_owned());
    let mut schema = settings
        .into_generator()
        .into_root_schema_for::<BoardProofConfig>();
    schema.schema.metadata().title = Some("BoardProof Configuration (boardproof.toml)".to_owned());
    schema.schema.metadata().description = Some(
        "Configuration schema for BoardProof deterministic KiCad 8/9/10 verification (schema_version = 1)."
            .to_owned(),
    );

    if registry.has_config_extensions() {
        for (name, spec) in registry.extension_sections() {
            let prefix = registry::section_schema_prefix(name);
            let namespaced = registry::merge_namespaced_schema(&mut schema, &prefix, &spec.schema);
            schema
                .schema
                .object()
                .properties
                .insert(name.clone(), Schema::Object(namespaced));
        }

        if !registry.rule_extensions().is_empty() {
            let mut merged_rules = BTreeMap::new();
            for (rule_id, spec) in registry.rule_extensions() {
                let rule_schema = registry::merge_rule_extension_schema(&mut schema, spec);
                merged_rules.insert(rule_id.clone(), rule_schema);
            }
            if let Some(Schema::Object(rules_prop)) =
                schema.schema.object().properties.get_mut("rules")
            {
                let rules_obj = rules_prop.object();
                for (rule_id, rule_schema) in merged_rules {
                    rules_obj.properties.insert(rule_id, rule_schema);
                }
            }
        }
    }

    registry::normalize_draft2020_12_root_schema(&mut schema);
    schema
}

/// Render the JSON Schema (Draft 2020-12) for `boardproof.toml` as deterministic pretty-printed JSON.
pub fn export_json_schema_string() -> Result<String, serde_json::Error> {
    export_json_schema_string_with_registry(&ConfigSchemaRegistry::core())
}

/// Render the JSON Schema (Draft 2020-12) for `boardproof.toml` with registered extensions as
/// deterministic pretty-printed JSON.
pub fn export_json_schema_string_with_registry(
    registry: &ConfigSchemaRegistry,
) -> Result<String, serde_json::Error> {
    let schema = export_json_schema_with_registry(registry);
    let mut out = serde_json::to_string_pretty(&schema)?;
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_v1_has_no_fabricator_and_enables_all_engines() {
        let cfg = EffectiveConfig::default_v1();
        assert_eq!(cfg.schema_version, 1);
        assert!(cfg.fab_profiles.is_empty() && cfg.resolved_fab_profiles.is_empty());
        assert_eq!(cfg.enabled_engines.len(), 4);
    }

    #[test]
    fn full_spec_example_parses_and_resolves_cleanly() {
        let toml_src = r#"
schema_version = 1

[project]
entry = "hardware/controller.kicad_pro"
variant = "default"
ambient_temp_c = 25.0
default_via_plating_um = 20.0

[dfm]
fab_profile = ["jlcpcb-2l-1oz", "house-proto-2l"]
allow_layer_mismatch = false

[dfm.overrides]
min_trace_width_mm = 0.15
min_copper_to_edge_mm = 0.35
allow_via_in_pad = false

[dfm.custom_profiles."house-proto-2l"]
applicable_layers = [2]
source = "Internal fab spec sheet"
revision = "2026-10"
min_trace_width_mm = 0.127
min_copper_spacing_mm = 0.127
min_pth_drill_mm = 0.30
min_npth_drill_mm = 0.50
min_pth_annular_ring_mm = 0.18
min_via_annular_ring_mm = 0.13
drill_toolsize_offset_mm = 0.0
min_copper_to_edge_mm = 0.30
min_hole_to_hole_mm = 0.254
min_solder_mask_dam_mm = 0.10
min_silkscreen_stroke_mm = 0.15
min_silkscreen_text_height_mm = 1.0
min_silkscreen_to_pad_mm = 0.15
allow_via_in_pad = false

[thermal]
max_temp_rise_c = 20.0
max_ir_drop_percent = 3.0
max_ir_drop_mv = 100.0
k_external = 0.048
k_internal = 0.024
parse_net_name_currents = true

[return_path]
auto_detect_nets = true
reference_nets = ["GND", "DGND", "AGND"]
high_speed_nets = ["SPI1_SCK", "CLK_24M"]
high_speed_net_classes = ["USB", "HighSpeed"]
ignore_nets = ["SLOW_LED_CLK"]
min_split_crossing_mm = 0.90
pad_escape_margin_mm = 1.0
max_detour_length_mm = 10.0
max_detour_search_mm = 40.0
max_loop_area_mm2 = 15.0
error_loop_area_mm2 = 50.0
min_coverage_pct = 80.0

[[return_path.diff_pairs]]
pos = "USB_D+"
neg = "USB_D-"
max_length_mismatch_mm = 2.5

[nets."+5V_VBUS"]
role = "power"
voltage_v = 5.0
max_voltage_v = 20.0
current_a = 2.5
max_temp_rise_c = 20.0
source_refs = ["J1"]

[net_classes."Power_3V3"]
voltage_v = 3.3
max_voltage_v = 3.6
current_a = 1.0

[components."J1"]
usb_c_role = "sink"
usb_c_power_detect = false

[components."L2"]
inductive_load = true

[components."U4"]
bulk_only = false

[rules."EE-002"]
severity = "warning"
max_euclidean_mm = 5.0
max_trace_mm = 8.0
max_vias = 1

[rules."EE-006"]
min_ohms = 1000.0
max_ohms = 10000.0

[rules."EE-008"]
max_trace_mm = 15.0

[rules."EE-011"]
min_derating_factor = 1.5

[rules."DFM-009"]
min_angle_deg = 60.0

[rules."DFM-010"]
severity = "warning"
max_package_span_mm = 2.4

[rules."THM-005"]
severity = "info"

[[waivers]]
rule = "DFM-011"
refs = ["U1"]
variants = ["default"]
reason = "Thermal pad GND vias intentionally placed under QFN-32 center pad per datasheet."
author = "tfull"
expires = "2027-12-31"
"#;

        let parsed = load_config_from_str("boardproof.toml", toml_src)
            .expect("full spec example must parse cleanly");
        let effective = EffectiveConfig::resolve(&parsed, &CliOverrides::default())
            .expect("effective config must resolve");
        assert_eq!(
            effective.fab_profiles,
            vec!["jlcpcb-2l-1oz", "house-proto-2l"]
        );
        assert_eq!(effective.resolved_fab_profiles.len(), 2);
        // Overrides apply on top of selected profiles.
        assert_eq!(
            effective.resolved_fab_profiles[0].min_trace_width_nm,
            150_000
        );
        assert_eq!(
            effective.resolved_fab_profiles[1].min_trace_width_nm,
            150_000
        );
        assert_eq!(effective.return_path.min_split_crossing_nm, 900_000);
        assert_eq!(effective.return_path.diff_pairs.len(), 1);
        assert_eq!(effective.waivers.len(), 1);
    }

    #[test]
    fn unknown_key_suggests_typo_with_line_and_column() {
        let src = "[thermal]\nmax_temp_rise_cc = 20.0\n";
        let err = load_config_from_str("boardproof.toml", src).unwrap_err();
        let ConfigError::Validation(diag) = err else {
            panic!("expected validation diagnostic");
        };
        assert!(diag.message.contains("unknown key `max_temp_rise_cc`"));
        assert!(diag.message.contains("line 2, column 1"));
        assert_eq!(
            diag.help.as_deref(),
            Some("Did you mean \"max_temp_rise_c\"?")
        );
    }

    #[test]
    fn short_waiver_reason_and_bad_date_are_rejected() {
        let short_reason = r#"
[[waivers]]
rule = "RP-001"
reason = "too ok"
"#;
        let err = load_config_from_str("boardproof.toml", short_reason).unwrap_err();
        assert!(err.to_string().contains("at least 8 characters"));

        let bad_date = r#"
[[waivers]]
rule = "RP-001"
reason = "Valid justification for prototype testing."
expires = "2027-02-30"
"#;
        let err = load_config_from_str("boardproof.toml", bad_date).unwrap_err();
        assert!(err.to_string().contains("day out of range"));
    }

    #[test]
    fn builtin_profiles_match_exact_nanometer_specs() {
        let profiles = builtin_fab_profiles();
        assert_eq!(profiles.len(), 6);

        let jlc1 = find_builtin_profile("jlcpcb-2l-1oz").unwrap();
        assert_eq!(jlc1.min_trace_width_nm, 127_000);
        assert_eq!(jlc1.min_pth_annular_ring_nm, 180_000);
        assert_eq!(jlc1.recommended_pth_annular_ring_nm, Some(254_000));
        assert_eq!(jlc1.min_via_annular_ring_nm, 130_000);
        assert_eq!(jlc1.recommended_via_annular_ring_nm, Some(150_000));

        let jlc2 = find_builtin_profile("jlcpcb-2l-2oz").unwrap();
        assert_eq!(jlc2.min_trace_width_nm, 160_000);
        assert_eq!(jlc2.min_copper_spacing_nm, 160_000);
        assert_eq!(jlc2.applicable_copper_oz, Some(2.0));

        let pcbway = find_builtin_profile("pcbway-2l-1oz").unwrap();
        assert_eq!(pcbway.min_trace_width_nm, 100_000);
        assert_eq!(pcbway.recommended_trace_width_nm, Some(152_000));
        assert_eq!(pcbway.min_pth_drill_nm, 200_000);
        assert_eq!(pcbway.recommended_pth_drill_nm, Some(300_000));

        let osh = find_builtin_profile("oshpark-2l-1oz").unwrap();
        assert_eq!(osh.min_trace_width_nm, 152_400);
        assert_eq!(osh.min_copper_to_edge_nm, 381_000);
        assert_eq!(osh.min_solder_mask_dam_nm, 101_600);

        let euro = find_builtin_profile("eurocircuits-2l-class6").unwrap();
        assert_eq!(euro.drill_toolsize_offset_nm, 100_000);
        assert_eq!(euro.min_pth_annular_ring_nm, 125_000);
        assert_eq!(euro.min_npth_drill_nm, 450_000);
    }

    #[test]
    fn waiver_matcher_checks_all_predicates_and_expiry() {
        let waivers = vec![
            WaiverRule {
                rule: "DFM-*".to_owned(),
                refs: vec!["U1".to_owned(), "C4".to_owned()],
                nets: vec!["+3V3".to_owned(), "+5V".to_owned()],
                fingerprint: None,
                layer: Some("F.Cu".to_owned()),
                variants: Some(vec!["default".to_owned()]),
                reason: "Intentional prototype exception verified on bench.".to_owned(),
                author: Some("alex".to_owned()),
                expires: Some("2027-06-01".to_owned()),
            },
            WaiverRule {
                rule: "RP-001".to_owned(),
                refs: vec![],
                nets: vec!["USB_DP".to_owned()],
                fingerprint: Some("254bdfdef8e4e5ff".to_owned()),
                layer: None,
                variants: None,
                reason: "Verified EMI margin on revision A test build.".to_owned(),
                author: None,
                expires: Some("2026-01-01".to_owned()),
            },
        ];

        // On 2026-12-06: waiver 0 is active, waiver 1 is expired.
        let mut matcher = WaiverMatcher::new(&waivers, Some(IsoDate::parse("2026-12-06").unwrap()));

        let refs = vec!["U1".to_owned(), "C4".to_owned(), "R1".to_owned()];
        let nets = vec!["+3V3".to_owned()];
        let hit = matcher.find_match(&WaiverMatchInput {
            rule_id: "DFM-011",
            refs: &refs,
            nets: &nets,
            fingerprint: "0000000000000000",
            scope: "F.Cu",
            variant: "default",
        });
        assert!(hit.is_some());

        // Different variant does not match waiver 0.
        let miss_variant = matcher.find_match(&WaiverMatchInput {
            rule_id: "DFM-011",
            refs: &refs,
            nets: &nets,
            fingerprint: "0000000000000000",
            scope: "F.Cu",
            variant: "populated_v2",
        });
        assert!(miss_variant.is_none());

        // Expired waiver 1 does NOT suppress RP-001.
        let usb = vec!["USB_DP".to_owned()];
        let miss_expired = matcher.find_match(&WaiverMatchInput {
            rule_id: "RP-001",
            refs: &[],
            nets: &usb,
            fingerprint: "254bdfdef8e4e5ff",
            scope: "F.Cu",
            variant: "default",
        });
        assert!(miss_expired.is_none());

        assert_eq!(matcher.expired_waivers().len(), 1);
        assert_eq!(matcher.expired_waivers()[0].rule, "RP-001");
        assert!(matcher.unused_waivers().is_empty());
    }

    #[test]
    fn json_schema_is_draft_2020_12_and_deterministic() {
        let a = export_json_schema_string().expect("export schema a");
        let b = export_json_schema_string().expect("export schema b");
        assert_eq!(a, b);
        let parsed: serde_json::Value = serde_json::from_str(&a).expect("valid json");
        assert_eq!(
            parsed["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert!(parsed["properties"]["waivers"].is_object());
        assert!(parsed["properties"]["dfm"].is_object());
    }
}
