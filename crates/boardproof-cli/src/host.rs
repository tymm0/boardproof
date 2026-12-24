//! Single-authority composable host configuration deriving configuration schemas from
//! the authoritative [`EngineRegistry`].

use boardproof_config::{
    ConfigRegistryError, ConfigSchemaRegistry, ExtensionSectionSpec, FabProfile, RuleExtensionSpec,
};
use boardproof_report::{
    FailThreshold, MarkdownOptions, ReportBuildOptions, SarifOptions, ToolInfo,
    display_name_for_tool,
};
use boardproof_rules::{EngineRegistry, RegistryError, VerificationEngine};
use thiserror::Error;

/// Errors returned while validating and constructing a [`HostConfig`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum HostConfigError {
    /// Engine registration violated uniqueness, reserved-ID, or 1:1 catalog invariants.
    #[error(transparent)]
    EngineRegistry(#[from] RegistryError),
    /// Configuration schema registration violated uniqueness or target-rule invariants.
    #[error(transparent)]
    ConfigRegistry(#[from] ConfigRegistryError),
}

/// Validated builder for [`HostConfig`] ensuring that [`EngineRegistry`] and
/// [`ConfigSchemaRegistry`] can never silently diverge.
pub struct HostConfigBuilder {
    tool: ToolInfo,
    display_name: Option<String>,
    sarif_info_uri: String,
    rule_help_uri_base: String,
    extra_engines: Vec<Box<dyn VerificationEngine>>,
    extension_sections: Vec<ExtensionSectionSpec>,
    rule_extensions: Vec<RuleExtensionSpec>,
    extra_fab_profiles: Vec<FabProfile>,
}

impl std::fmt::Debug for HostConfigBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfigBuilder")
            .field("tool", &self.tool)
            .field("display_name", &self.display_name)
            .field("extra_engines", &self.extra_engines.len())
            .field("extension_sections", &self.extension_sections.len())
            .field("rule_extensions", &self.rule_extensions.len())
            .field("extra_fab_profiles", &self.extra_fab_profiles.len())
            .finish()
    }
}

impl Default for HostConfigBuilder {
    fn default() -> Self {
        Self::core()
    }
}

impl HostConfigBuilder {
    /// Start a builder seeded with the v1.0 core engines, tool metadata, and schema defaults.
    #[must_use]
    pub fn core() -> Self {
        let sarif_defaults = SarifOptions::default();
        Self {
            tool: ToolInfo::default(),
            display_name: None,
            sarif_info_uri: sarif_defaults.information_uri,
            rule_help_uri_base: sarif_defaults.rule_help_uri_base,
            extra_engines: Vec::new(),
            extension_sections: Vec::new(),
            rule_extensions: Vec::new(),
            extra_fab_profiles: Vec::new(),
        }
    }

    /// Override the [`ToolInfo`] embedded in `boardproof.report.v1` JSON reports.
    #[must_use]
    pub fn tool(mut self, tool: ToolInfo) -> Self {
        self.tool = tool;
        self
    }

    /// Override the human-facing display title used in Terminal, Markdown, SARIF, and HTML reports.
    #[must_use]
    pub fn display_name(mut self, display_name: impl Into<String>) -> Self {
        self.display_name = Some(display_name.into());
        self
    }

    /// Override the SARIF `tool.driver.informationUri`.
    #[must_use]
    pub fn sarif_info_uri(mut self, uri: impl Into<String>) -> Self {
        self.sarif_info_uri = uri.into();
        self
    }

    /// Override the SARIF rule `helpUri` base prefix (`"{base}/{rule_id}"`).
    #[must_use]
    pub fn rule_help_uri_base(mut self, base: impl Into<String>) -> Self {
        self.rule_help_uri_base = base.into();
        self
    }

    /// Register an additional [`VerificationEngine`].
    #[must_use]
    pub fn with_engine(mut self, engine: Box<dyn VerificationEngine>) -> Self {
        self.extra_engines.push(engine);
        self
    }

    /// Register a typed additive top-level `boardproof.toml` extension section.
    #[must_use]
    pub fn with_extension_section(mut self, spec: ExtensionSectionSpec) -> Self {
        self.extension_sections.push(spec);
        self
    }

    /// Register typed extra parameters for a selectable rule ID in `[rules."<RULE_ID>"]`.
    #[must_use]
    pub fn with_rule_extension(mut self, spec: RuleExtensionSpec) -> Self {
        self.rule_extensions.push(spec);
        self
    }

