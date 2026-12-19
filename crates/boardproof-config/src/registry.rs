//! Extensible configuration schema registry for additive TOML sections, rule parameters,
//! and fabricator profiles.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use schemars::JsonSchema;
use schemars::r#gen::SchemaSettings;
use schemars::schema::{
    InstanceType, ObjectValidation, RootSchema, Schema, SchemaObject, SingleOrVec,
};
use serde::de::{self, Deserialize, DeserializeOwned, MapAccess, SeqAccess, Visitor};
use thiserror::Error;
use toml::Table;

use crate::profiles::{BUILTIN_FAB_PROFILE_IDS, FabProfile, builtin_fab_profiles};
use crate::schema::{ALL_ENGINE_IDS, ALL_RULE_IDS, RuleOverrideConfig, RuleSeveritySetting};
use crate::validate::{
    ConfigDiagnostic, ConfigSource, byte_offset_to_line_col, core_allowed_keys_for_rule,
    locate_span, make_diag, suggest_closest,
};

/// Engine identifiers reserved by BoardProof core reporting and UI filtering.
pub const RESERVED_ENGINE_IDS: [&str; 2] = ["all", "config"];

/// Core top-level `boardproof.toml` table/field names that extension sections may not shadow.
pub const CORE_TOP_LEVEL_KEYS: [&str; 10] = [
    "schema_version",
    "project",
    "dfm",
    "thermal",
    "return_path",
    "nets",
    "net_classes",
    "components",
    "rules",
    "waivers",
];

/// Reserved per-rule override keys owned by core configuration handling on every rule.
pub const RESERVED_RULE_EXTENSION_KEYS: [&str; 2] = ["severity", "enabled"];

/// Returns `true` if `id` is a reserved engine identifier (`"all"` or `"config"`).
#[must_use]
pub fn is_reserved_engine_id(id: &str) -> bool {
    RESERVED_ENGINE_IDS.contains(&id)
}

/// Returns `true` if `id` is a valid non-reserved lowercase engine identifier (`[a-z0-9_-]+`).
#[must_use]
pub fn is_valid_engine_id(id: &str) -> bool {
    !id.is_empty()
        && !is_reserved_engine_id(id)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Returns `true` if `id` is a canonical uppercase Rule ID (`[A-Z][A-Z0-9]*-[A-Z0-9]+`).
#[must_use]
pub fn is_valid_rule_id(id: &str) -> bool {
    let Some((prefix, suffix)) = id.split_once('-') else {
        return false;
    };
    if prefix.is_empty() || suffix.is_empty() {
        return false;
    }
    let mut prefix_bytes = prefix.bytes();
    let Some(first) = prefix_bytes.next() else {
        return false;
    };
    first.is_ascii_uppercase()
        && prefix_bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && suffix
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// Returns `true` if `name` is a valid TOML identifier for a top-level extension section.
#[must_use]
pub fn is_valid_section_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Returns `true` if `id` is a canonical fabricator profile identifier: non-empty, no leading or
/// trailing whitespace, no embedded whitespace/control characters, and no commas (which conflict
/// with comma-delimited CLI `--fab-profile` selection).
#[must_use]
pub fn is_valid_fab_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id == id.trim()
        && !id.contains(',')
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Errors returned while constructing or extending a [`ConfigSchemaRegistry`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigRegistryError {
    /// Engine ID is empty or uses characters outside `[a-z0-9_-]`.
    #[error("invalid engine ID `{0}`: must match `[a-z0-9_-]+`")]
    InvalidEngineId(String),
    /// Engine ID collides with a reserved identifier (`"all"` or `"config"`).
    #[error("reserved engine ID `{0}` cannot be registered")]
    ReservedEngineId(String),
    /// Duplicate engine ID registered.
    #[error("duplicate engine ID `{0}`")]
    DuplicateEngineId(String),
    /// Rule ID does not follow canonical uppercase `<PREFIX>-<CODE>` format.
    #[error("invalid rule ID `{0}`: must match canonical uppercase `[A-Z][A-Z0-9]*-[A-Z0-9]+`")]
    InvalidRuleId(String),
    /// Duplicate rule ID registered.
    #[error("duplicate rule ID `{0}`")]
    DuplicateRuleId(String),
    /// Extension section name is invalid.
    #[error("invalid extension section name `{0}`: must match `[a-z0-9_-]+`")]
    InvalidSectionName(String),
    /// Extension section name collides with a core section or another extension section.
    #[error("duplicate or reserved extension section name `{0}`")]
    DuplicateSectionName(String),
    /// Rule extension targets a rule ID that is not registered as selectable.
    #[error("rule extension targets unregistered selectable rule `{0}`")]
    UnregisteredRuleExtension(String),
    /// Duplicate rule extension for the same rule ID.
    #[error("duplicate rule extension for rule `{0}`")]
    DuplicateRuleExtension(String),
    /// Rule extension attempts to declare an invalid or core-owned parameter key.
    #[error("invalid or core-reserved key `{key}` in rule extension for `{rule_id}`")]
    ReservedRuleExtensionKey {
        /// Target rule ID.
        rule_id: String,
        /// Conflicting or empty key name.
        key: String,
    },
    /// Rule extension schema properties disagree with the declared `allowed_keys`.
    #[error(
        "rule extension schema properties for `{rule_id}` ({schema_keys:?}) do not match declared allowed_keys ({allowed_keys:?})"
    )]
    RuleExtensionSchemaKeyMismatch {
        /// Target rule ID.
        rule_id: String,
        /// Keys declared in `allowed_keys`.
        allowed_keys: Vec<String>,
        /// Property keys present on the extension's object schema.
        schema_keys: Vec<String>,
    },
    /// Extension schema must be an object schema matching a TOML table.
    #[error("extension schema for `{0}` must describe a JSON object")]
    NonObjectSchema(String),
    /// Generated JSON Schema definition key collides with an existing definition.
    #[error("duplicate JSON Schema definition `{name}`")]
    DuplicateSchemaDefinition {
        /// Conflicting namespaced definition name.
        name: String,
    },
    /// Registered fabricator profile ID collides with a core or previously registered profile.
    #[error("duplicate fabricator profile ID `{0}`")]
    DuplicateFabProfile(String),
    /// Registered fabricator profile violates basic validity invariants.
    #[error("invalid fabricator profile `{id}`: {reason}")]
    InvalidFabProfile {
        /// Profile ID.
        id: String,
        /// Human-readable reason.
        reason: String,
    },
}

/// One segment in a structured TOML path for exact span lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathStep<'a> {
    /// Table key lookup (supports literal keys containing periods).
    Key(&'a str),
    /// Zero-based array or array-of-tables index.
    Index(usize),
}

/// Source-aware validation context passed to typed extension section and rule validators
/// during configuration loading.
pub struct ExtensionValidationContext<'a> {
    source_name: &'a str,
    source: &'a ConfigSource<'a>,
    base_path: Vec<&'a str>,
    section_label: String,
    table: &'a Table,
    skip_core_keys: &'static [&'static str],
    schema: Option<&'a RootSchema>,
}

