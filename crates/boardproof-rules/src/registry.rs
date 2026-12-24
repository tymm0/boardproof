//! Authoritative, deterministic verification engine registry and runtime contract enforcement.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use boardproof_config::catalog::{RuleCatalogEntry, RuleDescriptor, RuleDomain, Severity};
use boardproof_config::{
    ConfigRegistryError, ConfigSchemaRegistry, is_reserved_engine_id, is_valid_engine_id,
    is_valid_rule_id, suggest_closest,
};
use rayon::prelude::*;

use crate::{
    AnalysisContext, DfmEngine, Diagnostic, ReturnPathEngine, SemanticEngine, ThermalEngine,
    VerificationEngine, all_rule_catalog, apply_config_and_waivers,
};

/// Canonical core engine IDs in default pipeline execution order.
const CORE_PIPELINE_ORDER: [&str; 4] = ["ee", "dfm", "rp", "thm"];

/// Canonical core engine IDs in `list-rules` / HTML matrix catalog order.
const CORE_CATALOG_ORDER: [&str; 4] = ["ee", "dfm", "thm", "rp"];

/// Distinguishes fully skipped rules from partially evaluated rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleSkipKind {
    /// The rule did not evaluate at all; emitting any diagnostic violates the engine contract.
    Full,
    /// The rule evaluated available inputs while skipping unavailable sub-checks
    /// (for example, evaluating schematic checks when the PCB is absent); diagnostics from
    /// the evaluated portion are permitted.
    Partial,
}

/// Typed skip or partial-evaluation record returned by [`VerificationEngine::skipped_rules`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSkip {
    /// Whether the rule was fully skipped or partially evaluated.
    pub kind: RuleSkipKind,
    /// Human-readable reason explaining why full evaluation did not occur.
    pub reason: String,
    /// Whether this skip entry is serialized into `report.project.skipped_rules`.
    ///
    /// Defaults to `true`. Set to `false` via [`Self::partial_audit_only`] when preserving
    /// legacy serialized summary bytes while still excluding a partially evaluated rule from
    /// completely-executed audit results.
    pub report_in_summary: bool,
}

impl RuleSkip {
    /// Construct a full-skip record (emitting diagnostics for this rule is forbidden).
    #[must_use]
    pub fn full(reason: impl Into<String>) -> Self {
        Self {
            kind: RuleSkipKind::Full,
            reason: reason.into(),
            report_in_summary: true,
        }
    }

    /// Construct a partial-evaluation record reported in both audit accessors and
    /// serialized `project.skipped_rules` (diagnostics from evaluated sub-checks are allowed).
    #[must_use]
    pub fn partial(reason: impl Into<String>) -> Self {
        Self {
            kind: RuleSkipKind::Partial,
            reason: reason.into(),
            report_in_summary: true,
        }
    }

    /// Construct a partial-evaluation record tracked in typed audit accessors
    /// (`rule_skips()`, `partially_evaluated_rules()`, `executed_rules()`) without altering
    /// serialized `project.skipped_rules`.
    #[must_use]
    pub fn partial_audit_only(reason: impl Into<String>) -> Self {
        Self {
            kind: RuleSkipKind::Partial,
            reason: reason.into(),
            report_in_summary: false,
        }
    }
}

