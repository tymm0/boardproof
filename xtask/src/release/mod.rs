//! Build-host-only packaging and release gates.
mod archives;
mod manifest;
mod native;
mod notices;
mod policy;
#[cfg(test)]
mod tests;

use crate::util::*;
use anyhow::{Context, Result, ensure};
use std::{fs, path::PathBuf};

#[derive(clap::Subcommand)]
pub enum Task {
    /// Resolve and recheck tag, revision and release intent in GitHub Actions.
    ReleasePolicy,
    /// Render release notes for the workflow.
    ReleaseNotes,
    /// Show the workspace version, including any prerelease suffix.
    WorkspaceVersion,
    /// Check the version reported by a native CLI build.
    VerifyVersion { binary: PathBuf, tag: String },
    /// Package a CLI executable and record its final hashes.
    Package(archives::Package),
    /// Verify the target matrix and create checksums and release pins.
    Manifest(manifest::Build),
    /// Merge verified release pins into Action manifests.
    Sync {
        #[arg(long)]
        from_manifest: PathBuf,
        #[arg(long, default_value = "action/release-manifest.json")]
        target: Vec<PathBuf>,
    },
    /// Render the macOS formula to stdout.
    Homebrew {
        manifest: PathBuf,
        tag: String,
        #[arg(long)]
        local_assets: Option<PathBuf>,
    },
    /// Check the signed CLI from the assembled release.
    ValidateMacos,
    /// Locate the built IPC acceptance harness in a Cargo JSON message log.
    StageHarness { messages: PathBuf, out: PathBuf },
    /// Generate target-specific notices for the native editor.
    Notices {
        #[arg(long)]
        target: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Package the editor and verify the extracted executable.
    PackageNative(native::Package),
    /// Verify all six editor archives before publication.
    AssembleNative(native::Assembly),
}

impl Task {
    pub fn run(self) -> Result<()> {
        match self {
            Self::ReleasePolicy => policy::preflight()?,
            Self::ReleaseNotes => print!(
                "{}",
                policy::notes(
                    &std::env::var("TAG")?,
                    &std::env::var("PCM_VER")?,
                    &std::env::var("GITHUB_REPOSITORY")?
                )
            ),
            Self::WorkspaceVersion => println!("{}", policy::version()?),
            Self::VerifyVersion { binary, tag } => archives::verify_version(&binary, &tag)?,
            Self::Package(opts) => opts.run()?,
            Self::Manifest(opts) => opts.run()?,
            Self::Sync {
                from_manifest,
                target,
            } => manifest::sync(&from_manifest, &target)?,
            Self::Homebrew {
                manifest,
                tag,
                local_assets,
            } => print!(
                "{}",
                manifest::formula(&load(manifest)?, &tag, local_assets.as_deref())?
            ),
            Self::ValidateMacos => archives::validate_mac()?,
            Self::Notices { target, out } => write(out, notices::generate(&target)?)?,
            Self::PackageNative(opts) => opts.run()?,
            Self::AssembleNative(opts) => opts.run()?,
            Self::StageHarness { messages, out } => {
                let mut executable = None;
                for line in fs::read_to_string(messages)?.lines() {
                    let m: serde_json::Value = serde_json::from_str(line)?;
                    if m["target"]["name"] == "boardproof-kicad" && m["executable"].is_string() {
                        ensure!(
                            executable
                                .replace(PathBuf::from(field(&m, "executable")?))
                                .is_none(),
                            "ambiguous harness"
                        );
                    }
                }
                let executable = executable.context("missing IPC harness")?;
                let staged = output_file(&out)?;
                fs::copy(executable, staged.path())?;
                staged.persist(out)?;
            }
        }
        Ok(())
    }
}