impl<'a> ExtensionValidationContext<'a> {
    pub(crate) fn new(
        source_name: &'a str,
        source: &'a ConfigSource<'a>,
        base_path: Vec<&'a str>,
        section_label: String,
        table: &'a Table,
        skip_core_keys: &'static [&'static str],
        schema: Option<&'a RootSchema>,
    ) -> Self {
        Self {
            source_name,
            source,
            base_path,
            section_label,
            table,
            skip_core_keys,
            schema,
        }
    }

    /// Display name of the `boardproof.toml` source file.
    #[must_use]
    pub fn source_name(&self) -> &'a str {
        self.source_name
    }

    /// Raw original `boardproof.toml` source text.
    #[must_use]
    pub fn source(&self) -> &'a str {
        self.source
    }

    /// Human-readable label of the section being validated (e.g., `"[my_ext]"` or `"[rules.\"EX-001\"]"`).
    #[must_use]
    pub fn section_label(&self) -> &str {
        &self.section_label
    }

    /// Parsed TOML table for this extension section or rule's extra parameters.
    #[must_use]
    pub fn table(&self) -> &'a Table {
        self.table
    }

    /// Convert a byte offset in [`Self::source`] to 1-based `(line, column)`.
    #[must_use]
    pub fn line_col(&self, offset: usize) -> (usize, usize) {
        byte_offset_to_line_col(self.source, offset)
    }

    /// Locate the original byte span of a key or value nested beneath this section.
    #[must_use]
    pub fn locate_span(
        &self,
        sub_path: &[&str],
        array_index: Option<usize>,
        key: &str,
        want_value: bool,
    ) -> Range<usize> {
        let mut full_path = Vec::with_capacity(self.base_path.len() + sub_path.len());
        full_path.extend_from_slice(&self.base_path);
        full_path.extend_from_slice(sub_path);
        locate_span(self.source, &full_path, array_index, key, want_value)
    }

    /// Locate the original byte span of an arbitrary structured path (keys and nested array
    /// indexes) beneath this section.
    #[must_use]
    pub fn locate_path_span(&self, steps: &[PathStep<'_>], want_value: bool) -> Range<usize> {
        let mut current = Some(self.source.0.as_item());
        for segment in &self.base_path {
            current = current.and_then(|item| item.get(*segment));
        }
        let Some((last, prefix)) = steps.split_last() else {
            return self.section_span();
        };
        for step in prefix {
            current = match step {
                PathStep::Key(k) => current.and_then(|item| item.get(*k)),
                PathStep::Index(i) => current.and_then(|item| item.get(*i)),
            };
        }
        match last {
            PathStep::Key(k) => current
                .and_then(|item| item.as_table_like())
                .and_then(|tbl| tbl.get_key_value(k))
                .and_then(|(key, val)| if want_value { val.span() } else { key.span() })
                .unwrap_or_else(|| self.section_span()),
            PathStep::Index(i) => current
                .and_then(|item| item.get(*i))
                .and_then(toml_edit::Item::span)
                .unwrap_or_else(|| self.section_span()),
        }
    }

    /// Locate the original byte span of this section's own header/key in `boardproof.toml`.
    #[must_use]
    pub fn section_span(&self) -> Range<usize> {
        if let Some((&last, parent)) = self.base_path.split_last() {
            locate_span(self.source, parent, None, last, false)
        } else {
            0..0
        }
    }

    /// Deserialize this extension section or rule's extra parameters directly from the original
    /// `toml_edit` document so Serde handles tagged enums, nested structs, arrays, and quoted keys
    /// authoritatively while preserving exact original file byte spans on every error.
    pub fn deserialize_typed<T: DeserializeOwned>(&self) -> Result<T, Box<ConfigDiagnostic>> {
        let deserializer = toml_edit::de::Deserializer::from(self.source.0.clone());
        let tracked_path: Rc<RefCell<Vec<OwnedPathStep>>> = Rc::new(RefCell::new(Vec::new()));
        let seed = PathDeserializeSeed::<T> {
            path: &self.base_path,
            skip_keys: self.skip_core_keys,
            tracked_path: Rc::clone(&tracked_path),
            _marker: PhantomData,
        };
        serde::de::DeserializeSeed::deserialize(seed, deserializer).map_err(|err| {
            let msg = err.message();
            let raw_span = err.span().filter(|s| !s.is_empty() || s.start > 0);
            let tracked = tracked_path.borrow();
            let span = refine_deser_error_span(
                self.source,
                &self.base_path,
                &tracked,
                self.schema,
                self.skip_core_keys,
                raw_span.clone(),
                msg,
            )
            .unwrap_or_else(|| raw_span.unwrap_or_else(|| self.section_span()));
            let (line, col) = self.line_col(span.start);
            let help = suggest_from_serde_unknown_field(msg);
            self.error(
                span,
                format!(
                    "invalid configuration in {} at line {line}, column {col}: {msg}",
                    self.section_label()
                ),
                msg,
                help,
            )
        })
    }

    /// Construct a `miette`-rendered [`ConfigDiagnostic`] pointing at `span` in the original file.
    #[must_use]
    pub fn error(
        &self,
        span: Range<usize>,
        message: impl Into<String>,
        label: impl Into<String>,
        help: Option<String>,
    ) -> Box<ConfigDiagnostic> {
        make_diag(self.source_name, self.source, span, message, label, help)
    }
}

/// Callback invoked during TOML loading to validate an extension section or rule parameter table.
pub type ExtensionValidator =
    Arc<dyn Fn(&ExtensionValidationContext<'_>) -> Result<(), Box<ConfigDiagnostic>> + Send + Sync>;

/// Typed registration for an additive top-level `[<name>]` section in `boardproof.toml`.
#[derive(Clone)]
pub struct ExtensionSectionSpec {
    /// Top-level TOML section key (e.g. `"my_engine"`).
    pub name: String,
    /// Required JSON Schema (including nested definitions) synchronized with runtime validation.
    pub schema: RootSchema,
    /// Runtime validator executed during `boardproof.toml` loading with original file spans.
    pub validator: ExtensionValidator,
}

impl fmt::Debug for ExtensionSectionSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionSectionSpec")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl ExtensionSectionSpec {
    /// Create an extension section specification from an explicit JSON Schema and validator callback.
    pub fn new(
        name: impl Into<String>,
        schema: RootSchema,
        validator: ExtensionValidator,
    ) -> Result<Self, ConfigRegistryError> {
        let name = name.into();
        if !is_valid_section_name(&name) {
            return Err(ConfigRegistryError::InvalidSectionName(name));
        }
        if schema.schema.object.is_none() {
            return Err(ConfigRegistryError::NonObjectSchema(name));
        }
        Ok(Self {
            name,
            schema,
            validator,
        })
    }

    /// Create a synchronized extension section specification directly from a typed Rust struct `T`.
    ///
    /// Serde deserialization directly over the original `toml_edit` AST is authoritative for
    /// structural and type validation (supporting tagged enums, maps, nested arrays, and exact
    /// original file byte spans), while the Draft 2020-12 JSON Schema is generated from `T`.
    /// Prefer `#[serde(deny_unknown_fields)]` on `T` and perform cross-field/range checks inside
    /// `semantic_validator`.
    pub fn from_typed<T, F>(
        name: impl Into<String>,
        semantic_validator: F,
    ) -> Result<Self, ConfigRegistryError>
    where
        T: DeserializeOwned + JsonSchema + 'static,
        F: Fn(&T, &ExtensionValidationContext<'_>) -> Result<(), Box<ConfigDiagnostic>>
            + Send
            + Sync
            + 'static,
    {
        let name = name.into();
        let schema = root_schema_for::<T>();
        if schema.schema.object.is_none() {
            return Err(ConfigRegistryError::NonObjectSchema(name));
        }
        let validator: ExtensionValidator = Arc::new(move |ctx| {
            let typed: T = ctx.deserialize_typed()?;
            semantic_validator(&typed, ctx)
        });
        Self::new(name, schema, validator)
    }
}

/// Typed registration for additive per-rule parameters inside `[rules."<RULE_ID>"]`.
#[derive(Clone)]
pub struct RuleExtensionSpec {
    /// Canonical uppercase selectable Rule ID (e.g., `"EX-001"`).
    pub rule_id: String,
    /// Allowed extra parameter keys (excluding core-owned parameters for this rule).
    pub allowed_keys: Vec<String>,
    /// Required JSON Schema describing the extra parameters for this rule.
    pub schema: RootSchema,
    /// Runtime validator executed during `boardproof.toml` loading against the rule's extra keys.
    pub validator: ExtensionValidator,
}

impl fmt::Debug for RuleExtensionSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuleExtensionSpec")
            .field("rule_id", &self.rule_id)
            .field("allowed_keys", &self.allowed_keys)
            .finish_non_exhaustive()
    }
}

impl RuleExtensionSpec {
    /// Create a rule parameter extension specification with an explicit allowlist, schema, and validator.
    ///
    /// Enforces exact bidirectional agreement between `allowed_keys` and the object schema's
    /// declared `properties`, and rejects any key (in `allowed_keys`, `schema.properties`, or
    /// `schema.required`) that is empty, duplicated, or shadows a core parameter owned by `rule_id`
    /// (including `severity`, `enabled`, and rule-specific core thresholds such as `EE-002.max_vias`).
    pub fn new(
        rule_id: impl Into<String>,
        allowed_keys: Vec<String>,
        schema: RootSchema,
        validator: ExtensionValidator,
    ) -> Result<Self, ConfigRegistryError> {
        let spec = Self {
            rule_id: rule_id.into(),
            allowed_keys,
            schema,
            validator,
        };
        validate_rule_extension_spec(&spec)?;
        Ok(spec)
    }

