//! Full CLI entrypoint, subcommands, configuration resolution, and read-only path safety for `boardproof`.

pub mod commands;
pub mod pipeline;
pub mod safety;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use boardproof_config::{CliOverrides, ConfigError, Fab, IsoDate, Silkscreen};
use boardproof_kicad::{KicadLoadError, LoadMode};
use boardproof_report::{
    FailThreshold, RunStatus, TerminalOptions, render_json, render_markdown, render_sarif,
    render_terminal,
};
use clap::{Args, Parser, Subcommand, ValueEnum};
use miette::{GraphicalReportHandler, GraphicalTheme};

use crate::pipeline::{AnalysisRequest, CheckError};
use crate::safety::OutputRequest;

const VERSION_STRING: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("BOARDPROOF_GIT_SHA"),
    "; KiCad 8-10)"
);

/// Strict CLI exit codes per BoardProof CLI specification.
pub mod exit_code {
    use std::process::ExitCode;

    /// Pass — zero unwaived diagnostics at or above `--fail-on`.
    pub const PASS: u8 = 0;
    /// Fail — one or more unwaived diagnostics met/exceeded `--fail-on`.
    pub const FAIL: u8 = 1;
    /// Invalid CLI usage, configuration error, ambiguous project directory, or path safety violation.
    pub const USAGE_OR_CONFIG: u8 = 2;
    /// Input I/O error, parse error, or unsupported legacy KiCad format.
    pub const IO_OR_PARSE: u8 = 3;

    /// Convert a numeric exit code constant to [`ExitCode`].
    pub fn as_exit_code(code: u8) -> ExitCode {
        ExitCode::from(code)
    }
}

/// Primary stdout output format for `boardproof check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// Human-readable `rustc`/`ruff`-inspired terminal output.
    Terminal,
    /// Deterministic `boardproof.report.v1` JSON.
    Json,
    /// OASIS SARIF `2.1.0` JSON.
    Sarif,
    /// GitHub-Flavored Markdown summary.
    Markdown,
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

/// Terminal ANSI color policy (`--color`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorWhen {
    /// Enable color when stdout is a TTY and `NO_COLOR` is not set.
    Auto,
    /// Always emit ANSI color sequences.
    Always,
    /// Never emit ANSI color sequences.
    Never,
}

/// Verification engine selector for `--engines` and `list-rules --engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EngineArg {
    /// Semantic EE cross-domain linter (`EE-001`..`EE-012`).
    Ee,
    /// Multi-fab pre-flight DFM engine (`DFM-001`..`DFM-012`).
    Dfm,
    /// Open-physics thermal trace & via engine (`THM-001`..`THM-005`).
    Thm,
    /// 2-layer ground-pour return-path analyzer (`RP-001`..`RP-004`).
    Rp,
}

impl EngineArg {
    /// Canonical lowercase engine ID.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ee => "ee",
            Self::Dfm => "dfm",
            Self::Thm => "thm",
            Self::Rp => "rp",
        }
    }
}

/// BoardProof — local-first, deterministic KiCad 8/9/10 verification CLI.
#[derive(Debug, Parser)]
#[command(
    name = "boardproof",
    version = VERSION_STRING,
    about = "Local-first, deterministic KiCad 8/9/10 PCB & schematic verification"
)]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