    /// Register an additional built-in fabricator capability profile.
    #[must_use]
    pub fn with_fab_profile(mut self, profile: FabProfile) -> Self {
        self.extra_fab_profiles.push(profile);
        self
    }

    /// Validate all engine, configuration, rule-parameter, and fabricator-profile registrations
    /// and construct an immutable, self-consistent [`HostConfig`].
    pub fn build(self) -> Result<HostConfig, HostConfigError> {
        let mut engines = EngineRegistry::core();
        for engine in self.extra_engines {
            engines.try_register(engine)?;
        }

        let mut config_registry = engines.to_config_registry()?;
        for spec in self.extension_sections {
            config_registry.register_extension_section(spec)?;
        }
        for spec in self.rule_extensions {
            config_registry.register_rule_extension(spec)?;
        }
        for profile in self.extra_fab_profiles {
            config_registry.register_fab_profile(profile)?;
        }

        let display_name = self
            .display_name
            .unwrap_or_else(|| display_name_for_tool(&self.tool).to_owned());

        Ok(HostConfig {
            tool: self.tool,
            display_name,
            sarif_info_uri: self.sarif_info_uri,
            rule_help_uri_base: self.rule_help_uri_base,
            engines,
            config_registry,
        })
    }
}

/// Immutable, validated host configuration bundling authoritative engines, derived
/// configuration validation/schemas, fabricator profiles, and report metadata.
#[derive(Debug)]
pub struct HostConfig {
    tool: ToolInfo,
    display_name: String,
    sarif_info_uri: String,
    rule_help_uri_base: String,
    engines: EngineRegistry,
    config_registry: ConfigSchemaRegistry,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self::core()
    }
}

impl HostConfig {
    /// Construct the default v1.0 core host configuration.
    #[must_use]
    pub fn core() -> Self {
        HostConfigBuilder::core()
            .build()
            .expect("core HostConfig must satisfy all registry invariants")
    }

    /// Return a [`HostConfigBuilder`] starting from the core v1.0 defaults.
    #[must_use]
    pub fn builder() -> HostConfigBuilder {
        HostConfigBuilder::core()
    }

    /// Tool metadata serialized into `boardproof.report.v1`.
    #[must_use]
    pub fn tool(&self) -> &ToolInfo {
        &self.tool
    }

    /// Human-facing display name used in report headers.
    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// Authoritative verification engine registry.
    #[must_use]
    pub fn engines(&self) -> &EngineRegistry {
        &self.engines
    }

    /// Synchronized configuration schema registry derived from [`Self::engines`].
    #[must_use]
    pub fn config_registry(&self) -> &ConfigSchemaRegistry {
        &self.config_registry
    }

    /// All built-in fabricator capability profiles (core + registered extras).
    #[must_use]
    pub fn all_builtin_fab_profiles(&self) -> Vec<FabProfile> {
        self.config_registry.all_builtin_fab_profiles()
    }

    /// Report build options for [`boardproof_report::build_report_v1_with_options`].
    #[must_use]
    pub fn report_build_options(&self, fail_on: FailThreshold) -> ReportBuildOptions {
        ReportBuildOptions {
            tool: self.tool.clone(),
            engine_ids: self.engines.engine_ids(),
            fail_on,
        }
    }

    /// Markdown rendering options synchronized with this host's branding and engine display names.
    #[must_use]
    pub fn markdown_options(&self) -> MarkdownOptions {
        MarkdownOptions {
            display_name: Some(self.display_name.clone()),
            engine_names: self.engines.engine_display_names(),
        }
    }

    /// SARIF `2.1.0` rendering options synchronized with this host's tool info and catalog descriptors.
    #[must_use]
    pub fn sarif_options(&self) -> SarifOptions {
        let fallback_descriptors = self
            .engines
            .all_rule_catalog()
            .into_iter()
            .map(|entry| {
                self.engines
                    .find_rule_descriptor(entry.id)
                    .unwrap_or_else(|| entry.as_descriptor())
            })
            .collect();
        SarifOptions {
            tool_name: Some(self.display_name.clone()),
            information_uri: self.sarif_info_uri.clone(),
            rule_help_uri_base: self.rule_help_uri_base.clone(),
            fallback_descriptors,
        }
    }
}
