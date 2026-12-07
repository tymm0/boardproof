//! KiCad 8, 9, and 10 schema decoders and schematic netlist reconstruction.
//!
//! All design files are opened strictly read-only.

mod pcb;

use std::path::{Path, PathBuf};

pub use boardproof_ir::DesignGraph;
use boardproof_ir::ProjectMetadata;
use thiserror::Error;

/// Errors returned when discovering or parsing KiCad design files.
#[derive(Debug, Error)]
pub enum KicadLoadError {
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
    if !target.exists() {
        return Err(KicadLoadError::TargetNotFound {
            path: target.to_path_buf(),
        });
    }
    Ok(DesignGraph {
        metadata: ProjectMetadata {
            entry: normalize_posix_path(target),
            ..ProjectMetadata::default()
        },
        ..DesignGraph::default()
    })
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

    if metadata.is_dir() {
        let io = |source| KicadLoadError::Io {
            path: target.into(),
            source,
        };
        let mut entries = Vec::new();
        for item in std::fs::read_dir(target).map_err(io)? {
            let entry = item.map_err(io)?.path();
            if entry.is_file() {
                entries.push(entry);
            }
        }
        entries.sort();
        for extension in ["kicad_pro", "kicad_pcb", "kicad_sch"] {
            let candidates = entries
                .iter()
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
                })
                .collect::<Vec<_>>();
            match candidates.as_slice() {
                [] => continue,
                [file] => return load_target(file),
                _ => {
                    return Err(KicadLoadError::Ambiguous {
                        path: target.into(),
                        candidates: candidates
                            .iter()
                            .map(|p| normalize_posix_path(p))
                            .collect::<Vec<_>>()
                            .join(", "),
                    });
                }
            }
        }
    }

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
                let mut graph =
                    pcb::decode(&source, normalize_posix_path(target)).map_err(|source| {
                        KicadLoadError::SExpr {
                            path: target.to_owned(),
                            source,
                        }
                    })?;
                let project = target.with_extension("kicad_pro");
                match std::fs::read(&project) {
                    Ok(bytes) => {
                        let settings: serde_json::Value =
                            serde_json::from_slice(&bytes).map_err(|source| {
                                KicadLoadError::Project {
                                    path: project,
                                    source,
                                }
                            })?;
                        graph.external_fillets = settings
                            .pointer("/board/design_settings/zones_allow_external_fillets")
                            .and_then(|v| v.as_bool());
                        graph.zone_arc_error_nm = settings
                            .pointer("/board/design_settings/rules/max_error")
                            .and_then(|v| boardproof_sexpr::parse_mm_to_nm(&v.to_string()).ok())
                            .filter(|&v| v >= 0);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(source) => {
                        return Err(KicadLoadError::Io {
                            path: project,
                            source,
                        });
                    }
                }
                return Ok(graph);
            }
            Some("kicad_pro" | "kicad_sch") => {
                let board = target.with_extension("kicad_pcb");
                if board.is_file() {
                    return load_target(&board);
                }
            }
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