/// Errors returned while registering a [`VerificationEngine`] into an [`EngineRegistry`].
#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// Engine ID is empty or uses characters outside `[a-z0-9_-]`.
    InvalidEngineId(String),
    /// Engine ID is reserved (`"all"` or `"config"`).
    ReservedEngineId(String),
    /// Another engine with the same ID is already registered.
    DuplicateEngineId(String),
    /// Rule ID does not follow canonical uppercase `[A-Z][A-Z0-9]*-[A-Z0-9]+`.
    InvalidRuleId {
        /// Owning engine ID.
        engine: String,
        /// Invalid rule ID.
        rule_id: String,
    },
    /// A `RuleDescriptor` claims a different engine ID than the registering engine.
    DescriptorEngineMismatch {
        /// Registering engine ID.
        engine: String,
        /// Descriptor rule ID.
        rule_id: String,
        /// Actual `desc.engine`.
        actual_engine: String,
    },
    /// A `RuleCatalogEntry` claims a different engine ID than the registering engine.
    CatalogEngineMismatch {
        /// Registering engine ID.
        engine: String,
        /// Catalog rule ID.
        rule_id: String,
        /// Actual `entry.engine`.
        actual_engine: String,
    },
    /// Duplicate descriptor ID within the same engine.
    DuplicateDescriptorId {
        /// Registering engine ID.
        engine: String,
        /// Duplicated rule ID.
        rule_id: String,
    },
    /// Duplicate catalog entry ID within the same engine.
    DuplicateCatalogId {
        /// Registering engine ID.
        engine: String,
        /// Duplicated rule ID.
        rule_id: String,
    },
    /// Descriptors and catalog entries do not form a 1:1 bijection by rule ID.
    CatalogCardinalityMismatch {
        /// Registering engine ID.
        engine: String,
        /// Descriptor IDs lacking a catalog entry.
        missing_catalog: Vec<String>,
        /// Catalog IDs lacking a descriptor.
        extra_catalog: Vec<String>,
    },
    /// Paired descriptor and catalog entry disagree on `default_severity`.
    CatalogSeverityMismatch {
        /// Registering engine ID.
        engine: String,
        /// Rule ID.
        rule_id: String,
        /// Severity declared on `RuleDescriptor`.
        descriptor_severity: Severity,
        /// Severity declared on `RuleCatalogEntry`.
        catalog_severity: Severity,
    },
    /// Rule ID collides with a rule or audit rule already present in the registry.
    DuplicateRuleId {
        /// Registering engine ID.
        engine: String,
        /// Colliding rule ID.
        rule_id: String,
    },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEngineId(id) => {
                write!(f, "invalid engine ID `{id}`: must match `[a-z0-9_-]+`")
            }
            Self::ReservedEngineId(id) => {
                write!(f, "reserved engine ID `{id}` cannot be registered")
            }
            Self::DuplicateEngineId(id) => write!(f, "duplicate engine ID `{id}`"),
            Self::InvalidRuleId { engine, rule_id } => write!(
                f,
                "engine `{engine}` declared invalid rule ID `{rule_id}` (must match `[A-Z][A-Z0-9]*-[A-Z0-9]+`)"
            ),
            Self::DescriptorEngineMismatch {
                engine,
                rule_id,
                actual_engine,
            } => write!(
                f,
                "engine `{engine}` returned descriptor `{rule_id}` owned by `{actual_engine}`"
            ),
            Self::CatalogEngineMismatch {
                engine,
                rule_id,
                actual_engine,
            } => write!(
                f,
                "engine `{engine}` returned catalog entry `{rule_id}` owned by `{actual_engine}`"
            ),
            Self::DuplicateDescriptorId { engine, rule_id } => {
                write!(
                    f,
                    "engine `{engine}` declared duplicate descriptor ID `{rule_id}`"
                )
            }
            Self::DuplicateCatalogId { engine, rule_id } => {
                write!(
                    f,
                    "engine `{engine}` declared duplicate catalog entry ID `{rule_id}`"
                )
            }
            Self::CatalogCardinalityMismatch {
                engine,
                missing_catalog,
                extra_catalog,
            } => write!(
                f,
                "engine `{engine}` descriptors and catalog entries must match 1:1 (missing catalog: {missing_catalog:?}, extra catalog: {extra_catalog:?})"
            ),
            Self::CatalogSeverityMismatch {
                engine,
                rule_id,
                descriptor_severity,
                catalog_severity,
            } => write!(
                f,
                "engine `{engine}` rule `{rule_id}` severity mismatch between descriptor ({descriptor_severity:?}) and catalog ({catalog_severity:?})"
            ),
            Self::DuplicateRuleId { engine, rule_id } => {
                write!(
                    f,
                    "engine `{engine}` rule ID `{rule_id}` is already registered"
                )
            }
        }
    }
}

