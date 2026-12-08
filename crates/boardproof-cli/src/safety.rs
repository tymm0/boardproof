//! Read-only output path safety validator for `--json-out`, `--sarif-out`, `--html-out`, and `--markdown-out`.
//!
//! Enforces three unconditional invariants before opening any output destination:
//! 1. Mode-independent KiCad design-file extension & BoardProof config filename guard.
//! 2. Canonical path + OS file-identity (`same-file`) symlink/hardlink collision guard against input/design files.
//! 3. Duplicate output destination guard across all `--*-out` flags.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Protected KiCad design-file extensions (matched case-insensitively).
pub const PROTECTED_KICAD_EXTENSIONS: [&str; 7] = [
    "kicad_pro",
    "kicad_pcb",
    "kicad_sch",
    "kicad_dru",
    "kicad_sym",
    "kicad_mod",
    "kicad_prl",
];

/// Protected BoardProof configuration filenames (matched case-insensitively).
pub const PROTECTED_CONFIG_FILENAMES: [&str; 2] = ["boardproof.toml", ".boardproof.toml"];

/// Errors returned when an output destination violates read-only path safety rules (Exit Code `2`).
#[derive(Debug, Error)]
pub enum PathSafetyError {
    /// A filesystem alias could not be resolved.
    #[error("cannot resolve report path `{path}`: {source}", path = path.display())]
    Resolution {
        /// Path being checked.
        path: PathBuf,
        /// Filesystem error.
        source: std::io::Error,
    },
    /// Destination targets a protected KiCad design-file extension or BoardProof config file.
    #[error("refusing to write {flag} to protected design/config file `{}`", path.display())]
    ProtectedFile {
        /// CLI flag name (e.g. `--json-out`).
        flag: &'static str,
        /// Rejected destination path.
        path: PathBuf,
    },
    /// Destination is an existing directory rather than a file path.
    #[error("refusing to write {flag} to directory `{}`", path.display())]
    IsDirectory {
        /// CLI flag name.
        flag: &'static str,
        /// Rejected directory path.
        path: PathBuf,
    },
    /// Destination resolves (by canonical path, symlink, or hard link) to a protected input or design file.
    #[error("refusing to overwrite input/design file `{}` via {flag} (`{}`)", protected.display(), dest.display())]
    CollidesWithInput {
        /// CLI flag name.
        flag: &'static str,
        /// Requested output path.
        dest: PathBuf,
        /// Protected input or design file it resolves to.
        protected: PathBuf,
    },
    /// Two output flags resolve to the same destination file.
    #[error("duplicate output destination: {first_flag} and {second_flag} both resolve to `{}`", path.display())]
    DuplicateDestination {
        /// First CLI flag.
        first_flag: &'static str,
        /// Second CLI flag.
        second_flag: &'static str,
        /// Colliding path.
        path: PathBuf,
    },
}

/// A requested report file output destination.
#[derive(Debug, Clone)]
pub struct OutputRequest<'a> {
    /// Flag label used in error messages (e.g. `"--json-out"`).
    pub flag: &'static str,
    /// Destination file path requested by the user.
    pub path: &'a Path,
}

/// Returns `true` if `path` has a protected KiCad design-file extension or BoardProof config filename.
#[must_use]
pub fn is_protected_design_or_config_path(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            PROTECTED_KICAD_EXTENSIONS
                .iter()
                .any(|protected| ext.eq_ignore_ascii_case(protected))
        })
    {
        return true;
    }

    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            PROTECTED_CONFIG_FILENAMES
                .iter()
                .any(|protected| name.eq_ignore_ascii_case(protected))
        })
    {
        return true;
    }

    false
}

/// Canonicalize a path even when the leaf file (or intermediate directories) do not yet exist.
///
/// Resolves `.` / `..`, follows symlinks on the deepest existing ancestor, and converts
/// relative paths against the current working directory.
#[must_use]
pub fn canonicalize_best_effort(path: &Path) -> PathBuf {
    resolve_destination(path).unwrap_or_else(|_| path.to_owned())
}

/// Resolve existing aliases in traversal order, including a missing symlink referent.
pub(crate) fn resolve_destination(path: &Path) -> std::io::Result<PathBuf> {
    if let Ok(existing) = std::fs::canonicalize(path) {
        return Ok(existing);
    }
    let absolute = std::env::current_dir()?.join(path);
    resolve_components(&absolute, 0)
}

fn resolve_components(path: &Path, links: usize) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    if links >= 40 {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "too many symbolic links",
        ));
    }
    let mut resolved = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            Component::Normal(name) => {
                resolved.push(name);
                match std::fs::symlink_metadata(&resolved) {
                    Ok(meta) if meta.is_symlink() => {
                        let dest = std::fs::read_link(&resolved)?;
                        resolved.pop();
                        resolved = resolve_components(&resolved.join(dest), links + 1)?;
                    }
                    Ok(_) => resolved = std::fs::canonicalize(&resolved)?,
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            root => resolved.push(root.as_os_str()),
        }
    }
    Ok(resolved)
}