    /// Create a synchronized per-rule parameter specification directly from a typed Rust struct `T`.
    ///
    /// `T` describes only the rule's additive extra parameters (do not include `severity`,
    /// `enabled`, or any core rule parameter). Allowed keys, authoritative Serde deserialization
    /// (with original file byte spans), and the JSON Schema merged into `[rules."<RULE_ID>"]`
    /// are all derived from `T`.
    pub fn from_typed<T, F>(
        rule_id: impl Into<String>,
        semantic_validator: F,
    ) -> Result<Self, ConfigRegistryError>
    where
        T: DeserializeOwned + JsonSchema + 'static,
        F: Fn(&T, &ExtensionValidationContext<'_>) -> Result<(), Box<ConfigDiagnostic>>
            + Send
            + Sync
            + 'static,
    {
        let rule_id = rule_id.into();
        let schema = root_schema_for::<T>();
        let Some(obj) = schema.schema.object.as_ref() else {
            return Err(ConfigRegistryError::NonObjectSchema(rule_id));
        };
        let allowed_keys: Vec<String> = obj.properties.keys().cloned().collect();
        let validator: ExtensionValidator = Arc::new(move |ctx| {
            let typed: T = ctx.deserialize_typed()?;
            semantic_validator(&typed, ctx)
        });
        Self::new(rule_id, allowed_keys, schema, validator)
    }
}

/// Deterministic configuration schema registry governing valid engines, selectable rules,
/// additive top-level sections, per-rule parameter extensions, and extra built-in fab profiles.
#[derive(Debug, Clone)]
pub struct ConfigSchemaRegistry {
    engine_ids: Vec<String>,
    selectable_rule_ids: Vec<String>,
    extension_sections: BTreeMap<String, ExtensionSectionSpec>,
    rule_extensions: BTreeMap<String, RuleExtensionSpec>,
    extra_fab_profiles: Vec<FabProfile>,
}

impl Default for ConfigSchemaRegistry {
    fn default() -> Self {
        Self::core()
    }
}

impl ConfigSchemaRegistry {
    /// Construct the default v1.0 core registry (4 core engines, 34 selectable core rules,
    /// zero extension sections, zero extra fab profiles).
    #[must_use]
    pub fn core() -> Self {
        Self {
            engine_ids: ALL_ENGINE_IDS.iter().map(|s| (*s).to_owned()).collect(),
            selectable_rule_ids: ALL_RULE_IDS.iter().map(|s| (*s).to_owned()).collect(),
            extension_sections: BTreeMap::new(),
            rule_extensions: BTreeMap::new(),
            extra_fab_profiles: Vec::new(),
        }
    }

    /// Construct a registry from an authoritative list of engine IDs and selectable rule IDs.
    pub fn from_identities(
        engine_ids: impl IntoIterator<Item = String>,
        selectable_rule_ids: impl IntoIterator<Item = String>,
    ) -> Result<Self, ConfigRegistryError> {
        let mut seen_engines = BTreeSet::new();
        let mut validated_engines = Vec::new();
        for id in engine_ids {
            if is_reserved_engine_id(&id) {
                return Err(ConfigRegistryError::ReservedEngineId(id));
            }
            if !is_valid_engine_id(&id) {
                return Err(ConfigRegistryError::InvalidEngineId(id));
            }
            if !seen_engines.insert(id.clone()) {
                return Err(ConfigRegistryError::DuplicateEngineId(id));
            }
            validated_engines.push(id);
        }

        let mut seen_rules = BTreeSet::new();
        let mut validated_rules = Vec::new();
        for id in selectable_rule_ids {
            if !is_valid_rule_id(&id) {
                return Err(ConfigRegistryError::InvalidRuleId(id));
            }
            if !seen_rules.insert(id.clone()) {
                return Err(ConfigRegistryError::DuplicateRuleId(id));
            }
            validated_rules.push(id);
        }

        Ok(Self {
            engine_ids: validated_engines,
            selectable_rule_ids: validated_rules,
            extension_sections: BTreeMap::new(),
            rule_extensions: BTreeMap::new(),
            extra_fab_profiles: Vec::new(),
        })
    }

    /// Register an additional top-level `boardproof.toml` extension section.
    pub fn register_extension_section(
        &mut self,
        spec: ExtensionSectionSpec,
    ) -> Result<(), ConfigRegistryError> {
        if !is_valid_section_name(&spec.name) {
            return Err(ConfigRegistryError::InvalidSectionName(spec.name));
        }
        if CORE_TOP_LEVEL_KEYS.contains(&spec.name.as_str())
            || self.extension_sections.contains_key(&spec.name)
        {
            return Err(ConfigRegistryError::DuplicateSectionName(spec.name));
        }
        if spec.schema.schema.object.is_none() {
            return Err(ConfigRegistryError::NonObjectSchema(spec.name));
        }
        let prefix = section_schema_prefix(&spec.name);
        self.check_schema_definition_collisions(&prefix, &spec.schema)?;
        self.extension_sections.insert(spec.name.clone(), spec);
        Ok(())
    }

    /// Register typed extra parameters for a selectable rule ID.
    pub fn register_rule_extension(
        &mut self,
        spec: RuleExtensionSpec,
    ) -> Result<(), ConfigRegistryError> {
        validate_rule_extension_spec(&spec)?;
        if !self
            .selectable_rule_ids
            .iter()
            .any(|id| id == &spec.rule_id)
        {
            return Err(ConfigRegistryError::UnregisteredRuleExtension(spec.rule_id));
        }
        if self.rule_extensions.contains_key(&spec.rule_id) {
            return Err(ConfigRegistryError::DuplicateRuleExtension(spec.rule_id));
        }
        let prefix = rule_schema_prefix(&spec.rule_id);
        self.check_schema_definition_collisions(&prefix, &spec.schema)?;
        self.rule_extensions.insert(spec.rule_id.clone(), spec);
        Ok(())
    }

    fn check_schema_definition_collisions(
        &self,
        new_prefix: &str,
        new_schema: &RootSchema,
    ) -> Result<(), ConfigRegistryError> {
        if new_schema.definitions.is_empty() {
            return Ok(());
        }
        let mut existing = BTreeSet::new();
        for (sec_name, sec_spec) in &self.extension_sections {
            let p = section_schema_prefix(sec_name);
            for def_name in sec_spec.schema.definitions.keys() {
                existing.insert(format!("{p}__{def_name}"));
            }
        }
        for (rule_id, rule_spec) in &self.rule_extensions {
            let p = rule_schema_prefix(rule_id);
            for def_name in rule_spec.schema.definitions.keys() {
                existing.insert(format!("{p}__{def_name}"));
            }
        }
        for def_name in new_schema.definitions.keys() {
            let candidate = format!("{new_prefix}__{def_name}");
            if existing.contains(&candidate) {
                return Err(ConfigRegistryError::DuplicateSchemaDefinition { name: candidate });
            }
        }
        Ok(())
    }

    /// Register an additional built-in fabricator capability profile.
    pub fn register_fab_profile(
        &mut self,
        mut profile: FabProfile,
    ) -> Result<(), ConfigRegistryError> {
        if !is_valid_fab_profile_id(&profile.id) {
            return Err(ConfigRegistryError::InvalidFabProfile {
                id: profile.id,
                reason:
                    "profile ID must be non-empty without whitespace, control characters, or commas"
                        .to_owned(),
            });
        }
        if BUILTIN_FAB_PROFILE_IDS.contains(&profile.id.as_str())
            || self.extra_fab_profiles.iter().any(|p| p.id == profile.id)
        {
            return Err(ConfigRegistryError::DuplicateFabProfile(profile.id));
        }
        if profile.applicable_layers.is_empty() || profile.applicable_layers.contains(&0) {
            return Err(ConfigRegistryError::InvalidFabProfile {
                id: profile.id,
                reason: "applicable_layers must contain positive copper layer counts".to_owned(),
            });
        }
        if let Some(field) = profile.inverted_recommendation() {
            return Err(ConfigRegistryError::InvalidFabProfile {
                id: profile.id,
                reason: format!("recommended_{field}_mm must be >= min_{field}_mm"),
            });
        }
        profile.builtin = true;
        self.extra_fab_profiles.push(profile);
        self.extra_fab_profiles.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(())
    }