impl std::error::Error for RegistryError {}

/// Deterministic runtime error returned by [`EngineRegistry::run_checked`] when a registered
/// engine violates its ownership or full-skip contract.
#[derive(Debug, PartialEq, Eq)]
pub enum EngineContractError {
    /// Emitted diagnostic claims a different engine ID than the emitting engine.
    ForeignDiagnosticEngine {
        /// Registered ID of the engine whose `run()` produced the diagnostic.
        expected_engine: String,
        /// Foreign `Diagnostic.engine` value.
        actual_engine: String,
        /// Diagnostic rule ID.
        rule_id: String,
    },
    /// Emitted diagnostic uses a rule ID not declared by the emitting engine.
    UnregisteredDiagnosticRule {
        /// Emitting engine ID.
        engine: String,
        /// Unregistered rule ID.
        rule_id: String,
    },
    /// `skipped_rules()` returned a rule ID not owned by the emitting engine.
    ForeignSkippedRule {
        /// Emitting engine ID.
        engine: String,
        /// Foreign rule ID.
        rule_id: String,
    },
    /// `skipped_rules()` returned a meta rule rather than an analysis rule.
    MetaSkippedRule {
        /// Emitting engine ID.
        engine: String,
        /// Meta rule ID.
        rule_id: String,
    },
    /// A rule marked `RuleSkipKind::Full` simultaneously emitted a diagnostic.
    FullSkippedRuleEmittedDiagnostic {
        /// Emitting engine ID.
        engine: String,
        /// Rule ID.
        rule_id: String,
    },
}

impl fmt::Display for EngineContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ForeignDiagnosticEngine {
                expected_engine,
                actual_engine,
                rule_id,
            } => write!(
                f,
                "engine `{expected_engine}` emitted diagnostic for rule `{rule_id}` with foreign engine `{actual_engine}`"
            ),
            Self::UnregisteredDiagnosticRule { engine, rule_id } => write!(
                f,
                "engine `{engine}` emitted diagnostic for unregistered rule `{rule_id}`"
            ),
            Self::ForeignSkippedRule { engine, rule_id } => write!(
                f,
                "engine `{engine}` reported skip status for foreign rule `{rule_id}`"
            ),
            Self::MetaSkippedRule { engine, rule_id } => write!(
                f,
                "engine `{engine}` reported skip status for meta rule `{rule_id}`"
            ),
            Self::FullSkippedRuleEmittedDiagnostic { engine, rule_id } => write!(
                f,
                "engine `{engine}` emitted a diagnostic for rule `{rule_id}` while marking it fully skipped"
            ),
        }
    }
}

impl std::error::Error for EngineContractError {}

/// Result of executing all enabled engines in an [`EngineRegistry`] with runtime contract checks.
#[derive(Debug, Clone)]
pub struct EngineRunOutput {
    /// Canonically sorted diagnostics after rule filtering, severity overrides, and waivers.
    pub diagnostics: Vec<Diagnostic>,
    /// Validated per-rule full-skip and partial-evaluation statuses across registered engines.
    pub rule_skips: BTreeMap<String, RuleSkip>,
    /// Enabled rule descriptors (analysis plus selectable meta rules) in canonical engine order.
    pub enabled_rules: Vec<RuleDescriptor>,
}

struct RegisteredEngine {
    engine: Box<dyn VerificationEngine>,
    owned_rules: BTreeSet<String>,
    owned_analysis_rules: BTreeSet<String>,
}

/// Authoritative registry of verification engines and rule catalog metadata.
pub struct EngineRegistry {
    engines: Vec<RegisteredEngine>,
    audit_meta_rules: Vec<RuleCatalogEntry>,
    registered_rule_ids: BTreeSet<String>,
}

impl std::fmt::Debug for EngineRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ids: Vec<&str> = self.engines.iter().map(|e| e.engine.id()).collect();
        f.debug_struct("EngineRegistry")
            .field("engines", &ids)
            .field("rule_count", &self.registered_rule_ids.len())
            .finish()
    }
}