/// Arguments for `boardproof check`.
#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Path to a KiCad `.kicad_pro`, `.kicad_pcb`, `.kicad_sch`, or project directory (default: `.`).
    pub target: Option<PathBuf>,

    /// Explicit path to `boardproof.toml`.
    #[arg(short = 'c', long = "config", value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Base directory for paths in reports, such as the repository root in CI.
    #[arg(long, value_name = "DIR")]
    pub report_root: Option<PathBuf>,

    /// Manufacturer for layer matching (jlcpcb, pcbway, oshpark, eurocircuits).
    #[arg(long, conflicts_with = "fab_profile")]
    pub fab: Option<Fab>,

    /// Silkscreen process (standard or high-precision for JLCPCB).
    #[arg(long)]
    pub silkscreen: Option<Silkscreen>,

    /// Comma-separated fabricator profile(s) overriding config (evaluated independently).
    #[arg(long = "fab-profile", value_name = "PROFILES", value_delimiter = ',')]
    pub fab_profile: Vec<String>,

    /// Apply selected fab profile(s) even when board copper layer count mismatches.
    #[arg(long = "force-fab-profile")]
    pub force_fab_profile: bool,

    /// Subset of verification engines to run: ee,dfm,thm,rp (default: all).
    #[arg(long = "engines", value_name = "LIST", value_delimiter = ',')]
    pub engines: Vec<EngineArg>,

    /// Force-enable specific Rule IDs (comma-separated).
    #[arg(long = "enable-rule", value_name = "IDS", value_delimiter = ',')]
    pub enable_rule: Vec<String>,

    /// Disable specific Rule IDs (comma-separated).
    #[arg(long = "disable-rule", value_name = "IDS", value_delimiter = ',')]
    pub disable_rule: Vec<String>,

    /// Skip `.kicad_sch` ingestion even if a sibling schematic exists.
    #[arg(long = "pcb-only", conflicts_with = "sch_only")]
    pub pcb_only: bool,

    /// Skip `.kicad_pcb` ingestion even if a sibling board exists.
    #[arg(long = "sch-only", conflicts_with = "pcb_only")]
    pub sch_only: bool,

    /// KiCad 10 Design Variant to evaluate (default: base/default variant).
    #[arg(long = "variant", value_name = "NAME")]
    pub variant: Option<String>,

    /// Minimum severity returning exit code 1.
    #[arg(long = "fail-on", value_enum, default_value_t = FailOnArg::Error)]
    pub fail_on: FailOnArg,

    /// Warn on unused or expired waivers in `boardproof.toml`.
    #[arg(long = "strict-waivers")]
    pub strict_waivers: bool,

    /// Primary stdout report format.
    #[arg(short = 'f', long = "format", value_enum, default_value_t = OutputFormat::Terminal)]
    pub format: OutputFormat,

    /// Write JSON report (`boardproof.report.v1`) to file.
    #[arg(long = "json-out", value_name = "PATH")]
    pub json_out: Option<PathBuf>,

    /// Write OASIS SARIF `2.1.0` report to file.
    #[arg(long = "sarif-out", value_name = "PATH")]
    pub sarif_out: Option<PathBuf>,

    /// Write self-contained offline HTML report to file.
    #[arg(long = "html-out", value_name = "PATH")]
    pub html_out: Option<PathBuf>,

    /// Write GitHub-Flavored Markdown summary to file.
    #[arg(long = "markdown-out", value_name = "PATH")]
    pub markdown_out: Option<PathBuf>,

    /// Control ANSI color output on terminal stdout (respects `NO_COLOR`).
    #[arg(long = "color", value_enum, default_value_t = ColorWhen::Auto)]
    pub color: ColorWhen,

    /// Explicit ISO-8601 effective date (`YYYY-MM-DD`) for deterministic waiver expiry.
    #[arg(long = "as-of", value_name = "YYYY-MM-DD")]
    pub as_of: Option<String>,

    /// Print timing breakdown and parse notices to stderr (never stdout or report files).
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,

    /// Suppress non-error terminal output.
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,
}

/// Supported CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run verification engines against a KiCad project or file.
    Check(Box<CheckArgs>),

    /// Inspect a KiCad project and scaffold a pre-populated `boardproof.toml`.
    Init {
        /// Target KiCad project directory or file (default: `.`).
        #[arg(default_value = ".")]
        target: PathBuf,
        /// Save the manufacturer for automatic layer matching (jlcpcb, pcbway, oshpark, eurocircuits).
        #[arg(long)]
        fab: Option<Fab>,
        /// Save the silkscreen process (standard or high-precision for JLCPCB).
        #[arg(long, default_value = "standard")]
        silkscreen: Silkscreen,
        /// Overwrite an existing `boardproof.toml`.
        #[arg(long = "force")]
        force: bool,
    },

    /// Print registered rules, engines, default severities, and domains (optionally as JSON).
    ListRules {
        /// Output machine-readable JSON instead of a table.
        #[arg(long = "json")]
        json: bool,
        /// Filter rules by engine (`ee`, `dfm`, `thm`, `rp`).
        #[arg(long = "engine", value_enum)]
        engine: Option<EngineArg>,
    },

    /// Print full engineering rationale, equations, thresholds, and remediation for a rule.
    Explain {
        /// Rule identifier (e.g. `THM-001`, `RP-001`, `DFM-004`).
        rule_id: String,
    },

    /// List built-in fabricator capability profiles and exact numeric limits.
    FabProfiles {
        /// Output machine-readable JSON instead of a table.
        #[arg(long = "json")]
        json: bool,
    },

    /// Emit JSON Schema (Draft 2020-12) for `boardproof.toml` to stdout.
    Schema,
}

/// Run the CLI from an explicit argument iterator assuming non-TTY stdout (for deterministic tests).
pub fn run_from<I, T, WOut, WErr>(args: I, stdout: WOut, stderr: WErr) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
    WOut: Write,
    WErr: Write,
{
    run_from_with_tty(args, stdout, stderr, false)
}