    /// Valid registered engine identifiers.
    #[must_use]
    pub fn engine_ids(&self) -> &[String] {
        &self.engine_ids
    }

    /// Valid selectable (configurable and waivable) Rule IDs.
    #[must_use]
    pub fn selectable_rule_ids(&self) -> &[String] {
        &self.selectable_rule_ids
    }

    /// Registered additive top-level extension sections.
    #[must_use]
    pub fn extension_sections(&self) -> &BTreeMap<String, ExtensionSectionSpec> {
        &self.extension_sections
    }

    /// Registered per-rule parameter extensions.
    #[must_use]
    pub fn rule_extensions(&self) -> &BTreeMap<String, RuleExtensionSpec> {
        &self.rule_extensions
    }

    /// Extra built-in fabricator profiles registered beyond the core 6 profiles.
    #[must_use]
    pub fn extra_fab_profiles(&self) -> &[FabProfile] {
        &self.extra_fab_profiles
    }

    /// All built-in fabricator profiles (core built-ins followed by registered extras in sorted order).
    #[must_use]
    pub fn all_builtin_fab_profiles(&self) -> Vec<FabProfile> {
        let mut profiles = builtin_fab_profiles();
        profiles.extend(self.extra_fab_profiles.iter().cloned());
        profiles
    }

    /// All built-in fabricator profile IDs (core + registered extras).
    #[must_use]
    pub fn all_builtin_fab_profile_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = BUILTIN_FAB_PROFILE_IDS
            .iter()
            .map(|id| (*id).to_owned())
            .collect();
        ids.extend(self.extra_fab_profiles.iter().map(|p| p.id.clone()));
        ids
    }

    /// Look up a built-in fabricator profile across core built-ins and registered extras.
    #[must_use]
    pub fn find_builtin_fab_profile(&self, id: &str) -> Option<FabProfile> {
        crate::profiles::find_builtin_profile(id)
            .or_else(|| self.extra_fab_profiles.iter().find(|p| p.id == id).cloned())
    }

    /// Returns `true` if `id` is a core or registered built-in fabricator profile ID.
    #[must_use]
    pub fn is_builtin_fab_profile(&self, id: &str) -> bool {
        BUILTIN_FAB_PROFILE_IDS.contains(&id) || self.extra_fab_profiles.iter().any(|p| p.id == id)
    }

    /// Returns `true` if `id` is a valid selectable rule ID in this registry.
    #[must_use]
    pub fn has_selectable_rule(&self, id: &str) -> bool {
        self.selectable_rule_ids.iter().any(|r| r == id)
    }

    /// Returns `true` if `id` is a valid engine ID in this registry.
    #[must_use]
    pub fn has_engine(&self, id: &str) -> bool {
        self.engine_ids.iter().any(|e| e == id)
    }

    /// Returns `true` if this registry has any registered extension sections or rule extensions.
    #[must_use]
    pub fn has_config_extensions(&self) -> bool {
        !self.extension_sections.is_empty() || !self.rule_extensions.is_empty()
    }
}

fn validate_rule_extension_spec(spec: &RuleExtensionSpec) -> Result<(), ConfigRegistryError> {
    if !is_valid_rule_id(&spec.rule_id) {
        return Err(ConfigRegistryError::InvalidRuleId(spec.rule_id.clone()));
    }
    let Some(obj) = spec.schema.schema.object.as_ref() else {
        return Err(ConfigRegistryError::NonObjectSchema(spec.rule_id.clone()));
    };
    let core_keys = core_allowed_keys_for_rule(&spec.rule_id);

    // Reject core/reserved keys anywhere in the supplied schema properties or required list
    // independently of `allowed_keys` so explicit schema registration can never shadow core params.
    for key in obj.properties.keys().chain(obj.required.iter()) {
        if key.is_empty()
            || RESERVED_RULE_EXTENSION_KEYS.contains(&key.as_str())
            || core_keys.contains(&key.as_str())
        {
            return Err(ConfigRegistryError::ReservedRuleExtensionKey {
                rule_id: spec.rule_id.clone(),
                key: key.clone(),
            });
        }
    }

    let mut allowed_set = BTreeSet::new();
    for key in &spec.allowed_keys {
        if key.is_empty()
            || RESERVED_RULE_EXTENSION_KEYS.contains(&key.as_str())
            || core_keys.contains(&key.as_str())
            || !allowed_set.insert(key.clone())
        {
            return Err(ConfigRegistryError::ReservedRuleExtensionKey {
                rule_id: spec.rule_id.clone(),
                key: key.clone(),
            });
        }
    }

    let schema_set: BTreeSet<String> = obj.properties.keys().cloned().collect();
    if allowed_set != schema_set || obj.required.iter().any(|req| !allowed_set.contains(req)) {
        return Err(ConfigRegistryError::RuleExtensionSchemaKeyMismatch {
            rule_id: spec.rule_id.clone(),
            allowed_keys: allowed_set.into_iter().collect(),
            schema_keys: schema_set.into_iter().collect(),
        });
    }

    Ok(())
}

/// Length-prefixed injective namespace prefix for a top-level extension section.
///
/// Encoding `<len>_<name>` guarantees that distinct `(section, definition)` pairs such as
/// `("a", "b__Limits")` -> `ext_1_a__b__Limits` and `("a__b", "Limits")` -> `ext_4_a__b__Limits`
/// can never produce the same definition key.
pub(crate) fn section_schema_prefix(section: &str) -> String {
    format!("ext_{}_{section}", section.len())
}

/// Length-prefixed injective namespace prefix for a rule parameter extension.
pub(crate) fn rule_schema_prefix(rule_id: &str) -> String {
    format!("rule_{}_{}", rule_id.len(), rule_id.replace('-', "_"))
}

pub(crate) fn root_schema_for<T: JsonSchema>() -> RootSchema {
    let mut settings = SchemaSettings::draft2019_09();
    settings.meta_schema = Some("https://json-schema.org/draft/2020-12/schema".to_owned());
    let mut schema = settings.into_generator().into_root_schema_for::<T>();
    normalize_draft2020_12_root_schema(&mut schema);
    schema
}

/// Convert Draft 2019-09 tuple-array constructs emitted by `schemars 0.8` (array-valued `items`
/// and `additionalItems`) into strict Draft 2020-12 (`prefixItems` + `items`) so the exported
/// schema passes full Draft 2020-12 meta-schema validation. Core schemas without tuple arrays
/// are left completely untouched for byte-identical compatibility.
pub(crate) fn normalize_draft2020_12_root_schema(root: &mut RootSchema) {
    normalize_draft2020_12_schema_object(&mut root.schema);
    for def_schema in root.definitions.values_mut() {
        normalize_draft2020_12_schema(def_schema);
    }
}

fn normalize_draft2020_12_schema(schema: &mut Schema) {
    if let Schema::Object(obj) = schema {
        normalize_draft2020_12_schema_object(obj);
    }
}

fn normalize_draft2020_12_schema_object(obj: &mut SchemaObject) {
    if let Some(sub) = obj.subschemas.as_deref_mut() {
        for list in [
            sub.all_of.as_mut(),
            sub.any_of.as_mut(),
            sub.one_of.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            for item in list {
                normalize_draft2020_12_schema(item);
            }
        }
        for single in [
            sub.not.as_deref_mut(),
            sub.if_schema.as_deref_mut(),
            sub.then_schema.as_deref_mut(),
            sub.else_schema.as_deref_mut(),
        ]
        .into_iter()
        .flatten()
        {
            normalize_draft2020_12_schema(single);
        }
    }
    if let Some(object) = obj.object.as_deref_mut() {
        for prop in object.properties.values_mut() {
            normalize_draft2020_12_schema(prop);
        }
        for prop in object.pattern_properties.values_mut() {
            normalize_draft2020_12_schema(prop);
        }
        if let Some(additional) = object.additional_properties.as_deref_mut() {
            normalize_draft2020_12_schema(additional);
        }
        if let Some(names) = object.property_names.as_deref_mut() {
            normalize_draft2020_12_schema(names);
        }
    }
    if let Some(arr) = obj.array.as_deref_mut() {
        if let Some(items) = arr.items.as_mut() {
            match items {
                SingleOrVec::Single(single) => normalize_draft2020_12_schema(single),
                SingleOrVec::Vec(list) => {
                    for item in list {
                        normalize_draft2020_12_schema(item);
                    }
                }
            }
        }
        if let Some(additional) = arr.additional_items.as_deref_mut() {
            normalize_draft2020_12_schema(additional);
        }
        if let Some(contains) = arr.contains.as_deref_mut() {
            normalize_draft2020_12_schema(contains);
        }

        // Convert Draft 2019-09 tuple `items: [...]` -> Draft 2020-12 `prefixItems: [...]`,
        // migrating any accompanying `additionalItems` to `items`.
        let is_tuple = matches!(arr.items, Some(SingleOrVec::Vec(_)));
        if is_tuple {
            if let Some(SingleOrVec::Vec(tuple_items)) = arr.items.take() {
                if let Ok(prefix_val) = serde_json::to_value(tuple_items) {
                    obj.extensions.insert("prefixItems".to_owned(), prefix_val);
                }
            }
            if let Some(extra) = arr.additional_items.take() {
                arr.items = Some(SingleOrVec::Single(extra));
            }
        } else if let Some(extra) = arr.additional_items.take() {
            if obj.extensions.contains_key("prefixItems") && arr.items.is_none() {
                arr.items = Some(SingleOrVec::Single(extra));
            }
        }
    }
    for val in obj.extensions.values_mut() {
        normalize_draft2020_12_json_value(val);
    }
}