/// Build a platform-appropriate canonical comparison key (case-folded on Windows and macOS).
fn canonical_comparison_key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// Collect protected input files (target, sibling KiCad files, and loaded config file).
#[must_use]
pub fn collect_protected_inputs(target: &Path, config_path: Option<&Path>) -> Vec<PathBuf> {
    let mut protected = Vec::new();

    if target.is_file() {
        protected.push(target.to_path_buf());
        for ext in ["kicad_pro", "kicad_pcb", "kicad_sch", "kicad_dru"] {
            let sibling = target.with_extension(ext);
            if sibling.is_file() {
                protected.push(sibling);
            }
        }
    }

    let dir = if target.is_dir() {
        target
    } else {
        target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    };
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && is_protected_design_or_config_path(&p) {
                protected.push(p);
            }
        }
    }

    if let Some(cfg) = config_path {
        protected.push(cfg.to_path_buf());
    }

    protected
}

/// Validate all requested output destinations BEFORE opening or creating any file.
pub fn validate_output_paths(
    requests: &[OutputRequest<'_>],
    protected_inputs: &[PathBuf],
) -> Result<(), PathSafetyError> {
    checked_destinations(requests, protected_inputs).map(|_| ())
}

pub(crate) fn checked_destinations(
    requests: &[OutputRequest<'_>],
    protected_inputs: &[PathBuf],
) -> Result<BTreeMap<&'static str, PathBuf>, PathSafetyError> {
    let mut destinations = BTreeMap::new();
    if requests.is_empty() {
        return Ok(destinations);
    }

    // Precompute canonical forms of all protected inputs.
    let canonical_protected: Vec<(PathBuf, String)> = protected_inputs
        .iter()
        .map(|p| {
            let canon = canonicalize_best_effort(p);
            let key = canonical_comparison_key(&canon);
            (canon, key)
        })
        .collect();

    // Track seen output destinations for duplicate detection.
    let mut seen_by_key: BTreeMap<String, (&'static str, PathBuf)> = BTreeMap::new();
    let mut seen_existing: Vec<(&'static str, PathBuf)> = Vec::new();

    for req in requests {
        // 1a. Mode-independent guard on raw requested path.
        if is_protected_design_or_config_path(req.path) {
            return Err(PathSafetyError::ProtectedFile {
                flag: req.flag,
                path: req.path.to_path_buf(),
            });
        }

        // Reject existing directories.
        if req.path.is_dir() {
            return Err(PathSafetyError::IsDirectory {
                flag: req.flag,
                path: req.path.to_path_buf(),
            });
        }

        // 1b. Canonicalize (resolving symlinks) and re-check protected design/config extension.
        let canonical_dest =
            resolve_destination(req.path).map_err(|source| PathSafetyError::Resolution {
                path: req.path.to_owned(),
                source,
            })?;
        if is_protected_design_or_config_path(&canonical_dest) {
            return Err(PathSafetyError::ProtectedFile {
                flag: req.flag,
                path: req.path.to_path_buf(),
            });
        }

        if canonical_dest.is_dir() {
            return Err(PathSafetyError::IsDirectory {
                flag: req.flag,
                path: req.path.to_path_buf(),
            });
        }

        let dest_key = canonical_comparison_key(&canonical_dest);

        // 2a. Canonical-path collision against protected inputs.
        for (idx, (_, prot_key)) in canonical_protected.iter().enumerate() {
            if &dest_key == prot_key {
                return Err(PathSafetyError::CollidesWithInput {
                    flag: req.flag,
                    dest: req.path.to_path_buf(),
                    protected: protected_inputs[idx].clone(),
                });
            }
        }

        // 2b. OS file-identity (`same-file`) collision against protected inputs & sibling design files
        //     (catches hard links and symlink aliases to existing files).
        if req.path.exists() {
            for prot in protected_inputs {
                if prot.exists() && same_file::is_same_file(req.path, prot).unwrap_or(false) {
                    return Err(PathSafetyError::CollidesWithInput {
                        flag: req.flag,
                        dest: req.path.to_path_buf(),
                        protected: prot.clone(),
                    });
                }
            }

            // Also scan the destination's own parent directory for any KiCad design/config files
            // that share OS file identity (catches hard links in an unrelated directory).
            if let Some(Ok(entries)) = canonical_dest.parent().map(std::fs::read_dir) {
                for entry in entries.flatten() {
                    let candidate = entry.path();
                    if candidate.is_file()
                        && is_protected_design_or_config_path(&candidate)
                        && same_file::is_same_file(req.path, &candidate).unwrap_or(false)
                    {
                        return Err(PathSafetyError::CollidesWithInput {
                            flag: req.flag,
                            dest: req.path.to_path_buf(),
                            protected: candidate,
                        });
                    }
                }
            }
        }

        // 3a. Duplicate destination check by canonical key.
        if let Some((prev_flag, _)) = seen_by_key.get(&dest_key) {
            return Err(PathSafetyError::DuplicateDestination {
                first_flag: prev_flag,
                second_flag: req.flag,
                path: req.path.to_path_buf(),
            });
        }

        // 3b. Duplicate destination check by OS file identity (catches two hard links to the same existing file).
        if req.path.exists() {
            for (prev_flag, prev_path) in &seen_existing {
                if same_file::is_same_file(req.path, prev_path).unwrap_or(false) {
                    return Err(PathSafetyError::DuplicateDestination {
                        first_flag: prev_flag,
                        second_flag: req.flag,
                        path: req.path.to_path_buf(),
                    });
                }
            }
            seen_existing.push((req.flag, req.path.to_path_buf()));
        }

        seen_by_key.insert(dest_key, (req.flag, canonical_dest.clone()));
        destinations.insert(req.flag, canonical_dest);
    }

    Ok(destinations)
}
