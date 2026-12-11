//! KiCad 8, 9, and 10 schema decoders and schematic netlist reconstruction.
//!
//! All design files are opened strictly read-only.

mod pcb;
mod project;
mod schematic;
mod syntax;
pub use project::{LoadMode, load_design};

use std::path::{Path, PathBuf};

pub use boardproof_ir::{ComponentRole, DesignGraph, NetRole};

use thiserror::Error;

/// Errors returned when discovering or parsing KiCad design files.
#[derive(Debug, Error)]
pub enum KicadLoadError {
    #[error("unknown design variant '{requested}'. Available variants: {available}")]
    UnknownVariant {
        requested: String,
        available: String,
    },
    #[error("multiple KiCad targets in {}: {candidates}. Pass a specific file.",path.display())]
    Ambiguous { path: PathBuf, candidates: String },
    #[error("failed to read project settings in {}: {source}", path.display())]
    Project {
        path: PathBuf,
        source: serde_json::Error,
    },
    /// The requested target path does not exist on disk.
    #[error("target path does not exist: {}", path.display())]
    TargetNotFound {
        /// Missing path provided by the caller.
        path: PathBuf,
    },
    #[error("schematic sheet is outside the project directory: {}", path.display())]
    SheetOutsideProject { path: PathBuf },
    /// The target path is not a recognized KiCad file or project directory.
    #[error("unsupported target file (expected .kicad_pro, .kicad_pcb, .kicad_sch, or directory): {}", path.display())]
    UnsupportedTarget {
        /// Unsupported path provided by the caller.
        path: PathBuf,
    },
    /// Underlying filesystem I/O error while reading design files.
    #[error("failed to read KiCad file {}: {source}", path.display())]
    Io {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },
    /// S-expression parse error.
    #[error("failed to parse S-expression in {}: {source}", path.display())]
    SExpr {
        /// Path that failed to parse.
        path: PathBuf,
        /// Underlying parser error.
        #[source]
        source: boardproof_sexpr::ParseError,
    },
}

/// Normalize a path into a deterministic POSIX-style string (`/` separators).
#[must_use]
pub fn normalize_posix_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Load a KiCad target in `--sch-only` mode (skipping `.kicad_pcb` ingestion).
pub fn load_sch_only_target(target: &Path) -> Result<DesignGraph, KicadLoadError> {
    load_design(target, LoadMode::Schematic, None)
}

/// Load a project with all available schematic and board geometry.
pub fn load_target(target: &Path) -> Result<DesignGraph, KicadLoadError> {
    load_design(target, LoadMode::All, None)
}

/// Filesystem-free adapters for the separate libFuzzer workspace.
#[doc(hidden)]
#[cfg(feature = "fuzzing")]
pub mod fuzzing {
    use super::*;

    pub fn board(source: &str) {
        let _ = pcb::decode(source, "input.kicad_pcb".into());
    }

    pub fn schematic(source: &str) {
        let _ = schematic::decode_sheet(source);
    }

    pub fn edges(outline: &mut boardproof_ir::BoardOutline) {
        pcb::copper::stitch(outline);
        outline.inspect_edges();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_target_returns_target_not_found() {
        let err = load_target(Path::new("nonexistent_board_12345.kicad_pcb")).unwrap_err();
        assert!(matches!(err, KicadLoadError::TargetNotFound { .. }));
    }

    #[test]
    fn posix_normalization_replaces_backslashes() {
        let normalized = normalize_posix_path(Path::new(r"hardware\controller.kicad_pcb"));
        assert_eq!(normalized, "hardware/controller.kicad_pcb");
    }
}