fn normalize_draft2020_12_json_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                normalize_draft2020_12_json_value(item);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values_mut() {
                normalize_draft2020_12_json_value(v);
            }
            let has_array_items = map.get("items").is_some_and(serde_json::Value::is_array);
            if has_array_items {
                if let Some(items_arr) = map.remove("items") {
                    map.insert("prefixItems".to_owned(), items_arr);
                }
                if let Some(extra) = map.remove("additionalItems") {
                    map.insert("items".to_owned(), extra);
                }
            } else if let Some(extra) = map.remove("additionalItems") {
                if map.contains_key("prefixItems") && !map.contains_key("items") {
                    map.insert("items".to_owned(), extra);
                }
            }
        }
        _ => {}
    }
}

fn escape_json_pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn unescape_json_pointer_segment(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

/// Namespace every definition in `source` with injective `prefix` and rewrite all local
/// `#/definitions/...` references across `source.schema` and its definitions so independently
/// authored extension types can never collide in the merged root schema.
pub(crate) fn merge_namespaced_schema(
    root: &mut RootSchema,
    prefix: &str,
    source: &RootSchema,
) -> SchemaObject {
    let mut mapping = BTreeMap::new();
    for def_name in source.definitions.keys() {
        let mut candidate = format!("{prefix}__{def_name}");
        // Defense-in-depth: never silently overwrite an existing definition in `root.definitions`.
        if root.definitions.contains_key(&candidate) {
            let mut suffix = 2usize;
            while root
                .definitions
                .contains_key(&format!("{candidate}__{suffix}"))
            {
                suffix += 1;
            }
            candidate = format!("{candidate}__{suffix}");
        }
        mapping.insert(def_name.clone(), candidate);
    }

    for (def_name, def_schema) in &source.definitions {
        let mut cloned = def_schema.clone();
        rewrite_schema_refs(&mut cloned, &mapping);
        normalize_draft2020_12_schema(&mut cloned);
        let namespaced = mapping[def_name].clone();
        debug_assert!(
            !root.definitions.contains_key(&namespaced),
            "namespaced definition collision for {namespaced}"
        );
        root.definitions.insert(namespaced, cloned);
    }

    let mut schema_obj = source.schema.clone();
    rewrite_schema_object_refs(&mut schema_obj, &mapping);
    normalize_draft2020_12_schema_object(&mut schema_obj);
    schema_obj
}

fn rewrite_schema_refs(schema: &mut Schema, mapping: &BTreeMap<String, String>) {
    if let Schema::Object(obj) = schema {
        rewrite_schema_object_refs(obj, mapping);
    }
}

fn rewrite_ref_string(reference: &mut String, mapping: &BTreeMap<String, String>) {
    if let Some(raw_name) = reference.strip_prefix("#/definitions/") {
        let decoded = unescape_json_pointer_segment(raw_name);
        if let Some(namespaced) = mapping.get(&decoded) {
            *reference = format!("#/definitions/{}", escape_json_pointer_segment(namespaced));
        }
    }
}

fn rewrite_json_value_refs(value: &mut serde_json::Value, mapping: &BTreeMap<String, String>) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                rewrite_json_value_refs(item, mapping);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::String(ref_str)) = map.get_mut("$ref") {
                rewrite_ref_string(ref_str, mapping);
            }
            for v in map.values_mut() {
                rewrite_json_value_refs(v, mapping);
            }
        }
        _ => {}
    }
}

fn rewrite_schema_object_refs(obj: &mut SchemaObject, mapping: &BTreeMap<String, String>) {
    if let Some(reference) = obj.reference.as_mut() {
        rewrite_ref_string(reference, mapping);
    }
    if let Some(sub) = obj.subschemas.as_deref_mut() {
        for list in [
            sub.all_of.as_mut(),
            sub.any_of.as_mut(),
            sub.one_of.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            for item in list {
                rewrite_schema_refs(item, mapping);
            }
        }
        for single in [
            sub.not.as_deref_mut(),
            sub.if_schema.as_deref_mut(),
            sub.then_schema.as_deref_mut(),
            sub.else_schema.as_deref_mut(),
        ]
        .into_iter()
        .flatten()
        {
            rewrite_schema_refs(single, mapping);
        }
    }
    if let Some(arr) = obj.array.as_deref_mut() {
        if let Some(items) = arr.items.as_mut() {
            match items {
                SingleOrVec::Single(single) => rewrite_schema_refs(single, mapping),
                SingleOrVec::Vec(list) => {
                    for item in list {
                        rewrite_schema_refs(item, mapping);
                    }
                }
            }
        }
        if let Some(additional) = arr.additional_items.as_deref_mut() {
            rewrite_schema_refs(additional, mapping);
        }
        if let Some(contains) = arr.contains.as_deref_mut() {
            rewrite_schema_refs(contains, mapping);
        }
    }
    if let Some(object) = obj.object.as_deref_mut() {
        for prop in object.properties.values_mut() {
            rewrite_schema_refs(prop, mapping);
        }
        for prop in object.pattern_properties.values_mut() {
            rewrite_schema_refs(prop, mapping);
        }
        if let Some(additional) = object.additional_properties.as_deref_mut() {
            rewrite_schema_refs(additional, mapping);
        }
        if let Some(names) = object.property_names.as_deref_mut() {
            rewrite_schema_refs(names, mapping);
        }
    }
    for val in obj.extensions.values_mut() {
        rewrite_json_value_refs(val, mapping);
    }
}

pub(crate) fn merge_rule_extension_schema(
    root: &mut RootSchema,
    spec: &RuleExtensionSpec,
) -> Schema {
    let prefix = rule_schema_prefix(&spec.rule_id);
    let ext_schema = merge_namespaced_schema(root, &prefix, &spec.schema);

    let mut obj = ObjectValidation::default();

    // Preserve all core parameters owned by this rule (severity, enabled, and rule-specific limits).
    let core_rule_schema = root_schema_for::<RuleOverrideConfig>();
    for (def_name, def_schema) in core_rule_schema.definitions {
        root.definitions.entry(def_name).or_insert(def_schema);
    }
    let severity_schema = root_schema_for::<RuleSeveritySetting>();
    for (def_name, def_schema) in severity_schema.definitions {
        root.definitions.entry(def_name).or_insert(def_schema);
    }
    if let Some(core_obj) = core_rule_schema.schema.object.as_ref() {
        for &core_key in core_allowed_keys_for_rule(&spec.rule_id) {
            if let Some(prop_schema) = core_obj.properties.get(core_key) {
                obj.properties
                    .insert(core_key.to_owned(), prop_schema.clone());
            }
        }
    }

    if let Some(ext_obj) = &ext_schema.object {
        for (prop, prop_schema) in &ext_obj.properties {
            // Never overwrite an existing core property or merge an undeclared key.
            if spec.allowed_keys.iter().any(|k| k == prop) && !obj.properties.contains_key(prop) {
                obj.properties.insert(prop.clone(), prop_schema.clone());
            }
        }
        for req in &ext_obj.required {
            if spec.allowed_keys.iter().any(|k| k == req) {
                obj.required.insert(req.clone());
            }
        }
    }
    obj.additional_properties = Some(Box::new(Schema::Bool(false)));

    Schema::Object(SchemaObject {
        instance_type: Some(InstanceType::Object.into()),
        object: Some(Box::new(obj)),
        ..Default::default()
    })
}

