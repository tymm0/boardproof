//! Shared, read-only verification of saved KiCad designs.
//!
//! Desktop callers supply a saved board and receive the same typed diagnostics
//! and standalone HTML as the CLI. No CLI process, output file or JSON bridge
//! is involved. Only the CLI adapter may request report destinations.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use boardproof_config::{
    CliOverrides, ConfigError, EffectiveConfig, Fab, IsoDate, Silkscreen, discover_and_load,
};
use boardproof_kicad::{DesignGraph, KicadLoadError, LoadMode, load_design, normalize_posix_path};
use boardproof_report::{
    BoardStats, FailThreshold, HtmlReportOptions, ProjectSummary, ReportV1, build_report_v1,
    render_html_with_index,
};
use boardproof_rules::{
    AnalysisContext, DfmEngine, ReturnPathEngine, RuleDescriptor, RunMetadata, SemanticEngine,
    SpatialIndex, ThermalEngine, VerificationEngine, run_engines_with_config,
};

use crate::safety::{
    self, OutputRequest, PathSafetyError, collect_protected_inputs, validate_output_paths,
};

/// A saved board and optional overrides. Leave overrides unset to use project settings.
#[derive(Debug, Clone)]
pub struct CheckRequest {
    pub board: PathBuf,
    pub fab: Option<Fab>,
    pub fab_profile: Option<String>,
    pub silkscreen: Option<Silkscreen>,
}

/// A completed check, including when findings exceed the failure threshold.
#[derive(Debug)]
pub struct CheckResult {
    pub report: ReportV1,
    pub html: String,
    /// Input compatibility warnings also printed by the CLI on stderr.
    pub warnings: Vec<String>,
}

/// A check that could not run. A failing board is a successful check, not an error.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Design(#[from] KicadLoadError),
    #[error(transparent)]
    Output(#[from] PathSafetyError),
    #[error("configured project entry does not exist: {}", .0.display())]
    MissingEntry(PathBuf),
    #[error("--report-root must be a directory: {}", .0.display())]
    InvalidReportRoot(PathBuf),
    #[error("failed to analyze geometry in {}: {reason}", path.display())]
    Geometry { path: PathBuf, reason: &'static str },
    #[error("choose either a manufacturer or an explicit fabricator profile")]
    ConflictingFab,
}

/// Evaluate a saved design and its linked schematic, without writing any files.
pub fn verify(request: CheckRequest) -> Result<CheckResult, CheckError> {
    if request.fab.is_some() && request.fab_profile.is_some() {
        return Err(CheckError::ConflictingFab);
    }
    let analysis = analyze(
        AnalysisRequest {
            target: Some(&request.board),
            config: None,
            report_root: None,
            overrides: CliOverrides {
                fab: request.fab,
                fab_profiles: request
                    .fab_profile
                    .map(|ids| ids.split(',').map(str::to_owned).collect()),
                silkscreen: request.silkscreen,
                ..CliOverrides::default()
            },
            mode: LoadMode::All,
            as_of: None,
            strict_waivers: false,
            fail_on: FailThreshold::Error,
            output_requests: &[],
            verbose: false,
        },
        &mut std::io::sink(),
    )?;
    Ok(CheckResult {
        html: analysis.html(),
        report: analysis.report,
        warnings: analysis.graph.warnings,
    })
}

/// Common analysis inputs after CLI or editor-specific option handling.
pub(super) struct AnalysisRequest<'a> {
    pub target: Option<&'a Path>,
    pub config: Option<&'a Path>,
    pub report_root: Option<&'a Path>,
    pub overrides: CliOverrides,
    pub mode: LoadMode,
    pub as_of: Option<IsoDate>,
    pub strict_waivers: bool,
    pub fail_on: FailThreshold,
    pub output_requests: &'a [OutputRequest<'a>],
    pub verbose: bool,
}

/// Keep the existing geometry index available for lazy HTML rendering.
pub(super) struct Analysis {
    pub report: ReportV1,
    pub options: HtmlReportOptions,
    pub destinations: BTreeMap<&'static str, PathBuf>,
    graph: DesignGraph,
    spatial: SpatialIndex,
}

impl Analysis {
    pub fn html(&self) -> String {
        render_html_with_index(&self.report, &self.graph, &self.spatial, &self.options)
    }
}

fn current_utc_iso_date() -> IsoDate {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    IsoDate::from_unix_days(days)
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

pub(super) fn analyze(
    args: AnalysisRequest<'_>,
    stderr: &mut impl Write,
) -> Result<Analysis, CheckError> {
    // Load the project configuration before resolving an ambiguous directory.
    let raw_target = args.target.unwrap_or_else(|| Path::new("."));
    let loaded_cfg = discover_and_load(args.config, raw_target)?;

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
                    return Err(CheckError::MissingEntry(config_entry));
                }
                config_entry
            }
        }
        None => raw_target.to_path_buf(),
    };

    // Validate destinations both before ingestion and after discovering all sheets.
    let protected_inputs = collect_protected_inputs(&effective_target, loaded_cfg.source.path());
    validate_output_paths(args.output_requests, &protected_inputs)?;

    let parse_start = args.verbose.then(Instant::now);
    let mut graph = load_design(
        &effective_target,
        args.mode,
        args.overrides
            .variant
            .as_deref()
            .or(loaded_cfg.config.project.variant.as_deref()),
    )?;
    let outer_nm = graph
        .stackup
        .copper
        .iter()
        .filter(|(layer, cu)| matches!(layer.as_str(), "F.Cu" | "B.Cu") && !cu.inferred)
        .map(|(_, cu)| cu.thickness_nm)
        .max();
    let config = EffectiveConfig::resolve_for_board(
        &loaded_cfg.config,
        &args.overrides,
        graph.metadata.copper_layers,
        outer_nm,
    )?;

    for warning in &graph.warnings {
        let _ = writeln!(stderr, "warning: {warning}");
    }
    let mut all_inputs = protected_inputs;
    all_inputs.extend(graph.schematic_files.iter().map(PathBuf::from));
    let destinations = safety::checked_destinations(args.output_requests, &all_inputs)?;
    // Keep actual input paths through the output-identity checks above.
    if let Some(root) = args.report_root.filter(|root| !root.is_dir()) {
        return Err(CheckError::InvalidReportRoot(root.to_owned()));
    }
    let config_dir = loaded_cfg.source.path().map(|p| {
        p.parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    });
    let report_root = args.report_root.or(config_dir).unwrap_or_else(|| {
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
    let spatial = SpatialIndex::build(&graph).map_err(|reason| CheckError::Geometry {
        path: effective_target,
        reason,
    })?;
    spatial.update_zone_metadata(&mut graph);

    if let Some(start) = parse_start {
        let _ = writeln!(
            stderr,
            "[verbose] ingestion + spatial index: {:.2} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }

    // Determine deterministic effective date for waiver expiry.
    let as_of_date = match args.as_of {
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

    // Run enabled verification engines + rule filtering + waiver application.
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

    // Build canonical ReportV1.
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
    Ok(Analysis {
        report: build_report_v1(project, diagnostics, args.fail_on),
        options: HtmlReportOptions {
            stats: Some(BoardStats::from_graph(&graph)),
            copper_oz: infer_copper_oz_label(&graph),
            executed_rules: executed_descriptors,
        },
        graph,
        spatial,
        destinations,
    })
}
