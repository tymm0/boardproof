//! KiCad 8, 9, and 10 schema decoders and schematic netlist reconstruction.
//!
//! All design files are opened strictly read-only.

mod pcb;

use std::path::{Path, PathBuf};

use boardproof_ir::{DesignGraph, ProjectMetadata};
use thiserror::Error;

/// Errors returned when discovering or parsing KiCad design files.
#[derive(Debug, Error)]
pub enum KicadLoadError {
    /// The requested target path does not exist on disk.
    #[error("target path does not exist: {}", path.display())]
    TargetNotFound {
        /// Missing path provided by the caller.
        path: PathBuf,
    },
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

/// Load a KiCad project directory or individual KiCad file into a [`DesignGraph`].
pub fn load_target(target: &Path) -> Result<DesignGraph, KicadLoadError> {
    if !target.exists() {
        return Err(KicadLoadError::TargetNotFound {
            path: target.to_path_buf(),
        });
    }

    let metadata = std::fs::metadata(target).map_err(|source| KicadLoadError::Io {
        path: target.to_path_buf(),
        source,
    })?;

    if metadata.is_file() {
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        match ext.as_deref() {
            Some("kicad_pcb") => {
                let source =
                    std::fs::read_to_string(target).map_err(|source| KicadLoadError::Io {
                        path: target.to_owned(),
                        source,
                    })?;
                return pcb::decode(&source, normalize_posix_path(target)).map_err(|source| {
                    KicadLoadError::SExpr {
                        path: target.to_owned(),
                        source,
                    }
                });
            }
            Some("kicad_pro" | "kicad_sch") => {}
            _ => {
                return Err(KicadLoadError::UnsupportedTarget {
                    path: target.to_path_buf(),
                });
            }
        }
    }

    Ok(DesignGraph {
        metadata: ProjectMetadata {
            entry: normalize_posix_path(target),
            ..ProjectMetadata::default()
        },
        ..DesignGraph::default()
    })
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