// ── Span-preserving `toml_edit` deserialization seeds & tagged-enum span refinement ─────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum OwnedPathStep {
    Key(String),
    Index(usize),
}

struct PathDeserializeSeed<'a, T> {
    path: &'a [&'a str],
    skip_keys: &'static [&'static str],
    tracked_path: Rc<RefCell<Vec<OwnedPathStep>>>,
    _marker: PhantomData<T>,
}

impl<'de, T: DeserializeOwned> de::DeserializeSeed<'de> for PathDeserializeSeed<'_, T> {
    type Value = T;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        if let Some((&target, rest)) = self.path.split_first() {
            deserializer.deserialize_map(NavigateMapVisitor::<T> {
                target,
                rest,
                skip_keys: self.skip_keys,
                tracked_path: self.tracked_path,
                _marker: PhantomData,
            })
        } else if self.skip_keys.is_empty() {
            T::deserialize(TrackingDeserializer {
                inner: deserializer,
                path: self.tracked_path,
            })
        } else {
            deserializer.deserialize_map(FilteredMapBridge::<T> {
                skip_keys: self.skip_keys,
                tracked_path: self.tracked_path,
                _marker: PhantomData,
            })
        }
    }
}

struct NavigateMapVisitor<'a, T> {
    target: &'a str,
    rest: &'a [&'a str],
    skip_keys: &'static [&'static str],
    tracked_path: Rc<RefCell<Vec<OwnedPathStep>>>,
    _marker: PhantomData<T>,
}

impl<'de, T: DeserializeOwned> Visitor<'de> for NavigateMapVisitor<'_, T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "a TOML table containing `{}`", self.target)
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut found = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == self.target {
                let value = map.next_value_seed(PathDeserializeSeed::<T> {
                    path: self.rest,
                    skip_keys: self.skip_keys,
                    tracked_path: Rc::clone(&self.tracked_path),
                    _marker: PhantomData,
                })?;
                found = Some(value);
            } else {
                let _ = map.next_value::<de::IgnoredAny>()?;
            }
        }
        found.ok_or_else(|| de::Error::custom(format!("missing section `{}`", self.target)))
    }
}

struct FilteredMapBridge<T> {
    skip_keys: &'static [&'static str],
    tracked_path: Rc<RefCell<Vec<OwnedPathStep>>>,
    _marker: PhantomData<T>,
}

impl<'de, T: DeserializeOwned> Visitor<'de> for FilteredMapBridge<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a TOML table of rule extension parameters")
    }

    fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let filtered = SkippingMapAccess {
            inner: map,
            skip_keys: self.skip_keys,
        };
        let tracked = TrackingMapAccess {
            inner: filtered,
            path: self.tracked_path,
            last_key: None,
        };
        T::deserialize(de::value::MapAccessDeserializer::new(tracked))
    }
}