impl Default for EngineRegistry {
    fn default() -> Self {
        Self::core()
    }
}

impl EngineRegistry {
    /// Construct the default v1.0 registry containing the 4 core verification engines and
    /// built-in waiver-audit meta rules.
    #[must_use]
    pub fn core() -> Self {
        let audit_meta_rules: Vec<RuleCatalogEntry> = all_rule_catalog()
            .iter()
            .copied()
            .filter(|entry| entry.domain == RuleDomain::Config)
            .collect();
        let registered_rule_ids: BTreeSet<String> = audit_meta_rules
            .iter()
            .map(|entry| entry.id.to_owned())
            .collect();
        let mut registry = Self {
            engines: Vec::with_capacity(4),
            audit_meta_rules,
            registered_rule_ids,
        };
        registry
            .try_register(Box::new(SemanticEngine))
            .expect("core SemanticEngine must satisfy registry invariants");
        registry
            .try_register(Box::new(DfmEngine))
            .expect("core DfmEngine must satisfy registry invariants");
        registry
            .try_register(Box::new(ReturnPathEngine))
            .expect("core ReturnPathEngine must satisfy registry invariants");
        registry
            .try_register(Box::new(ThermalEngine))
            .expect("core ThermalEngine must satisfy registry invariants");
        registry
    }

    /// Register an additional [`VerificationEngine`], enforcing unique canonical IDs and exact
    /// 1:1 descriptor/catalog cardinality.
    pub fn try_register(
        &mut self,
        engine: Box<dyn VerificationEngine>,
    ) -> Result<(), RegistryError> {
        let engine_id = engine.id();
        if is_reserved_engine_id(engine_id) {
            return Err(RegistryError::ReservedEngineId(engine_id.to_owned()));
        }
        if !is_valid_engine_id(engine_id) {
            return Err(RegistryError::InvalidEngineId(engine_id.to_owned()));
        }
        if self.engines.iter().any(|e| e.engine.id() == engine_id) {
            return Err(RegistryError::DuplicateEngineId(engine_id.to_owned()));
        }

        let descriptors = engine.rule_descriptors();
        let catalog = engine.catalog_entries();

        let mut descriptor_map: BTreeMap<&str, &RuleDescriptor> = BTreeMap::new();
        for desc in descriptors {
            if !is_valid_rule_id(desc.id) {
                return Err(RegistryError::InvalidRuleId {
                    engine: engine_id.to_owned(),
                    rule_id: desc.id.to_owned(),
                });
            }
            if desc.engine != engine_id {
                return Err(RegistryError::DescriptorEngineMismatch {
                    engine: engine_id.to_owned(),
                    rule_id: desc.id.to_owned(),
                    actual_engine: desc.engine.to_owned(),
                });
            }
            if descriptor_map.insert(desc.id, desc).is_some() {
                return Err(RegistryError::DuplicateDescriptorId {
                    engine: engine_id.to_owned(),
                    rule_id: desc.id.to_owned(),
                });
            }
        }

        let mut catalog_map: BTreeMap<&str, &RuleCatalogEntry> = BTreeMap::new();
        for entry in catalog {
            if !is_valid_rule_id(entry.id) {
                return Err(RegistryError::InvalidRuleId {
                    engine: engine_id.to_owned(),
                    rule_id: entry.id.to_owned(),
                });
            }
            if entry.engine != engine_id {
                return Err(RegistryError::CatalogEngineMismatch {
                    engine: engine_id.to_owned(),
                    rule_id: entry.id.to_owned(),
                    actual_engine: entry.engine.to_owned(),
                });
            }
            if catalog_map.insert(entry.id, entry).is_some() {
                return Err(RegistryError::DuplicateCatalogId {
                    engine: engine_id.to_owned(),
                    rule_id: entry.id.to_owned(),
                });
            }
        }

        let missing_catalog: Vec<String> = descriptor_map
            .keys()
            .filter(|id| !catalog_map.contains_key(*id))
            .map(|id| (*id).to_owned())
            .collect();
        let extra_catalog: Vec<String> = catalog_map
            .keys()
            .filter(|id| !descriptor_map.contains_key(*id))
            .map(|id| (*id).to_owned())
            .collect();
        if !missing_catalog.is_empty() || !extra_catalog.is_empty() {
            return Err(RegistryError::CatalogCardinalityMismatch {
                engine: engine_id.to_owned(),
                missing_catalog,
                extra_catalog,
            });
        }

        for (&rule_id, desc) in &descriptor_map {
            let entry = catalog_map[rule_id];
            if desc.default_severity != entry.default_severity {
                return Err(RegistryError::CatalogSeverityMismatch {
                    engine: engine_id.to_owned(),
                    rule_id: rule_id.to_owned(),
                    descriptor_severity: desc.default_severity,
                    catalog_severity: entry.default_severity,
                });
            }
            if self.registered_rule_ids.contains(rule_id) {
                return Err(RegistryError::DuplicateRuleId {
                    engine: engine_id.to_owned(),
                    rule_id: rule_id.to_owned(),
                });
            }
        }

        let mut owned_rules = BTreeSet::new();
        let mut owned_analysis_rules = BTreeSet::new();
        for (&rule_id, entry) in &catalog_map {
            self.registered_rule_ids.insert(rule_id.to_owned());
            owned_rules.insert(rule_id.to_owned());
            if !entry.is_meta() {
                owned_analysis_rules.insert(rule_id.to_owned());
            }
        }

        self.engines.push(RegisteredEngine {
            engine,
            owned_rules,
            owned_analysis_rules,
        });
        // Keep core engines in canonical pipeline order followed by additional engines sorted by ID
        // so registration order never affects output bytes.
        self.engines.sort_by(|a, b| {
            let key = |id: &'static str| {
                CORE_PIPELINE_ORDER
                    .iter()
                    .position(|core_id| *core_id == id)
                    .map_or((1u8, usize::MAX, id), |pos| (0u8, pos, ""))
            };
            key(a.engine.id()).cmp(&key(b.engine.id()))
        });

