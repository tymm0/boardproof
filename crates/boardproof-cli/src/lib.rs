//! Minimal `v0.1` CLI entrypoint and orchestration for `boardproof`.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use boardproof_config::EffectiveConfig;
use boardproof_kicad::{KicadLoadError, load_target};
use boardproof_report::{
    FailThreshold, ProjectSummary, RunStatus, build_report_v1, render_json, render_terminal_stub,
};
use boardproof_rules::{AnalysisContext, ReturnPathEngine, RunMetadata, SpatialIndex, run_engines};
use clap::{Parser, Subcommand, ValueEnum};

/// Strict CLI exit codes per BoardProof CLI specification.
pub mod exit_code {
    use std::process::ExitCode;

    /// Pass — zero unwaived diagnostics at or above `--fail-on`.
    pub const PASS: u8 = 0;
    /// Fail — one or more unwaived diagnostics met/exceeded `--fail-on`.
    pub const FAIL: u8 = 1;
    /// Invalid CLI usage, configuration error, or path safety violation.
    pub const USAGE_OR_CONFIG: u8 = 2;
    /// Input I/O error, parse error, or unsupported legacy KiCad format.
    pub const IO_OR_PARSE: u8 = 3;

    /// Convert a numeric exit code constant to [`ExitCode`].
    pub fn as_exit_code(code: u8) -> ExitCode {
        ExitCode::from(code)
    }
}

/// Output format for `boardproof check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// Human-readable terminal summary.
    Terminal,
    /// Deterministic `boardproof.report.v1` JSON.
    Json,
}

/// Minimum severity level that causes `boardproof check` to exit with code `1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FailOnArg {
    /// Fail on `error` diagnostics.
    Error,
    /// Fail on `error` or `warning` diagnostics.
    Warning,
    /// Fail on `error`, `warning`, or `info` diagnostics.
    Info,
    /// Never fail based on diagnostics.
    None,
}

impl From<FailOnArg> for FailThreshold {
    fn from(value: FailOnArg) -> Self {
        match value {
            FailOnArg::Error => Self::Error,
            FailOnArg::Warning => Self::Warning,
            FailOnArg::Info => Self::Info,
            FailOnArg::None => Self::None,
        }
    }
}

/// BoardProof — local-first, deterministic KiCad 8/9/10 verification CLI.
#[derive(Debug, Parser)]
#[command(
    name = "boardproof",
    version = concat!(env!("CARGO_PKG_VERSION"), " (KiCad 8-10)"),
    about = "Local-first, deterministic KiCad 8/9/10 PCB & schematic verification"
)]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

/// Supported CLI subcommands (`v0.1` vertical slice).
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run verification engines against a KiCad project or file.
    Check {
        /// Path to a KiCad `.kicad_pro`, `.kicad_pcb`, `.kicad_sch`, or project directory.
        #[arg(default_value = ".")]
        target: PathBuf,
        /// Primary stdout report format.
        #[arg(short = 'f', long = "format", value_enum, default_value_t = OutputFormat::Terminal)]
        format: OutputFormat,
        /// Minimum severity returning exit code 1.
        #[arg(long = "fail-on", value_enum, default_value_t = FailOnArg::Error)]
        fail_on: FailOnArg,
    },
}

/// Run the CLI from an explicit argument iterator, writing output to the supplied writers.
pub fn run_from<I, T, WOut, WErr>(args: I, mut stdout: WOut, mut stderr: WErr) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
    WOut: Write,
    WErr: Write,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(parsed) => parsed,
        Err(err) => {
            let code = match err.exit_code() {
                0 => exit_code::as_exit_code(exit_code::PASS),
                _ => exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG),
            };
            let _ = write!(stderr, "{err}");
            return code;
        }
    };

    match cli.command {
        Command::Check {
            target,
            format,
            fail_on,
        } => run_check(&target, format, fail_on.into(), &mut stdout, &mut stderr),
    }
}

fn run_check<WOut: Write, WErr: Write>(
    target: &std::path::Path,
    format: OutputFormat,
    fail_on: FailThreshold,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> ExitCode {
    let mut graph = match load_target(target) {
        Ok(graph) => graph,
        Err(err) => {
            let _ = writeln!(stderr, "error: {err}");
            return match err {
                KicadLoadError::UnsupportedTarget { .. } | KicadLoadError::Ambiguous { .. } => {
                    exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG)
                }
                KicadLoadError::TargetNotFound { .. }
                | KicadLoadError::Project { .. }
                | KicadLoadError::Io { .. }
                | KicadLoadError::SExpr { .. } => exit_code::as_exit_code(exit_code::IO_OR_PARSE),
            };
        }
    };

    let spatial = match SpatialIndex::build(&graph) {
        Ok(index) => index,
        Err(error) => {
            let _ = writeln!(
                stderr,
                "error: failed to analyze geometry in {}: {error}",
                target.display()
            );
            return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
        }
    };
    spatial.update_zone_metadata(&mut graph);
    let config = EffectiveConfig::default_v1();
    let run = RunMetadata::default();
    let ctx = AnalysisContext {
        graph: &graph,
        spatial: &spatial,
        config: &config,
        run: &run,
    };

    let diagnostics = run_engines(&[&ReturnPathEngine], &ctx);

    let project = ProjectSummary::from_metadata(&graph.metadata, config.fab_profiles.clone());
    let report = build_report_v1(project, diagnostics, fail_on);

    let rendered = match format {
        OutputFormat::Json => match render_json(&report) {
            Ok(json) => json,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        },
        OutputFormat::Terminal => render_terminal_stub(&report),
    };

    if let Err(err) = stdout.write_all(rendered.as_bytes()) {
        let _ = writeln!(stderr, "error: failed to write report to stdout: {err}");
        return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
    }

    match report.summary.status {
        RunStatus::Pass => exit_code::as_exit_code(exit_code::PASS),
        RunStatus::Fail => exit_code::as_exit_code(exit_code::FAIL),
    }
}