struct SkippingMapAccess<A> {
    inner: A,
    skip_keys: &'static [&'static str],
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for SkippingMapAccess<A> {
    type Error = A::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: de::DeserializeSeed<'de>,
    {
        loop {
            let Some(key) = self.inner.next_key::<String>()? else {
                return Ok(None);
            };
            if self.skip_keys.contains(&key.as_str()) {
                let _ = self.inner.next_value::<de::IgnoredAny>()?;
                continue;
            }
            return seed
                .deserialize(de::value::StringDeserializer::<Self::Error>::new(key))
                .map(Some);
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: de::DeserializeSeed<'de>,
    {
        self.inner.next_value_seed(seed)
    }
}

struct TrackingDeserializer<D> {
    inner: D,
    path: Rc<RefCell<Vec<OwnedPathStep>>>,
}

impl<'de, D: de::Deserializer<'de>> de::Deserializer<'de> for TrackingDeserializer<D> {
    type Error = D::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_any(TrackingVisitor {
            inner: visitor,
            path: self.path,
            expected_tuple_len: None,
        })
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_bool(visitor)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_i8(visitor)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_i16(visitor)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_i32(visitor)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_i64(visitor)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_u8(visitor)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_u16(visitor)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_u32(visitor)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_u64(visitor)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_f32(visitor)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_f64(visitor)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_char(visitor)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_str(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_string(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_bytes(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_byte_buf(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_option(TrackingVisitor {
            inner: visitor,
            path: self.path,
            expected_tuple_len: None,
        })
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_unit(visitor)
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_unit_struct(name, visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_newtype_struct(
            name,
            TrackingVisitor {
                inner: visitor,
                path: self.path,
                expected_tuple_len: None,
            },
        )
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_seq(TrackingVisitor {
            inner: visitor,
            path: self.path,
            expected_tuple_len: None,
        })
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_tuple(
            len,
            TrackingVisitor {
                inner: visitor,
                path: self.path,
                expected_tuple_len: Some(len),
            },
        )
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_tuple_struct(
            name,
            len,
            TrackingVisitor {
                inner: visitor,
                path: self.path,
                expected_tuple_len: Some(len),
            },
        )
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_map(TrackingVisitor {
            inner: visitor,
            path: self.path,
            expected_tuple_len: None,
        })
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_struct(
            name,
            fields,
            TrackingVisitor {
                inner: visitor,
                path: self.path,
                expected_tuple_len: None,
            },
        )
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_identifier(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_ignored_any(visitor)
    }
}

struct TrackingVisitor<V> {
    inner: V,
    path: Rc<RefCell<Vec<OwnedPathStep>>>,
    expected_tuple_len: Option<usize>,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for TrackingVisitor<V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.expecting(formatter)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        self.inner.visit_bool(v)
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        self.inner.visit_i64(v)
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        self.inner.visit_u64(v)
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        self.inner.visit_f64(v)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        self.inner.visit_str(v)
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        self.inner.visit_string(v)
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        self.inner.visit_none()
    }

    fn visit_some<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        self.inner.visit_some(TrackingDeserializer {
            inner: deserializer,
            path: self.path,
        })
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.inner.visit_unit()
    }

    fn visit_newtype_struct<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        self.inner.visit_newtype_struct(TrackingDeserializer {
            inner: deserializer,
            path: self.path,
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        let mut tracked = TrackingSeqAccess {
            inner: seq,
            path: self.path,
            index: 0,
        };
        let value = self.inner.visit_seq(&mut tracked)?;
        if let Some(expected_len) = self.expected_tuple_len {
            if tracked.inner.next_element::<de::IgnoredAny>()?.is_some() {
                let msg = format!("a tuple of length {expected_len}");
                return Err(de::Error::invalid_length(expected_len + 1, &msg.as_str()));
            }
        }
        Ok(value)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        self.inner.visit_map(TrackingMapAccess {
            inner: map,
            path: self.path,
            last_key: None,
        })
    }
}

struct TrackingSeed<S> {
    inner: S,
    path: Rc<RefCell<Vec<OwnedPathStep>>>,
}

impl<'de, S: de::DeserializeSeed<'de>> de::DeserializeSeed<'de> for TrackingSeed<S> {
    type Value = S::Value;

    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        self.inner.deserialize(TrackingDeserializer {
            inner: deserializer,
            path: self.path,
        })
    }
}

struct TrackingSeqAccess<A> {
    inner: A,
    path: Rc<RefCell<Vec<OwnedPathStep>>>,
    index: usize,
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for TrackingSeqAccess<A> {
    type Error = A::Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: de::DeserializeSeed<'de>,
    {
        let idx = self.index;
        self.path.borrow_mut().push(OwnedPathStep::Index(idx));
        let res = self.inner.next_element_seed(TrackingSeed {
            inner: seed,
            path: Rc::clone(&self.path),
        });
        match res {
            Ok(Some(v)) => {
                self.path.borrow_mut().pop();
                self.index += 1;
                Ok(Some(v))
            }
            Ok(None) => {
                self.path.borrow_mut().pop();
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }
}

struct CaptureKeySeed<K> {
    inner: K,
    captured: Rc<RefCell<Option<String>>>,
}

impl<'de, K: de::DeserializeSeed<'de>> de::DeserializeSeed<'de> for CaptureKeySeed<K> {
    type Value = K::Value;

    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        let key = String::deserialize(deserializer)?;
        *self.captured.borrow_mut() = Some(key.clone());
        self.inner
            .deserialize(de::value::StringDeserializer::<D::Error>::new(key))
    }
}

struct TrackingMapAccess<A> {
    inner: A,
    path: Rc<RefCell<Vec<OwnedPathStep>>>,
    last_key: Option<String>,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for TrackingMapAccess<A> {
    type Error = A::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: de::DeserializeSeed<'de>,
    {
        let captured = Rc::new(RefCell::new(None));
        let res = self.inner.next_key_seed(CaptureKeySeed {
            inner: seed,
            captured: Rc::clone(&captured),
        })?;
        self.last_key = captured.borrow_mut().take();
        Ok(res)
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: de::DeserializeSeed<'de>,
    {
        let pushed = if let Some(key) = self.last_key.take() {
            self.path.borrow_mut().push(OwnedPathStep::Key(key));
            true
        } else {
            false
        };
        let res = self.inner.next_value_seed(TrackingSeed {
            inner: seed,
            path: Rc::clone(&self.path),
        });
        if res.is_ok() && pushed {
            self.path.borrow_mut().pop();
        }
        res
    }
}

fn lookup_toml_item<'a>(
    source: &'a ConfigSource<'a>,
    base_path: &[&str],
    steps: &[OwnedPathStep],
) -> Option<&'a toml_edit::Item> {
    let mut current = source.0.as_item();
    for &seg in base_path {
        current = current.get(seg)?;
    }
    for step in steps {
        current = match step {
            OwnedPathStep::Key(k) => current.get(k.as_str())?,
            OwnedPathStep::Index(i) => current.get(*i)?,
        };
    }
    Some(current)
}

fn locate_owned_path_span(
    source: &ConfigSource<'_>,
    base_path: &[&str],
    steps: &[OwnedPathStep],
    want_value: bool,
) -> Option<Range<usize>> {
    let mut current = source.0.as_item();
    for &seg in base_path {
        current = current.get(seg)?;
    }
    let Some((last, prefix)) = steps.split_last() else {
        return current.span();
    };
    for step in prefix {
        current = match step {
            OwnedPathStep::Key(k) => current.get(k.as_str())?,
            OwnedPathStep::Index(i) => current.get(*i)?,
        };
    }
    match last {
        OwnedPathStep::Key(k) => current
            .as_table_like()
            .and_then(|tbl| tbl.get_key_value(k.as_str()))
            .and_then(|(key, val)| if want_value { val.span() } else { key.span() }),
        OwnedPathStep::Index(i) => current.get(*i).and_then(toml_edit::Item::span),
    }
}

fn refine_deser_error_span(
    source: &ConfigSource<'_>,
    base_path: &[&str],
    tracked: &[OwnedPathStep],
    root_schema: Option<&RootSchema>,
    skip_core_keys: &'static [&'static str],
    raw_span: Option<Range<usize>>,
    msg: &str,
) -> Option<Range<usize>> {
    let item = lookup_toml_item(source, base_path, tracked)?;
    let table_like = item.as_table_like()?;

    // Only refine when Serde failed at an enclosing table (for example, buffered internally tagged
    // enum deserialization) rather than already pointing at a concrete leaf entry inside the table.
    let mut already_on_leaf = false;
    if let Some(ref sp) = raw_span {
        for (k, v) in table_like.iter() {
            if let Some(val_span) = v.span() {
                if v.as_table_like().is_none()
                    && sp.start >= val_span.start
                    && sp.end <= val_span.end
                {
                    already_on_leaf = true;
                    break;
                }
            }
            if let Some((key_repr, _)) = table_like.get_key_value(k) {
                if let Some(key_span) = key_repr.span() {
                    if sp.start >= key_span.start && sp.end <= key_span.end {
                        already_on_leaf = true;
                        break;
                    }
                }
            }
        }
    }
    if already_on_leaf {
        return raw_span;
    }

    // 1. Unknown field inside buffered table: locate exact key span.
    if let Some(rest) = msg.strip_prefix("unknown field `") {
        if let Some((unknown_key, _)) = rest.split_once('`') {
            let mut full = tracked.to_vec();
            full.push(OwnedPathStep::Key(unknown_key.to_owned()));
            if let Some(span) = locate_owned_path_span(source, base_path, &full, false) {
                return Some(span);
            }
        }
    }

    // 2. Unknown variant inside buffered tagged enum: locate the tag field value span.
    if let Some(rest) = msg.strip_prefix("unknown variant `") {
        if let Some((variant_name, _)) = rest.split_once('`') {
            for (k, v) in table_like.iter() {
                if v.as_str() == Some(variant_name) {
                    let mut full = tracked.to_vec();
                    full.push(OwnedPathStep::Key(k.to_owned()));
                    if let Some(span) = locate_owned_path_span(source, base_path, &full, true) {
                        return Some(span);
                    }
                }
            }
        }
    }

    // 3. Schema-guided leaf mismatch inside buffered table (handles internally tagged enums,
    //    nested structs, tuples, and arrays while keeping Serde authoritative for validity).
    if let Some(schema) = root_schema {
        if let Some(sub) = navigate_schema_object(schema, &schema.schema, tracked) {
            let root_skip = if tracked.is_empty() {
                skip_core_keys
            } else {
                &[]
            };
            if let Some((rel_steps, want_value)) =
                find_first_schema_mismatch(schema, sub, item, root_skip)
            {
                if !rel_steps.is_empty() {
                    let mut full = tracked.to_vec();
                    full.extend(rel_steps);
                    if let Some(span) = locate_owned_path_span(source, base_path, &full, want_value)
                    {
                        return Some(span);
                    }
                }
            }
        }
    }

    // 4. Fallback: if the error mentions a specific string literal (`string "<lit>"`), locate a
    //    unique matching string value in the enclosing table.
    if let Some(after) = msg.split("string \"").nth(1) {
        if let Some((lit, _)) = after.split_once('"') {
            let mut matches = Vec::new();
            for (k, v) in table_like.iter() {
                if v.as_str() == Some(lit) {
                    matches.push(k.to_owned());
                }
            }
            if matches.len() == 1 {
                let mut full = tracked.to_vec();
                full.push(OwnedPathStep::Key(matches.remove(0)));
                if let Some(span) = locate_owned_path_span(source, base_path, &full, true) {
                    return Some(span);
                }
            }
        }
    }

    None
}

fn resolve_schema_ref<'a>(root: &'a RootSchema, obj: &'a SchemaObject) -> Option<&'a SchemaObject> {
    let mut current = obj;
    for _ in 0..16 {
        let Some(reference) = current.reference.as_deref() else {
            return Some(current);
        };
        let raw_name = reference.strip_prefix("#/definitions/")?;
        let decoded = unescape_json_pointer_segment(raw_name);
        match root.definitions.get(&decoded)? {
            Schema::Object(next) => current = next,
            Schema::Bool(_) => return None,
        }
    }
    None
}

fn navigate_schema_object<'a>(
    root: &'a RootSchema,
    start: &'a SchemaObject,
    steps: &[OwnedPathStep],
) -> Option<&'a SchemaObject> {
    let mut current = resolve_schema_ref(root, start)?;
    for step in steps {
        current = resolve_schema_ref(root, current)?;
        // Unwrap `Option<T>` encoded as `anyOf: [T, null]` or `oneOf: [T, null]` or `allOf: [T]`.
        if current.object.is_none() && current.array.is_none() {
            if let Some(sub) = current.subschemas.as_deref() {
                let mut candidate = None;
                for list in [
                    sub.all_of.as_ref(),
                    sub.any_of.as_ref(),
                    sub.one_of.as_ref(),
                ]
                .into_iter()
                .flatten()
                {
                    for branch in list {
                        if let Schema::Object(bobj) = branch {
                            if let Some(resolved) = resolve_schema_ref(root, bobj) {
                                let is_null = matches!(
                                    resolved.instance_type,
                                    Some(SingleOrVec::Single(ref t)) if **t == InstanceType::Null
                                );
                                if !is_null {
                                    candidate = Some(resolved);
                                    break;
                                }
                            }
                        }
                    }
                    if candidate.is_some() {
                        break;
                    }
                }
                if let Some(c) = candidate {
                    current = c;
                }
            }
        }
        match step {
            OwnedPathStep::Key(k) => {
                let obj = current.object.as_deref()?;
                let next_schema = obj
                    .properties
                    .get(k)
                    .or(obj.additional_properties.as_deref())?;
                match next_schema {
                    Schema::Object(next) => current = resolve_schema_ref(root, next)?,
                    Schema::Bool(_) => return None,
                }
            }
            OwnedPathStep::Index(idx) => {
                let arr = current.array.as_deref()?;
                let next_schema = match arr.items.as_ref()? {
                    SingleOrVec::Single(s) => s.as_ref(),
                    SingleOrVec::Vec(list) => list.get(*idx)?,
                };
                match next_schema {
                    Schema::Object(next) => current = resolve_schema_ref(root, next)?,
                    Schema::Bool(_) => return None,
                }
            }
        }
    }
    resolve_schema_ref(root, current)
}

fn toml_item_matches_json_value(item: &toml_edit::Item, expected: &serde_json::Value) -> bool {
    match expected {
        serde_json::Value::String(s) => item.as_str() == Some(s.as_str()),
        serde_json::Value::Bool(b) => item.as_bool() == Some(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                item.as_integer() == Some(i)
            } else if let Some(f) = n.as_f64() {
                item.as_float() == Some(f) || item.as_integer().is_some_and(|i| (i as f64) == f)
            } else {
                false
            }
        }
        _ => false,
    }
}