        Ok(())
    }

    /// Builder convenience wrapper around [`Self::try_register`].
    pub fn with_engine(
        mut self,
        engine: Box<dyn VerificationEngine>,
    ) -> Result<Self, RegistryError> {
        self.try_register(engine)?;
        Ok(self)
    }

    /// Trait object references to all registered engines in canonical deterministic order.
    #[must_use]
    pub fn engines(&self) -> Vec<&dyn VerificationEngine> {
        self.engines.iter().map(|e| e.engine.as_ref()).collect()
    }

    /// Sorted list of all registered engine IDs (`dfm`, `ee`, `rp`, `thm`, plus registered extras).
    #[must_use]
    pub fn engine_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .engines
            .iter()
            .map(|e| e.engine.id().to_owned())
            .collect();
        ids.sort();
        ids
    }

    /// Filterable engine IDs in canonical UI display order: core engines (`ee`, `dfm`, `thm`, `rp`)
    /// followed by additional registered engines sorted lexicographically.
    #[must_use]
    pub fn filter_engine_ids(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.engines.len());
        for core_id in CORE_CATALOG_ORDER {
            if self.engines.iter().any(|e| e.engine.id() == core_id) {
                out.push(core_id.to_owned());
            }
        }
        let mut extras: Vec<String> = self
            .engines
            .iter()
            .map(|e| e.engine.id())
            .filter(|id| !CORE_CATALOG_ORDER.contains(id))
            .map(str::to_owned)
            .collect();
        extras.sort();
        out.extend(extras);
        out
    }

    /// Deterministic map of registered engine ID -> display name.
    #[must_use]
    pub fn engine_display_names(&self) -> BTreeMap<String, String> {
        self.engines
            .iter()
            .map(|e| (e.engine.id().to_owned(), e.engine.display_name().to_owned()))
            .collect()
    }

    /// Complete rule catalog across all registered engines and built-in audit meta rules,
    /// preserving core v1.0 catalog order (`ee`, `dfm`, `thm`, `rp`, external analysis rules,
    /// selectable meta rules, waiver-audit meta rules).
    #[must_use]
    pub fn all_rule_catalog(&self) -> Vec<RuleCatalogEntry> {
        let mut analysis = Vec::new();
        let mut selectable_meta = Vec::new();

        // Emit core engines in exact v1.0 catalog order first.
        for core_id in CORE_CATALOG_ORDER {
            if let Some(reg) = self.engines.iter().find(|e| e.engine.id() == core_id) {
                for entry in reg.engine.catalog_entries() {
                    if entry.is_meta() {
                        selectable_meta.push(*entry);
                    } else {
                        analysis.push(*entry);
                    }
                }
            }
        }

        // Append additional registered engines sorted by engine ID.
        let mut extras: Vec<&RegisteredEngine> = self
            .engines
            .iter()
            .filter(|e| !CORE_CATALOG_ORDER.contains(&e.engine.id()))
            .collect();
        extras.sort_by_key(|e| e.engine.id());
        for reg in extras {
            for entry in reg.engine.catalog_entries() {
                if entry.is_meta() {
                    selectable_meta.push(*entry);
                } else {
                    analysis.push(*entry);
                }
            }
        }

        analysis.extend(selectable_meta);
        analysis.extend(self.audit_meta_rules.iter().copied());
        analysis
    }

    /// Non-meta analysis rule catalog entries in canonical order.
    #[must_use]
    pub fn analysis_rules(&self) -> Vec<RuleCatalogEntry> {
        self.all_rule_catalog()
            .into_iter()
            .filter(|entry| !entry.is_meta())
            .collect()
    }

    /// Selectable (configurable and waivable) rule IDs (`domain != RuleDomain::Config`) in canonical order.
    #[must_use]
    pub fn selectable_rule_ids(&self) -> Vec<String> {
        self.all_rule_catalog()
            .into_iter()
            .filter(|entry| entry.domain != RuleDomain::Config)
            .map(|entry| entry.id.to_owned())
            .collect()
    }

    /// Meta rule IDs (such as `DFM-PROFILE`, `WAIVER-EXPIRED`, `WAIVER-UNUSED`).
    #[must_use]
    pub fn meta_rule_ids(&self) -> BTreeSet<String> {
        self.all_rule_catalog()
            .into_iter()
            .filter(RuleCatalogEntry::is_meta)
            .map(|entry| entry.id.to_owned())
            .collect()
    }

    /// Look up a rich catalog entry case-insensitively across all registered engines and audit meta rules.
    #[must_use]
    pub fn find_rule_catalog(&self, id: &str) -> Option<RuleCatalogEntry> {
        let needle = id.trim();
        self.all_rule_catalog()
            .into_iter()
            .find(|entry| entry.id.eq_ignore_ascii_case(needle))
    }

    /// Look up a [`RuleDescriptor`] case-insensitively across all registered engines and audit meta rules.
    #[must_use]
    pub fn find_rule_descriptor(&self, id: &str) -> Option<RuleDescriptor> {
        let needle = id.trim();
        for reg in &self.engines {
            if let Some(desc) = reg
                .engine
                .rule_descriptors()
                .iter()
                .find(|d| d.id.eq_ignore_ascii_case(needle))
            {
                return Some(desc.clone());
            }
        }
        self.audit_meta_rules
            .iter()
            .find(|entry| entry.id.eq_ignore_ascii_case(needle))
            .map(RuleCatalogEntry::as_descriptor)
    }

    /// Suggest the closest registered rule ID for a mistyped string.
    #[must_use]
    pub fn suggest_rule_id(&self, id: &str) -> Option<String> {
        let catalog = self.all_rule_catalog();
        let ids: Vec<&str> = catalog.iter().map(|entry| entry.id).collect();
        suggest_closest(id, &ids).map(str::to_owned)
    }

    /// Derive a synchronized [`ConfigSchemaRegistry`] from this authoritative engine registry.
    pub fn to_config_registry(&self) -> Result<ConfigSchemaRegistry, ConfigRegistryError> {
        ConfigSchemaRegistry::from_identities(self.engine_ids(), self.selectable_rule_ids())
    }

    /// Execute all enabled registered engines in parallel via `rayon`, enforce strict runtime
    /// diagnostic and skip ownership contracts in deterministic canonical engine order, and apply
    /// configuration filtering, severity overrides, and waivers.
    pub fn run_checked(
        &self,
        ctx: &AnalysisContext<'_>,
    ) -> Result<EngineRunOutput, EngineContractError> {
        let active_flags: Vec<bool> = self
            .engines
            .iter()
            .map(|reg| {
                ctx.config.is_engine_enabled(reg.engine.id())
                    || reg
                        .engine
                        .rule_descriptors()
                        .iter()
                        .any(|desc| ctx.config.force_enabled_rules.contains(desc.id))
            })
            .collect();

        let enabled_rules: Vec<RuleDescriptor> = self
            .engines
            .iter()
            .zip(&active_flags)
            .filter(|(_, active)| **active)
            .flat_map(|(reg, _)| reg.engine.rule_descriptors().iter().cloned())
            .filter(|desc| ctx.config.is_rule_enabled(desc.id, desc.engine))
            .collect();

        struct RawEngineOutcome {
            diagnostics: Option<Vec<Diagnostic>>,
            skips: BTreeMap<String, RuleSkip>,
        }

        // Execute active engines and collect skip records in parallel; validate strictly in canonical order.
        let per_engine: Vec<RawEngineOutcome> = self
            .engines
            .par_iter()
            .zip(active_flags.par_iter())
            .map(|(reg, &active)| RawEngineOutcome {
                diagnostics: active.then(|| reg.engine.run(ctx)),
                skips: reg.engine.skipped_rules(ctx),
            })
            .collect();

        let mut raw_diagnostics = Vec::new();
        let mut all_rule_skips = BTreeMap::new();

        for (reg, outcome) in self.engines.iter().zip(per_engine) {
            let RawEngineOutcome {
                diagnostics: maybe_diags,
                skips,
            } = outcome;
            let engine_id = reg.engine.id();
            for rule_id in skips.keys() {
                if !reg.owned_rules.contains(rule_id) {
                    return Err(EngineContractError::ForeignSkippedRule {
                        engine: engine_id.to_owned(),
                        rule_id: rule_id.clone(),
                    });
                }
                if !reg.owned_analysis_rules.contains(rule_id) {
                    return Err(EngineContractError::MetaSkippedRule {
                        engine: engine_id.to_owned(),
                        rule_id: rule_id.clone(),
                    });
                }
            }

            if let Some(diags) = maybe_diags {
                for diag in &diags {
                    if diag.engine != engine_id {
                        return Err(EngineContractError::ForeignDiagnosticEngine {
                            expected_engine: engine_id.to_owned(),
                            actual_engine: diag.engine.clone(),
                            rule_id: diag.rule_id.clone(),
                        });
                    }
                    if !reg.owned_rules.contains(&diag.rule_id) {
                        return Err(EngineContractError::UnregisteredDiagnosticRule {
                            engine: engine_id.to_owned(),
                            rule_id: diag.rule_id.clone(),
                        });
                    }
                    if skips
                        .get(&diag.rule_id)
                        .is_some_and(|skip| skip.kind == RuleSkipKind::Full)
                    {
                        return Err(EngineContractError::FullSkippedRuleEmittedDiagnostic {
                            engine: engine_id.to_owned(),
                            rule_id: diag.rule_id.clone(),
                        });
                    }
                }
                raw_diagnostics.extend(diags);
            }

            all_rule_skips.extend(skips);
        }

        let diagnostics = apply_config_and_waivers(raw_diagnostics, ctx);

        Ok(EngineRunOutput {
            diagnostics,
            rule_skips: all_rule_skips,
            enabled_rules,
        })
    }
}
