//! Reusable native KiCad 9/10 PCB Editor verification host library.
//!
//! When built with the `native` feature, exposes [`run_app`] parameterized by [`NativeAppConfig`]
//! so downstream executables can supply custom verification callbacks, branding, version probes,
//! and fabricator profile lists while reusing the exact IPC transport, worker lifecycle, and UI.

#[cfg(feature = "native")]
mod ipc;
#[cfg(feature = "native")]
mod ui;
#[cfg(feature = "native")]
mod worker;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use boardproof_cli::HostConfig;
use boardproof_cli::pipeline::{self, CheckError, CheckRequest, CheckResult};
use boardproof_config::{BUILTIN_FAB_PROFILE_IDS, Fab, Silkscreen};
use boardproof_report::ReportV1;

/// Callback invoked serially on the native worker thread to verify a saved KiCad design.
pub type VerifyFn = Arc<dyn Fn(CheckRequest) -> Result<CheckResult, CheckError> + Send + Sync>;

/// Per-run fabricator and silkscreen overrides selected in the native editor window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub fab: Option<Fab>,
    pub fab_profile: Option<String>,
    pub silkscreen: Option<Silkscreen>,
}

/// Commands dispatched from the native UI thread to the IPC/verification worker.
pub enum Command {
    Check(Options),
    Save,
    Disk,
    Cancel,
    Highlight(usize),
    OpenHtml,
    Reconnect(Options),
}

/// Events published from the IPC/verification worker to the native UI thread.
pub enum Event {
    Busy(String),
    Reset(String),
    Prompt(PathBuf),
    SaveUnconfirmed(PathBuf),
    Results(Box<ReportV1>, Vec<String>),
    Status(String),
    Error(String),
    VerificationFailed(String),
    Stale(String),
}

/// Configuration parameterizing a native KiCad 9/10 verification executable.
#[derive(Clone)]
pub struct NativeAppConfig {
    /// OS window title (default: `"BoardProof — KiCad verification"`).
    pub window_title: String,
    /// Short brand label shown in header and dialogs (default: `"BoardProof"`).
    pub brand_name: String,
    /// Exact version accepted by `--verify-plugin-version <VERSION>`.
    pub version: String,
    /// Built-in fabricator profile IDs offered in the explicit profile selector.
    pub fab_profile_ids: Vec<String>,
    /// Read-only verification callback executed on the worker thread.
    pub verify_fn: VerifyFn,
}

impl std::fmt::Debug for NativeAppConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeAppConfig")
            .field("window_title", &self.window_title)
            .field("brand_name", &self.brand_name)
            .field("version", &self.version)
            .field("fab_profile_ids", &self.fab_profile_ids)
            .finish_non_exhaustive()
    }
}

impl Default for NativeAppConfig {
    fn default() -> Self {
        Self {
            window_title: "BoardProof — KiCad verification".to_owned(),
            brand_name: "BoardProof".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            fab_profile_ids: BUILTIN_FAB_PROFILE_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
            verify_fn: Arc::new(pipeline::verify),
        }
    }
}

impl NativeAppConfig {
    /// Build a [`NativeAppConfig`] backed by an authoritative [`HostConfig`].
    #[must_use]
    pub fn from_host(
        host: Arc<HostConfig>,
        window_title: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        let brand_name = host.display_name().to_owned();
        let fab_profile_ids = host.config_registry().all_builtin_fab_profile_ids();
        let verify_host = Arc::clone(&host);
        let verify_fn: VerifyFn =
            Arc::new(move |request| pipeline::verify_with_host(request, verify_host.as_ref()));
        Self {
            window_title: window_title.into(),
            brand_name,
            version: version.into(),
            fab_profile_ids,
            verify_fn,
        }
    }
}

/// Handle `--verify-plugin-version <VERSION>` without initializing IPC or a graphics backend.
#[must_use]
pub fn version_probe_for(args: &[OsString], expected_version: &str) -> Option<ExitCode> {
    if !args.iter().any(|a| a == "--verify-plugin-version") {
        return None;
    }
    Some(match args {
        [flag, version] if flag == "--verify-plugin-version" && version == expected_version => {
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    })
}

/// Launch the native KiCad 9/10 PCB Editor verification window with the supplied [`NativeAppConfig`].
#[cfg(feature = "native")]
pub fn run_app(config: NativeAppConfig) -> eframe::Result<ExitCode> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = version_probe_for(&args, &config.version) {
        return Ok(code);
    }
    let (commands, rx) = std::sync::mpsc::channel();
    let (tx, events) = std::sync::mpsc::channel();
    let verify_fn = Arc::clone(&config.verify_fn);
    let worker = std::thread::spawn(move || worker::run_with(rx, tx, verify_fn));
    let result = ui::run_with_config(commands, events, Options::default(), &config);
    // Let the worker dispose of its private report directory on window close.
    let _ = worker.join();
    result.map(|()| ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_probe_only_accepts_exact_editor_build() {
        let flag = "--verify-plugin-version";
        let version = env!("CARGO_PKG_VERSION");
        let probe = |args: &[&str]| {
            version_probe_for(
                &args.iter().map(OsString::from).collect::<Vec<_>>(),
                version,
            )
        };
        assert_eq!(probe(&[]), None);
        assert_eq!(probe(&[flag, version]), Some(ExitCode::SUCCESS));
        for args in [
            &[flag][..],
            &[flag, "stale"],
            &[flag, version, "extra"],
            &["extra", flag],
        ] {
            assert_eq!(probe(args), Some(ExitCode::from(2)));
        }
    }
}