/// Run the CLI from an explicit argument iterator with caller-provided TTY detection.
pub fn run_from_with_tty<I, T, WOut, WErr>(
    args: I,
    mut stdout: WOut,
    mut stderr: WErr,
    stdout_is_tty: bool,
) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
    WOut: Write,
    WErr: Write,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(parsed) => parsed,
        Err(err) => {
            if err.exit_code() == 0 {
                let _ = write!(stdout, "{err}");
                return exit_code::as_exit_code(exit_code::PASS);
            }
            let _ = write!(stderr, "{err}");
            return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
        }
    };

    match cli.command {
        Command::Check(args) => run_check(&args, stdout_is_tty, &mut stdout, &mut stderr),
        Command::Init {
            target,
            force,
            fab,
            silkscreen,
        } => commands::run_init(&target, force, fab, silkscreen, &mut stdout, &mut stderr),
        Command::ListRules { json, engine } => commands::run_list_rules(
            json,
            engine.map(EngineArg::as_str),
            &mut stdout,
            &mut stderr,
        ),
        Command::Explain { rule_id } => commands::run_explain(&rule_id, &mut stdout, &mut stderr),
        Command::FabProfiles { json } => commands::run_fab_profiles(json, &mut stdout, &mut stderr),
        Command::Schema => commands::run_schema(&mut stdout, &mut stderr),
    }
}

fn resolve_color(when: ColorWhen, stdout_is_tty: bool) -> bool {
    match when {
        ColorWhen::Always => true,
        ColorWhen::Never => false,
        ColorWhen::Auto => stdout_is_tty && std::env::var_os("NO_COLOR").is_none(),
    }
}

fn render_config_error<WErr: Write>(err: &ConfigError, stderr: &mut WErr) {
    match err {
        ConfigError::Validation(diag) => {
            let handler = GraphicalReportHandler::new_themed(GraphicalTheme::unicode_nocolor());
            let mut rendered = String::new();
            if handler.render_report(&mut rendered, diag.as_ref()).is_ok() {
                let _ = write!(stderr, "{rendered}");
            } else {
                let _ = writeln!(stderr, "error: {diag}");
            }
        }
        ConfigError::InvalidOverride { message, help } => {
            let _ = writeln!(stderr, "error: {message}");
            if let Some(h) = help {
                let _ = writeln!(stderr, "help: {h}");
            }
        }
        other => {
            let _ = writeln!(stderr, "error: {other}");
        }
    }
}

fn write_output_file(path: &Path, content: &str) -> Result<(), std::io::Error> {
    // Atomic rename is only meaningful for regular files. A null sink consumes bytes directly.
    #[cfg(unix)]
    if path == Path::new("/dev/null") {
        return std::fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .write_all(content.as_bytes());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".boardproof-report-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut report = builder.tempfile_in(parent)?;
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        if !metadata.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "unsupported report destination type",
            ));
        }
        if metadata.permissions().readonly() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "report is read-only",
            ));
        }
        report.as_file().set_permissions(metadata.permissions())?;
    }
    report.write_all(content.as_bytes())?;
    report.persist(path)?;
    Ok(())
}

