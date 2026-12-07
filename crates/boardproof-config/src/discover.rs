//! Deterministic `boardproof.toml` discovery precedence and `[project].entry` resolution.

use std::path::{Path, PathBuf};

/// Outcome of locating a configuration file before parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveredConfig {
    /// Explicit `--config <path>` provided by the user.
    Explicit(PathBuf),
    /// `boardproof.toml` located directly in `<SEARCH_DIR>`.
    TargetDir(PathBuf),
    /// Nearest `.boardproof.toml` found walking upward from `<SEARCH_DIR>` up to `.git`/root.
    AncestorDotfile(PathBuf),
    /// No config file found; built-in defaults apply.
    Defaults,
}

impl DiscoveredConfig {
    /// Return the discovered file path, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Explicit(p) | Self::TargetDir(p) | Self::AncestorDotfile(p) => Some(p.as_path()),
            Self::Defaults => None,
        }
    }
}

/// Determine `<SEARCH_DIR>` from the CLI target path.
///
/// - If `target` is an existing directory, `<SEARCH_DIR>` is `target`.
/// - Otherwise (existing file or not-yet-resolved file path), `<SEARCH_DIR>` is `target.parent()`,
///   falling back to `.` when `target` is a bare filename.
#[must_use]
pub fn search_dir_for_target(target: &Path) -> PathBuf {
    if target.is_dir() {
        return target.to_path_buf();
    }
    match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Discover `boardproof.toml` using strict deterministic precedence:
///
/// 1. Explicit `--config <path>`
/// 2. `<SEARCH_DIR>/boardproof.toml`
/// 3. Nearest `.boardproof.toml` walking upward from `<SEARCH_DIR>` until `.git` or filesystem root
/// 4. Built-in defaults
#[must_use]
pub fn discover_config_path(explicit_config: Option<&Path>, target: &Path) -> DiscoveredConfig {
    if let Some(explicit) = explicit_config {
        return DiscoveredConfig::Explicit(explicit.to_path_buf());
    }

    let search_dir = search_dir_for_target(target);
    let direct = search_dir.join("boardproof.toml");
    if direct.is_file() {
        return DiscoveredConfig::TargetDir(direct);
    }

    // Walk upward from an absolute path when possible so `parent()` reaches the repo/filesystem root.
    let start_dir = std::fs::canonicalize(&search_dir).unwrap_or(search_dir);
    let mut cursor: Option<&Path> = Some(start_dir.as_path());
    while let Some(dir) = cursor {
        let dotfile = dir.join(".boardproof.toml");
        if dotfile.is_file() {
            return DiscoveredConfig::AncestorDotfile(dotfile);
        }
        if dir.join(".git").exists() {
            break;
        }
        cursor = dir.parent();
    }

    DiscoveredConfig::Defaults
}

/// Resolve `[project].entry` relative to the directory containing the config file that declared it.
#[must_use]
pub fn resolve_project_entry(config_path: Option<&Path>, entry: &str) -> PathBuf {
    let entry_path = Path::new(entry);
    if entry_path.is_absolute() {
        return entry_path.to_path_buf();
    }
    if let Some(cfg_dir) = config_path
        .and_then(Path::parent)
        .filter(|dir| !dir.as_os_str().is_empty())
    {
        return cfg_dir.join(entry_path);
    }
    entry_path.to_path_buf()
}
