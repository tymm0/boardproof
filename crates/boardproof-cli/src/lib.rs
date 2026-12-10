//! Full CLI entrypoint, subcommands, configuration resolution, and read-only path safety for `boardproof`.

pub mod commands;
pub mod safety;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use boardproof_config::{
    CliOverrides, ConfigError, EffectiveConfig, Fab, IsoDate, Silkscreen, discover_and_load,
};
use boardproof_kicad::{KicadLoadError, LoadMode, load_design, normalize_posix_path};
use boardproof_report::{
    BoardStats, FailThreshold, HtmlReportOptions, ProjectSummary, RunStatus, TerminalOptions,
    build_report_v1, render_html_with_index, render_json, render_markdown, render_sarif,
    render_terminal,
};
use boardproof_rules::{
    AnalysisContext, DfmEngine, ReturnPathEngine, RuleDescriptor, RunMetadata, SemanticEngine,
    SpatialIndex, ThermalEngine, VerificationEngine, run_engines_with_config,
};
use clap::{Args, Parser, Subcommand, ValueEnum};
use miette::{GraphicalReportHandler, GraphicalTheme};

use crate::safety::{OutputRequest, collect_protected_inputs, validate_output_paths};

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

fn current_utc_iso_date() -> IsoDate {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    IsoDate::from_unix_days(days)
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

fn report_path(path: &Path, root: &Path) -> String {
    let absolute = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let common = absolute
        .components()
        .zip(root.components())
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        // An external input on another Windows volume has no relative path.
        return path
            .file_name()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    }
    let mut relative = PathBuf::new();
    for _ in root.components().skip(common) {
        relative.push("..");
    }
    relative.extend(absolute.components().skip(common));
    normalize_posix_path(&relative)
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

    // 1. Validate `--as-of` strictly before doing anything else.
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

    // 2. Discover & validate `boardproof.toml` BEFORE finalizing multi-project directory discovery.
    let raw_target = args.target.as_deref().unwrap_or_else(|| Path::new("."));
    let loaded_cfg = match discover_and_load(args.config.as_deref(), raw_target) {
        Ok(loaded) => loaded,
        Err(err) => {
            render_config_error(&err, stderr);
            return match err {
                ConfigError::Io { .. } => exit_code::as_exit_code(exit_code::IO_OR_PARSE),
                ConfigError::NotFound { .. }
                | ConfigError::Validation(_)
                | ConfigError::InvalidOverride { .. } => {
                    exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG)
                }
            };
        }
    };

    if args.verbose {
        match loaded_cfg.source.path() {
            Some(path) => {
                let _ = writeln!(stderr, "[verbose] loaded config: {}", path.display());
            }
            None => {
                let _ = writeln!(stderr, "[verbose] using built-in default configuration");
            }
        }
    }

    // A configured entry can disambiguate the requested directory within its scope.
    let effective_target: PathBuf = match loaded_cfg.resolved_project_entry() {
        Some(config_entry) => {
            let explicit_target_wins = args.target.is_some()
                && (!raw_target.is_dir()
                    || !safety::canonicalize_best_effort(&config_entry)
                        .starts_with(safety::canonicalize_best_effort(raw_target)));
            if explicit_target_wins {
                if args.verbose && config_entry != raw_target {
                    let _ = writeln!(
                        stderr,
                        "[verbose] explicit CLI target `{}` overrides [project].entry `{}`",
                        raw_target.display(),
                        config_entry.display()
                    );
                }
                raw_target.to_path_buf()
            } else {
                if args.verbose {
                    let _ = writeln!(
                        stderr,
                        "[verbose] selected target from [project].entry: {}",
                        config_entry.display()
                    );
                }
                if !config_entry.is_file() {
                    let _ = writeln!(
                        stderr,
                        "error: configured project entry does not exist: {}",
                        config_entry.display()
                    );
                    return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
                }
                config_entry
            }
        }
        None => raw_target.to_path_buf(),
    };

    // 4. Merge CLI overrides onto parsed config.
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

    // 5. Enforce Read-Only Output Path Safety BEFORE opening or mutating any file.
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

    let protected_inputs = collect_protected_inputs(&effective_target, loaded_cfg.source.path());
    if let Err(err) = validate_output_paths(&output_requests, &protected_inputs) {
        let _ = writeln!(stderr, "error: {err}");
        return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
    }

    // 6. Load KiCad design target (strictly read-only).
    let parse_start = args.verbose.then(Instant::now);
    let mode = if args.sch_only {
        LoadMode::Schematic
    } else if args.pcb_only {
        LoadMode::Board
    } else {
        LoadMode::All
    };
    let mut graph = match load_design(
        &effective_target,
        mode,
        args.variant
            .as_deref()
            .or(loaded_cfg.config.project.variant.as_deref()),
    ) {
        Ok(g) => g,
        Err(e) => {
            let _ = writeln!(stderr, "error: {e}");
            return exit_code::as_exit_code(match e {
                KicadLoadError::UnsupportedTarget { .. }
                | KicadLoadError::Ambiguous { .. }
                | KicadLoadError::UnknownVariant { .. } => exit_code::USAGE_OR_CONFIG,
                _ => exit_code::IO_OR_PARSE,
            });
        }
    };
    let outer_nm = graph
        .stackup
        .copper
        .iter()
        .filter(|(layer, cu)| matches!(layer.as_str(), "F.Cu" | "B.Cu") && !cu.inferred)
        .map(|(_, cu)| cu.thickness_nm)
        .max();
    let config = match EffectiveConfig::resolve_for_board(
        &loaded_cfg.config,
        &overrides,
        graph.metadata.copper_layers,
        outer_nm,
    ) {
        Ok(cfg) => cfg,
        Err(err) => {
            render_config_error(&err, stderr);
            return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
        }
    };

    for warning in &graph.warnings {
        let _ = writeln!(stderr, "warning: {warning}");
    }
    let mut all_inputs = protected_inputs;
    all_inputs.extend(graph.schematic_files.iter().map(PathBuf::from));
    let destinations = match safety::checked_destinations(&output_requests, &all_inputs) {
        Ok(paths) => paths,
        Err(err) => {
            let _ = writeln!(stderr, "error: {err}");
            return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
        }
    };
    // Keep actual input paths through the output-identity checks above.
    if let Some(root) = args.report_root.as_ref().filter(|root| !root.is_dir()) {
        let _ = writeln!(
            stderr,
            "error: --report-root must be a directory: {}",
            root.display()
        );
        return exit_code::as_exit_code(exit_code::USAGE_OR_CONFIG);
    }
    let config_dir = loaded_cfg.source.path().map(|p| {
        p.parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    });
    let report_root = args
        .report_root
        .as_deref()
        .or(config_dir)
        .unwrap_or_else(|| {
            if effective_target.is_absolute() {
                if effective_target.is_dir() {
                    effective_target.as_path()
                } else {
                    effective_target.parent().unwrap_or(Path::new("."))
                }
            } else {
                Path::new(".")
            }
        });
    let report_root = std::fs::canonicalize(report_root).unwrap_or_else(|_| report_root.to_owned());
    let sheet_paths: std::collections::BTreeMap<_, _> = graph
        .schematic_files
        .iter()
        .map(|file| (file.clone(), report_path(Path::new(file), &report_root)))
        .collect();
    for component in &mut graph.components {
        component.file.clone_from(&sheet_paths[&component.file]);
    }
    for file in &mut graph.schematic_files {
        *file = sheet_paths[file].clone();
    }
    graph.metadata.entry = report_path(Path::new(&graph.metadata.entry), &report_root);

    for (name, net) in &mut graph.nets {
        if let Some(annotation) = config.nets.get(name) {
            use boardproof_config::NetRoleConfig as ConfigRole;
            use boardproof_kicad::NetRole;
            if let Some(role) = annotation.role {
                net.role = match role {
                    ConfigRole::Power => NetRole::PowerRail,
                    ConfigRole::Ground => NetRole::Ground,
                    ConfigRole::Clock => NetRole::Clock,
                    ConfigRole::Signal => NetRole::Signal,
                    ConfigRole::DiffPair => NetRole::HighSpeedGeneric,
                    ConfigRole::I2c => match net.role {
                        NetRole::I2cSda | NetRole::I2cScl => net.role,
                        _ => NetRole::I2c,
                    },
                    ConfigRole::Usb => match net.role {
                        NetRole::UsbDp | NetRole::UsbDm | NetRole::UsbCc => net.role,
                        _ => NetRole::Usb,
                    },
                };
            }
            net.apply_voltage(annotation.voltage_v, annotation.max_voltage_v);
        }
    }

    for c in &mut graph.components {
        if let Some(override_) = config.components.get(&c.reference) {
            if override_.usb_c_role.is_some() {
                c.role = boardproof_kicad::ComponentRole::UsbC;
            }
            if override_.inductive_load == Some(true)
                && c.role == boardproof_kicad::ComponentRole::Unknown
            {
                c.role = boardproof_kicad::ComponentRole::RelayOrSolenoid;
            }
        }
    }
    let spatial = match SpatialIndex::build(&graph) {
        Ok(index) => index,
        Err(error) => {
            let _ = writeln!(
                stderr,
                "error: failed to analyze geometry in {}: {error}",
                effective_target.display()
            );
            return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
        }
    };
    spatial.update_zone_metadata(&mut graph);

    if let Some(start) = parse_start {
        let _ = writeln!(
            stderr,
            "[verbose] ingestion + spatial index: {:.2} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }

    // 7. Determine deterministic effective date for waiver expiry.
    let as_of_date = match explicit_as_of {
        Some(d) => Some(d.to_string()),
        None if config.has_dated_waivers() => Some(current_utc_iso_date().to_string()),
        None => None,
    };

    let run = RunMetadata {
        as_of_date,
        strict_waivers: args.strict_waivers,
        config_file: loaded_cfg
            .source
            .path()
            .map(|p| report_path(p, &report_root)),
    };
    let ctx = AnalysisContext {
        graph: &graph,
        spatial: &spatial,
        config: &config,
        run: &run,
    };

    // 8. Run enabled verification engines + rule filtering + waiver application.
    let rules_start = args.verbose.then(Instant::now);
    let engines: [&dyn VerificationEngine; 4] = [
        &SemanticEngine,
        &DfmEngine,
        &ReturnPathEngine,
        &ThermalEngine,
    ];
    let executed_descriptors: Vec<RuleDescriptor> = engines
        .iter()
        .filter(|e| {
            config.is_engine_enabled(e.id())
                || e.rule_descriptors()
                    .iter()
                    .any(|d| config.force_enabled_rules.contains(d.id))
        })
        .flat_map(|e| e.rule_descriptors().iter().cloned())
        .filter(|d| config.is_rule_enabled(d.id, d.engine))
        .collect();

    let diagnostics = run_engines_with_config(&engines, &ctx);

    if let Some(start) = rules_start {
        let _ = writeln!(
            stderr,
            "[verbose] verification engines + waivers: {:.2} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }

    // 9. Build canonical ReportV1.
    let mut project = ProjectSummary::from_metadata(&graph.metadata, config.fab_profiles.clone());
    project.fab = config.fab.map(|fab| fab.as_str().to_owned());
    project.fab_note.clone_from(&config.fab_note);
    if !config.fab_profiles.is_empty() || config.fab.is_some() {
        project.silkscreen = Some(config.silkscreen.as_str().to_owned());
    }
    for rule in boardproof_rules::all_rule_catalog()
        .iter()
        .filter(|r| !r.is_meta())
    {
        let reason = if graph.schematic_files.is_empty()
            && matches!(rule.domain.as_str(), "schematic" | "cross-domain")
        {
            Some("missing schematic")
        } else if graph.metadata.copper_layers == 0
            && (rule.domain.as_str() == "pcb" || matches!(rule.id, "EE-002" | "EE-004" | "EE-012"))
        {
            Some("missing pcb")
        } else if rule.engine == "rp" {
            project.return_path_skip_reason.as_deref()
        } else {
            None
        };
        if let Some(reason) = reason {
            project
                .skipped_rules
                .insert(rule.id.to_owned(), reason.into());
        }
    }
    if graph.metadata.copper_layers > 0 {
        for id in DfmEngine::skipped_profile_rules(&ctx) {
            project
                .skipped_rules
                .insert(id.into(), "no applicable fab profile".into());
        }
    }
    project.record_engine_coverage(&executed_descriptors);
    let report = build_report_v1(project, diagnostics, args.fail_on.into());
    let board_stats = BoardStats::from_graph(&graph);
    let copper_oz = infer_copper_oz_label(&graph);

    // 10. Write any requested `--*-out` report files.
    if let Some(json_path) = destinations.get("--json-out") {
        let text = match render_json(&report) {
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
        let text = match render_sarif(&report, &executed_descriptors) {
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
        let html_options = HtmlReportOptions {
            stats: Some(board_stats),
            copper_oz: copper_oz.clone(),
            executed_rules: executed_descriptors.clone(),
        };
        let text = render_html_with_index(&report, &graph, &spatial, &html_options);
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
        let text = render_markdown(&report);
        if let Err(err) = write_output_file(md_path, &text) {
            let _ = writeln!(
                stderr,
                "error: failed to write --markdown-out {}: {err}",
                md_path.display()
            );
            return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
        }
    }

    // 11. Render primary stdout format.
    let rendered = match args.format {
        OutputFormat::Terminal => render_terminal(
            &report,
            &TerminalOptions {
                color: resolve_color(args.color, stdout_is_tty),
                quiet: args.quiet,
                stats: Some(board_stats),
                copper_oz,
            },
        ),
        OutputFormat::Json => match render_json(&report) {
            Ok(json) => json,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        },
        OutputFormat::Sarif => match render_sarif(&report, &executed_descriptors) {
            Ok(sarif) => sarif,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return exit_code::as_exit_code(exit_code::IO_OR_PARSE);
            }
        },
        OutputFormat::Markdown => render_markdown(&report),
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

fn infer_copper_oz_label(graph: &boardproof_kicad::DesignGraph) -> Option<String> {
    let fcu = graph.stackup.copper.get("F.Cu")?;
    match fcu.thickness_nm {
        17_000..=19_000 => Some("0.5oz".to_owned()),
        33_000..=37_000 => Some("1oz".to_owned()),
        68_000..=72_000 => Some("2oz".to_owned()),
        nm if nm > 0 => Some(format!("{}um", nm / 1_000)),
        _ => None,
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