fn run_check<WOut: Write, WErr: Write>(
    args: &CheckArgs,
    stdout_is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> ExitCode {
    let total_start = args.verbose.then(Instant::now);

    // Validate `--as-of` strictly before doing anything else.
    let explicit_as_of: Option<IsoDate> = match args.as_of.as_deref() {
        Some(raw) => match IsoDate::parse(raw) {
            Ok(date) => Some(date),
            Err(msg) => {
                let _ = writeln!(stderr, "error: invalid --as-of date: {msg}");
                return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
            }
        },
        None => None,
    };

    let overrides = CliOverrides {
        fab: args.fab,
        silkscreen: args.silkscreen,
        fab_profiles: (!args.fab_profile.is_empty()).then(|| args.fab_profile.clone()),
        force_fab_profile: args.force_fab_profile,
        engines: (!args.engines.is_empty())
            .then(|| args.engines.iter().map(|e| e.as_str().to_owned()).collect()),
        enable_rules: args.enable_rule.clone(),
        disable_rules: args.disable_rule.clone(),
        variant: args.variant.clone(),
    };

    let mut output_requests = Vec::new();
    if let Some(p) = args.json_out.as_deref() {
        output_requests.push(OutputRequest {
            flag: "--json-out",
            path: p,
        });
    }
    if let Some(p) = args.sarif_out.as_deref() {
        output_requests.push(OutputRequest {
            flag: "--sarif-out",
            path: p,
        });
    }
    if let Some(p) = args.html_out.as_deref() {
        output_requests.push(OutputRequest {
            flag: "--html-out",
            path: p,
        });
    }
    if let Some(p) = args.markdown_out.as_deref() {
        output_requests.push(OutputRequest {
            flag: "--markdown-out",
            path: p,
        });
    }

    let mode = if args.sch_only {
        LoadMode::Schematic
    } else if args.pcb_only {
        LoadMode::Board
    } else {
        LoadMode::All
    };
    let request = AnalysisRequest {
        target: args.target.as_deref(),
        config: args.config.as_deref(),
        report_root: args.report_root.as_deref(),
        overrides,
        mode,
        as_of: explicit_as_of,
        strict_waivers: args.strict_waivers,
        fail_on: args.fail_on.into(),
        output_requests: &output_requests,
        verbose: args.verbose,
    };
    let analysis = match pipeline::analyze(request, stderr) {
        Ok(analysis) => analysis,
        Err(error) => {
            if let CheckError::Config(config) = &error {
                render_config_error(config, stderr);
            } else {
                let _ = writeln!(stderr, "error: {error}");
            }
            return exit_code::as_exit_code(match error {
                CheckError::Design(
                    KicadLoadError::UnsupportedTarget { .. }
                    | KicadLoadError::Ambiguous { .. }
                    | KicadLoadError::UnknownVariant { .. },
                ) => exit_code::USAGE_OR_CONFIG,
                CheckError::Config(ConfigError::Io { .. })
                | CheckError::Design(_)
                | CheckError::Geometry { .. } => exit_code::IO_OR_PARSE,
                _ => exit_code::USAGE_OR_CONFIG,
            });
        }
    };
    let report = &analysis.report;
    let executed_descriptors = &analysis.options.executed_rules;
    let destinations = &analysis.destinations;

    // Write any requested `--*-out` report files.
    if let Some(json_path) = destinations.get("--json-out") {
        let text = match render_json(report) {
            Ok(s) => s,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        };
        if let Err(err) = write_output_file(json_path, &text) {
            let _ = writeln!(
                stderr,
                "error: failed to write --json-out {}: {err}",
                json_path.display()
            );
            return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
        }
    }

    if let Some(sarif_path) = destinations.get("--sarif-out") {
        let text = match render_sarif(report, executed_descriptors) {
            Ok(s) => s,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        };
        if let Err(err) = write_output_file(sarif_path, &text) {
            let _ = writeln!(
                stderr,
                "error: failed to write --sarif-out {}: {err}",
                sarif_path.display()
            );
            return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
        }
    }

    if let Some(html_path) = destinations.get("--html-out") {
        let text = analysis.html();
        if let Err(err) = write_output_file(html_path, &text) {
            let _ = writeln!(
                stderr,
                "error: failed to write --html-out {}: {err}",
                html_path.display()
            );
            return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
        }
    }

    if let Some(md_path) = destinations.get("--markdown-out") {
        let text = render_markdown(report);
        if let Err(err) = write_output_file(md_path, &text) {
            let _ = writeln!(
                stderr,
                "error: failed to write --markdown-out {}: {err}",
                md_path.display()
            );
            return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
        }
    }

    // Render primary stdout format.
    let rendered = match args.format {
        OutputFormat::Terminal => render_terminal(
            report,
            &TerminalOptions {
                color: resolve_color(args.color, stdout_is_tty),
                quiet: args.quiet,
                stats: analysis.options.stats,
                copper_oz: analysis.options.copper_oz,
            },
        ),
        OutputFormat::Json => match render_json(report) {
            Ok(json) => json,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        },
        OutputFormat::Sarif => match render_sarif(report, executed_descriptors) {
            Ok(sarif) => sarif,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        },
        OutputFormat::Markdown => render_markdown(report),
    };

    if let Err(err) = stdout.write_all(rendered.as_bytes()) {
        let _ = writeln!(stderr, "error: failed to write report to stdout: {err}");
        return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
    }

    if let Some(start) = total_start {
        let _ = writeln!(
            stderr,
            "[verbose] total runtime: {:.2} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }

    match report.summary.status {
        RunStatus::Pass => exit_code::as_exit_code(exit_code::PASS),
        RunStatus::Fail => exit_code::as_exit_code(exit_code::FAIL),
    }
}

#[cfg(test)]
mod report_file_tests {
    use super::*;

    #[test]
    fn updating_a_report_preserves_other_names_for_its_previous_contents() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("previous.txt");
        let current = dir.path().join("current.txt");
        std::fs::write(&archive, "previous").unwrap();
        std::fs::hard_link(&archive, &current).unwrap();
        write_output_file(&current, "current").unwrap();
        assert_eq!(std::fs::read_to_string(&current).unwrap(), "current");
        assert_eq!(std::fs::read_to_string(&archive).unwrap(), "previous");
    }
}