fn toml_item_matches_instance_type(item: &toml_edit::Item, ty: InstanceType) -> bool {
    match ty {
        InstanceType::Null => false,
        InstanceType::Boolean => item.as_bool().is_some(),
        InstanceType::Integer => item.as_integer().is_some(),
        InstanceType::Number => item.as_float().is_some() || item.as_integer().is_some(),
        InstanceType::String => item.as_str().is_some(),
        InstanceType::Array => item.as_array().is_some() || item.as_array_of_tables().is_some(),
        InstanceType::Object => item.as_table_like().is_some(),
    }
}

/// Check if an object schema branch's constant/single-enum discriminator fields match `table`.
fn branch_discriminators_match(
    root: &RootSchema,
    branch: &SchemaObject,
    table: &dyn toml_edit::TableLike,
) -> Option<usize> {
    let resolved = resolve_schema_ref(root, branch)?;
    let obj = resolved.object.as_deref()?;
    let mut matched_tags = 0usize;
    for (prop_name, prop_schema) in &obj.properties {
        let Schema::Object(prop_obj) = prop_schema else {
            continue;
        };
        let Some(prop_res) = resolve_schema_ref(root, prop_obj) else {
            continue;
        };
        let expected_single = prop_res.const_value.as_ref().or_else(|| {
            prop_res
                .enum_values
                .as_ref()
                .filter(|v| v.len() == 1)
                .and_then(|v| v.first())
        });
        if let Some(expected) = expected_single {
            let actual = table.get(prop_name.as_str())?;
            if !toml_item_matches_json_value(actual, expected) {
                return None;
            }
            matched_tags += 1;
        }
    }
    Some(matched_tags)
}

fn find_first_schema_mismatch(
    root: &RootSchema,
    schema: &SchemaObject,
    item: &toml_edit::Item,
    skip_keys: &[&str],
) -> Option<(Vec<OwnedPathStep>, bool)> {
    let resolved = resolve_schema_ref(root, schema)?;

    // Check `allOf`.
    if let Some(sub) = resolved.subschemas.as_deref() {
        if let Some(all_of) = sub.all_of.as_ref() {
            for branch in all_of {
                if let Schema::Object(bobj) = branch {
                    if let Some(found) = find_first_schema_mismatch(root, bobj, item, skip_keys) {
                        return Some(found);
                    }
                }
            }
        }
        // Check `oneOf` / `anyOf` (how `schemars` encodes internally tagged enums and Option<T>).
        for alt_list in [sub.one_of.as_ref(), sub.any_of.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(tbl) = item.as_table_like() {
                let mut best: Option<(usize, &SchemaObject)> = None;
                for branch in alt_list {
                    if let Schema::Object(bobj) = branch {
                        if let Some(score) = branch_discriminators_match(root, bobj, tbl) {
                            if score > 0 && best.is_none_or(|(s, _)| score > s) {
                                best = Some((score, bobj));
                            }
                        }
                    }
                }
                if let Some((_, chosen)) = best {
                    return find_first_schema_mismatch(root, chosen, item, skip_keys);
                }
            }
            // Non-table (or untagged) union: if any non-null branch succeeds without mismatch, ok.
            let mut first_err = None;
            let mut any_ok = false;
            for branch in alt_list {
                if let Schema::Object(bobj) = branch {
                    match find_first_schema_mismatch(root, bobj, item, skip_keys) {
                        None => {
                            any_ok = true;
                            break;
                        }
                        Some(err) => {
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        }
                    }
                }
            }
            if !any_ok {
                return first_err.or(Some((Vec::new(), true)));
            }
        }
    }

    // Check scalar/container instance type.
    if let Some(ref ty) = resolved.instance_type {
        let matches = match ty {
            SingleOrVec::Single(single) => toml_item_matches_instance_type(item, **single),
            SingleOrVec::Vec(list) => list
                .iter()
                .any(|t| toml_item_matches_instance_type(item, *t)),
        };
        if !matches {
            return Some((Vec::new(), true));
        }
    }

    if let Some(ref expected) = resolved.const_value {
        if !toml_item_matches_json_value(item, expected) {
            return Some((Vec::new(), true));
        }
    }
    if let Some(ref enums) = resolved.enum_values {
        if !enums.iter().any(|e| toml_item_matches_json_value(item, e)) {
            return Some((Vec::new(), true));
        }
    }

    // Object property recursion.
    if let (Some(obj), Some(tbl)) = (resolved.object.as_deref(), item.as_table_like()) {
        for (k, val) in tbl.iter() {
            if skip_keys.contains(&k) {
                continue;
            }
            if let Some(prop_schema) = obj.properties.get(k) {
                match prop_schema {
                    Schema::Bool(false) => {
                        return Some((vec![OwnedPathStep::Key(k.to_owned())], false));
                    }
                    Schema::Bool(true) => {}
                    Schema::Object(prop_obj) => {
                        if let Some((mut sub_steps, want_val)) =
                            find_first_schema_mismatch(root, prop_obj, val, &[])
                        {
                            let mut path = vec![OwnedPathStep::Key(k.to_owned())];
                            path.append(&mut sub_steps);
                            return Some((path, want_val));
                        }
                    }
                }
            } else if let Some(addl) = obj.additional_properties.as_deref() {
                match addl {
                    Schema::Bool(false) => {
                        return Some((vec![OwnedPathStep::Key(k.to_owned())], false));
                    }
                    Schema::Bool(true) => {}
                    Schema::Object(addl_obj) => {
                        if let Some((mut sub_steps, want_val)) =
                            find_first_schema_mismatch(root, addl_obj, val, &[])
                        {
                            let mut path = vec![OwnedPathStep::Key(k.to_owned())];
                            path.append(&mut sub_steps);
                            return Some((path, want_val));
                        }
                    }
                }
            }
        }
    }

    // Array element recursion.
    if let Some(arr_schema) = resolved.array.as_deref() {
        if let Some(arr) = item.as_array() {
            for (idx, val) in arr.iter().enumerate() {
                let elem_item = toml_edit::Item::Value(val.clone());
                let elem_schema = match arr_schema.items.as_ref() {
                    Some(SingleOrVec::Single(s)) => Some(s.as_ref()),
                    Some(SingleOrVec::Vec(list)) => list.get(idx),
                    None => None,
                };
                if let Some(Schema::Object(eobj)) = elem_schema {
                    if let Some((mut sub_steps, want_val)) =
                        find_first_schema_mismatch(root, eobj, &elem_item, &[])
                    {
                        let mut path = vec![OwnedPathStep::Index(idx)];
                        path.append(&mut sub_steps);
                        return Some((path, want_val));
                    }
                }
            }
        }
    }

    None
}

fn suggest_from_serde_unknown_field(message: &str) -> Option<String> {
    let rest = message.strip_prefix("unknown field `")?;
    let (unknown, tail) = rest.split_once("`, expected ")?;
    let mut candidates = Vec::new();
    let mut cursor = tail;
    while let Some(start) = cursor.find('`') {
        let after = &cursor[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        candidates.push(&after[..end]);
        cursor = &after[end + 1..];
    }
    suggest_closest(unknown, &candidates).map(|s| format!("Did you mean \"{s}\"?"))
}
