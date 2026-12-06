//! Configuration schema (`boardproof.toml`), built-in fabricator profiles, and waiver matching.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned while loading or validating `boardproof.toml`.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Failed to read a configuration file from disk.
    #[error("failed to read configuration file: {0}")]
    Io(#[from] std::io::Error),
    /// Failed to parse TOML syntax or schema.
    #[error("invalid boardproof.toml configuration: {0}")]
    Toml(#[from] toml::de::Error),
}

/// Effective resolved configuration passed immutably to verification engines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EffectiveConfig {
    /// Schema version (v1.0 uses `1`).
    pub schema_version: u32,
    /// Active fabricator profile IDs evaluated independently by the DFM engine.
    pub fab_profiles: Vec<String>,
    /// Optional KiCad 10 Design Variant override.
    pub variant: Option<String>,
}

impl EffectiveConfig {
    /// Construct the default v1 configuration.
    #[must_use]
    pub fn default_v1() -> Self {
        Self {
            schema_version: 1,
            fab_profiles: Vec::new(),
            variant: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_v1_sets_schema_version() {
        let cfg = EffectiveConfig::default_v1();
        assert_eq!(cfg.schema_version, 1);
        assert!(cfg.fab_profiles.is_empty());
    }
}
