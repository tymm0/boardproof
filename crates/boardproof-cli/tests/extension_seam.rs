//! End-to-end acceptance tests for the BoardProof composable extension seam.
//!
//! Covers all Tier 1 extension-seam invariants using strictly generic synthetic engines:
//! 1. Order independence and multi-thread parallelism determinism (`[A, B]` vs `[B, A]`)
//! 2. Deterministic registration and runtime contract rejection (`EngineContractError` -> Exit 3)
//! 3. Typed config extension validation with original source spans and JSON Schema parity
//! 4. Rule-set, casing, `enabled`/`severity`, `DFM-PROFILE`, `"*"`, and trailing-star waivers
//! 5. CLI subcommands (`list-rules`, `explain`, `fab-profiles`, `schema`, dynamic `--engines`)
//! 6. Engine coverage, `executed_rules()`, schematic-only `DFM-PROFILE`, and `ee004_no_protection`
//! 7. Waiver-audit `"config"` bucket isolation from HTML filter controls
//! 8. Zero-regression equivalence of `HostConfig::core()` against standard CLI entrypoints

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use boardproof_cli::pipeline::{AnalysisRequest, CheckError, analyze_with_host};
use boardproof_cli::{HostConfig, HostConfigError, exit_code, run_from, run_from_with_host};
use boardproof_config::{
    CliOverrides, ConfigRegistryError, EffectiveConfig, ExtensionSectionSpec, Fab, FabProfile,
    RuleExtensionSpec, builtin_fab_profiles, find_builtin_profile,
    load_config_from_str_with_registry,
};
use boardproof_kicad::LoadMode;
use boardproof_report::{EngineCoverage, FailThreshold, ReportV1, ToolInfo};
use boardproof_rules::{
    AnalysisContext, Confidence, Diagnostic, EngineContractError, FingerprintInput, Location,
    MetricValue, RegistryError, RuleCatalogEntry, RuleDescriptor, RuleDomain, RuleSkip,
    RuleSkipKind, Severity, VerificationEngine, compute_fingerprint,
};
use schemars::JsonSchema;
use serde::Deserialize;

fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(rel)
}

fn exit_u8(code: ExitCode) -> u8 {
    // ExitCode doesn't expose its inner integer directly on stable; compare against known constants.
    for candidate in [
        exit_code::PASS,
        exit_code::FAIL,
        exit_code::USAGE_OR_CONFIG,
        exit_code::IO_OR_PARSE,
    ] {
        if code == exit_code::as_exit_code(candidate) {
            return candidate;
        }
    }
    255
}

fn run_host_cli(host: &HostConfig, args: &[&str]) -> (u8, String, String) {
    let mut full = vec!["boardproof"];
    full.extend_from_slice(args);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_from_with_host(full, &mut out, &mut err, host);
    (
        exit_u8(code),
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

// ── Typed extension configs used across acceptance tests ─────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AlphaSectionConfig {
    #[serde(default = "default_alpha_limit")]
    max_distance_mm: f64,
    #[serde(default)]
    nested: Option<AlphaNestedConfig>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AlphaNestedConfig {
    strict_mode: bool,
}

fn default_alpha_limit() -> f64 {
    2.5
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AlphaRuleParams {
    #[serde(default)]
    threshold_mm: Option<f64>,
}

fn alpha_section_spec() -> ExtensionSectionSpec {
    ExtensionSectionSpec::from_typed::<AlphaSectionConfig, _>("alpha_ext", |cfg, ctx| {
        if !cfg.max_distance_mm.is_finite() || cfg.max_distance_mm <= 0.0 {
            let span = ctx.locate_span(&[], None, "max_distance_mm", true);
            let (line, col) = ctx.line_col(span.start);
            return Err(ctx.error(
                span,
                format!("alpha_ext.max_distance_mm must be > 0.0 (line {line}, column {col})"),
                "expected > 0.0",
                None,
            ));
        }
        Ok(())
    })
    .expect("valid alpha section spec")
}

fn alpha_rule_spec() -> RuleExtensionSpec {
    RuleExtensionSpec::from_typed::<AlphaRuleParams, _>("ALP-001", |params, ctx| {
        if let Some(v) = params.threshold_mm {
            if !v.is_finite() || v <= 0.0 {
                let span = ctx.locate_span(&[], None, "threshold_mm", true);
                let (line, col) = ctx.line_col(span.start);
                return Err(ctx.error(
                    span,
                    format!(
                        "rules.\"ALP-001\".threshold_mm must be > 0.0 (line {line}, column {col})"
                    ),
                    "expected > 0.0",
                    None,
                ));
            }
        }
        Ok(())
    })
    .expect("valid alpha rule spec")
}

// ── Synthetic external engines ───────────────────────────────────────────────────────────────────

const ALPHA_CATALOG: &[RuleCatalogEntry] = &[
    RuleCatalogEntry {
        id: "ALP-001",
        engine: "alpha",
        engine_name: "Alpha Synthetic Engine",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Synthetic alpha geometry audit",
        rationale: "Verifies custom engine integration and threshold override plumbing.",
        detection: "Emits one deterministic warning when a PCB is present.",
        thresholds_and_equations: "threshold_mm > 0.0 (default 2.5 mm).",
        remediation: "Adjust alpha threshold or waive ALP-001.",
        config_example: "[alpha_ext]\nmax_distance_mm = 2.5\n\n[rules.\"ALP-001\"]\nthreshold_mm = 1.5",
    },
    RuleCatalogEntry {
        id: "ALP-002",
        engine: "alpha",
        engine_name: "Alpha Synthetic Engine",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Info,
        confidence: Confidence::High,
        summary: "Synthetic alpha secondary check",
        rationale: "Exercises partial-skip coverage when only one rule in an engine skips.",
        detection: "Skips automatically on 2-layer boards to validate partial coverage.",
        thresholds_and_equations: "Applies only to boards with > 2 copper layers.",
        remediation: "No action required on 2-layer boards.",
        config_example: "[rules.\"ALP-002\"]\nseverity = \"info\"",
    },
];

const ALPHA_DESCRIPTORS: &[RuleDescriptor] = &[
    RuleDescriptor {
        id: "ALP-001",
        engine: "alpha",
        default_severity: Severity::Warning,
        summary: "Synthetic alpha geometry audit (descriptor)",
        description: "Descriptor text intentionally differs from catalog summary to test 1:1 parity.",
    },
    RuleDescriptor {
        id: "ALP-002",
        engine: "alpha",
        default_severity: Severity::Info,
        summary: "Synthetic alpha secondary check",
        description: "Applies only to boards with > 2 copper layers.",
    },
];

struct AlphaEngine {
    emit_findings: bool,
    skip_alp002_on_2l: bool,
}

impl VerificationEngine for AlphaEngine {
    fn id(&self) -> &'static str {
        "alpha"
    }

    fn display_name(&self) -> &'static str {
        "Alpha Synthetic Engine"
    }

    fn rule_descriptors(&self) -> &[RuleDescriptor] {
        ALPHA_DESCRIPTORS
    }

    fn catalog_entries(&self) -> &[RuleCatalogEntry] {
        ALPHA_CATALOG
    }

    fn skipped_rules(&self, ctx: &AnalysisContext<'_>) -> BTreeMap<String, RuleSkip> {
        let mut skips = BTreeMap::new();
        if ctx.graph.metadata.copper_layers == 0 {
            skips.insert("ALP-001".to_owned(), RuleSkip::full("missing pcb"));
            skips.insert("ALP-002".to_owned(), RuleSkip::full("missing pcb"));
        } else if self.skip_alp002_on_2l && ctx.graph.metadata.copper_layers <= 2 {
            skips.insert("ALP-002".to_owned(), RuleSkip::full("requires >2 layers"));
        }
        skips
    }

    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        if !self.emit_findings || ctx.graph.metadata.copper_layers == 0 {
            return Vec::new();
        }
        let section_limit = ctx
            .config
            .extension_as::<AlphaSectionConfig>("alpha_ext")
            .ok()
            .flatten()
            .map_or(2.5, |s| s.max_distance_mm);
        let rule_threshold = ctx
            .config
            .rules
            .get("ALP-001")
            .and_then(|ov| ov.extra_as::<AlphaRuleParams>().ok())
            .and_then(|p| p.threshold_mm)
            .unwrap_or(section_limit);

        let mut metrics = BTreeMap::new();
        metrics.insert(
            "threshold_mm".to_owned(),
            MetricValue::Float(rule_threshold),
        );
        let fp = compute_fingerprint(&FingerprintInput {
            rule_id: "ALP-001",
            subtype: "synthetic_gap",
            refs: &[],
            nets: &[],
            item_keys: &["alpha:1".to_owned()],
            scope: "F.Cu",
            x_nm: Some(10_000_000),
            y_nm: Some(20_000_000),
        });
        vec![Diagnostic {
            fingerprint: fp,
            rule_id: "ALP-001".to_owned(),
            subtype: "synthetic_gap".to_owned(),
            engine: "alpha".to_owned(),
            severity: Severity::Warning,
            confidence: Confidence::Exact,
            title: "Synthetic alpha check finding".to_owned(),
            message: format!("Evaluated with threshold {rule_threshold:.2} mm."),
            remediation: "Review alpha geometry.".to_owned(),
            location: Location::from_nm(
                ctx.graph.metadata.entry.clone(),
                Some(1),
                "F.Cu",
                Some(10_000_000),
                Some(20_000_000),
            ),
            related_locations: Vec::new(),
            overlay_geometry: Vec::new(),
            kicad_uuids: Vec::new(),
            metrics,
            refs: Vec::new(),
            nets: Vec::new(),
            waiver: None,
        }]
    }
}

const BETA_CATALOG: &[RuleCatalogEntry] = &[RuleCatalogEntry {
    id: "BET-001",
    engine: "beta",
    engine_name: "Beta Synthetic Engine",
    domain: RuleDomain::Pcb,
    default_severity: Severity::Info,
    confidence: Confidence::Exact,
    summary: "Synthetic beta quiet audit",
    rationale: "Verifies order independence and zero-finding engine reporting.",
    detection: "Optionally emits one deterministic info finding.",
    thresholds_and_equations: "No tunable parameters.",
    remediation: "No action required.",
    config_example: "[rules.\"BET-001\"]\nseverity = \"info\"",
}];

const BETA_DESCRIPTORS: &[RuleDescriptor] = &[RuleDescriptor {
    id: "BET-001",
    engine: "beta",
    default_severity: Severity::Info,
    summary: "Synthetic beta quiet audit",
    description: "Verifies order independence and zero-finding engine reporting.",
}];

struct BetaEngine {
    emit_finding: bool,
}

impl VerificationEngine for BetaEngine {
    fn id(&self) -> &'static str {
        "beta"
    }

    fn display_name(&self) -> &'static str {
        "Beta Synthetic Engine"
    }

    fn rule_descriptors(&self) -> &[RuleDescriptor] {
        BETA_DESCRIPTORS
    }

    fn catalog_entries(&self) -> &[RuleCatalogEntry] {
        BETA_CATALOG
    }

    fn skipped_rules(&self, ctx: &AnalysisContext<'_>) -> BTreeMap<String, RuleSkip> {
        let mut skips = BTreeMap::new();
        if ctx.graph.metadata.copper_layers == 0 {
            skips.insert("BET-001".to_owned(), RuleSkip::full("missing pcb"));
        }
        skips
    }

    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        if !self.emit_finding || ctx.graph.metadata.copper_layers == 0 {
            return Vec::new();
        }
        let fp = compute_fingerprint(&FingerprintInput {
            rule_id: "BET-001",
            subtype: "synthetic_beta",
            refs: &[],
            nets: &[],
            item_keys: &["beta:1".to_owned()],
            scope: "B.Cu",
            x_nm: Some(5_000_000),
            y_nm: Some(6_000_000),
        });
        vec![Diagnostic {
            fingerprint: fp,
            rule_id: "BET-001".to_owned(),
            subtype: "synthetic_beta".to_owned(),
            engine: "beta".to_owned(),
            severity: Severity::Info,
            confidence: Confidence::Exact,
            title: "Synthetic beta notice".to_owned(),
            message: "Beta rule evaluated cleanly.".to_owned(),
            remediation: "Informational notice.".to_owned(),
            location: Location::from_nm(
                ctx.graph.metadata.entry.clone(),
                Some(2),
                "B.Cu",
                Some(5_000_000),
                Some(6_000_000),
            ),
            related_locations: Vec::new(),
            overlay_geometry: Vec::new(),
            kicad_uuids: Vec::new(),
            metrics: BTreeMap::new(),
            refs: Vec::new(),
            nets: Vec::new(),
            waiver: None,
        }]
    }
}

fn extra_6l_profile() -> FabProfile {
    let mut profile = find_builtin_profile("jlcpcb-4l-1oz").expect("core 4l profile");
    profile.id = "jlcpcb-6l-1oz".to_owned();
    profile.display_name = "JLCPCB 6L 1oz (Extended)".to_owned();
    profile.applicable_layers = vec![6];
    profile
}

// ── 1. Order independence & parallel determinism ─────────────────────────────────────────────────

#[test]
fn reversed_external_engine_registration_order_is_byte_identical_across_all_formats() {
    let host_ab = HostConfig::builder()
        .with_engine(Box::new(AlphaEngine {
            emit_findings: true,
            skip_alp002_on_2l: true,
        }))
        .with_engine(Box::new(BetaEngine { emit_finding: true }))
        .build()
        .expect("host AB");
    let host_ba = HostConfig::builder()
        .with_engine(Box::new(BetaEngine { emit_finding: true }))
        .with_engine(Box::new(AlphaEngine {
            emit_findings: true,
            skip_alp002_on_2l: true,
        }))
        .build()
        .expect("host BA");

    let target = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let target_str = target.to_str().unwrap();

    for fmt in ["json", "sarif", "markdown", "terminal"] {
        let (code_ab, out_ab, err_ab) = run_host_cli(
            &host_ab,
            &["check", target_str, "--format", fmt, "--color", "never"],
        );
        let (code_ba, out_ba, err_ba) = run_host_cli(
            &host_ba,
            &["check", target_str, "--format", fmt, "--color", "never"],
        );
        assert_eq!(code_ab, code_ba, "exit code mismatch for {fmt}: {err_ab}");
        assert_eq!(out_ab, out_ba, "byte mismatch for {fmt}");
        assert_eq!(err_ab, err_ba, "stderr mismatch for {fmt}");
    }

    // HTML output must also be byte-identical across registration order.
    let dir = tempfile::tempdir().unwrap();
    let html_ab = dir.path().join("ab.html");
    let html_ba = dir.path().join("ba.html");
    let (c1, _, e1) = run_host_cli(
        &host_ab,
        &[
            "check",
            target_str,
            "--format",
            "json",
            "--html-out",
            html_ab.to_str().unwrap(),
        ],
    );
    let (c2, _, e2) = run_host_cli(
        &host_ba,
        &[
            "check",
            target_str,
            "--format",
            "json",
            "--html-out",
            html_ba.to_str().unwrap(),
        ],
    );
    assert_eq!(c1, c2, "{e1} vs {e2}");
    let html_text_ab = std::fs::read_to_string(&html_ab).unwrap();
    let html_text_ba = std::fs::read_to_string(&html_ba).unwrap();
    assert_eq!(html_text_ab, html_text_ba);
    assert!(html_text_ab.contains(r#"data-filter-engine="alpha""#));
    assert!(html_text_ab.contains(r#"data-filter-engine="beta""#));
    assert!(html_text_ab.contains("Rules (36)"));
    assert!(html_text_ab.contains("Rule Pass/Fail Matrix (36 Rules)"));

    // Verify parallel determinism across 1-thread vs 4-thread rayon pools (including HTML/SVG).
    let pool_1 = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let pool_4 = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap();
    for fmt in ["json", "sarif", "markdown", "terminal"] {
        let (_, out_1, _) = pool_1.install(|| {
            run_host_cli(
                &host_ab,
                &["check", target_str, "--format", fmt, "--color", "never"],
            )
        });
        let (_, out_4, _) = pool_4.install(|| {
            run_host_cli(
                &host_ba,
                &["check", target_str, "--format", fmt, "--color", "never"],
            )
        });
        assert_eq!(out_1, out_4, "1-thread vs 4-thread mismatch for {fmt}");
    }
    let html_t1 = dir.path().join("t1.html");
    let html_t4 = dir.path().join("t4.html");
    pool_1.install(|| {
        let (code, _, err) = run_host_cli(
            &host_ab,
            &[
                "check",
                target_str,
                "--format",
                "json",
                "--html-out",
                html_t1.to_str().unwrap(),
            ],
        );
        assert!(code <= exit_code::FAIL, "1-thread html failed: {err}");
    });
    pool_4.install(|| {
        let (code, _, err) = run_host_cli(
            &host_ba,
            &[
                "check",
                target_str,
                "--format",
                "json",
                "--html-out",
                html_t4.to_str().unwrap(),
            ],
        );
        assert!(code <= exit_code::FAIL, "4-thread html failed: {err}");
    });
    assert_eq!(
        std::fs::read_to_string(&html_t1).unwrap(),
        std::fs::read_to_string(&html_t4).unwrap(),
        "1-thread vs 4-thread mismatch for html"
    );
}

// ── 2. Deterministic registration & runtime contract rejection ───────────────────────────────────

struct BadEngine {
    id: &'static str,
    descriptors: &'static [RuleDescriptor],
    catalog: &'static [RuleCatalogEntry],
    mode: BadRuntimeMode,
}

#[derive(Clone, Copy)]
enum BadRuntimeMode {
    Clean,
    ForeignDiagEngine,
    UnregisteredDiagRule,
    ForeignSkipRule,
    MetaSkipRule,
    FullSkipEmitsDiag,
}

impl VerificationEngine for BadEngine {
    fn id(&self) -> &'static str {
        self.id
    }

    fn display_name(&self) -> &'static str {
        "Bad Synthetic Engine"
    }

    fn rule_descriptors(&self) -> &[RuleDescriptor] {
        self.descriptors
    }

    fn catalog_entries(&self) -> &[RuleCatalogEntry] {
        self.catalog
    }

    fn skipped_rules(&self, _ctx: &AnalysisContext<'_>) -> BTreeMap<String, RuleSkip> {
        let mut skips = BTreeMap::new();
        match self.mode {
            BadRuntimeMode::ForeignSkipRule => {
                skips.insert("EE-001".to_owned(), RuleSkip::full("foreign skip"));
            }
            BadRuntimeMode::MetaSkipRule => {
                skips.insert("BAD-META".to_owned(), RuleSkip::full("meta skip"));
            }
            BadRuntimeMode::FullSkipEmitsDiag => {
                skips.insert("BAD-001".to_owned(), RuleSkip::full("fully skipped"));
            }
            _ => {}
        }
        skips
    }

    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let make = |engine: &str, rule_id: &str| Diagnostic {
            fingerprint: "0123456789abcdef".to_owned(),
            rule_id: rule_id.to_owned(),
            subtype: "bad".to_owned(),
            engine: engine.to_owned(),
            severity: Severity::Warning,
            confidence: Confidence::Exact,
            title: "Bad diag".to_owned(),
            message: "Bad message".to_owned(),
            remediation: "None".to_owned(),
            location: Location::from_nm(ctx.graph.metadata.entry.clone(), None, "F.Cu", None, None),
            related_locations: Vec::new(),
            overlay_geometry: Vec::new(),
            kicad_uuids: Vec::new(),
            metrics: BTreeMap::new(),
            refs: Vec::new(),
            nets: Vec::new(),
            waiver: None,
        };
        match self.mode {
            BadRuntimeMode::ForeignDiagEngine => vec![make("ee", "BAD-001")],
            BadRuntimeMode::UnregisteredDiagRule => vec![make(self.id, "BAD-999")],
            BadRuntimeMode::FullSkipEmitsDiag => vec![make(self.id, "BAD-001")],
            _ => Vec::new(),
        }
    }
}

const VALID_BAD_DESC: &[RuleDescriptor] = &[RuleDescriptor {
    id: "BAD-001",
    engine: "bad",
    default_severity: Severity::Warning,
    summary: "Bad rule",
    description: "Bad rule",
}];

const VALID_BAD_CAT: &[RuleCatalogEntry] = &[RuleCatalogEntry {
    id: "BAD-001",
    engine: "bad",
    engine_name: "Bad Synthetic Engine",
    domain: RuleDomain::Pcb,
    default_severity: Severity::Warning,
    confidence: Confidence::Exact,
    summary: "Bad rule",
    rationale: "Test.",
    detection: "Test.",
    thresholds_and_equations: "Test.",
    remediation: "Test.",
    config_example: "",
}];

const DUP_CAT: &[RuleCatalogEntry] = &[
    RuleCatalogEntry {
        id: "BAD-001",
        engine: "bad",
        engine_name: "Bad",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Bad rule",
        rationale: "Test.",
        detection: "Test.",
        thresholds_and_equations: "Test.",
        remediation: "Test.",
        config_example: "",
    },
    RuleCatalogEntry {
        id: "BAD-001",
        engine: "bad",
        engine_name: "Bad",
        domain: RuleDomain::Pcb,
        default_severity: Severity::Warning,
        confidence: Confidence::Exact,
        summary: "Bad rule duplicate",
        rationale: "Test.",
        detection: "Test.",
        thresholds_and_equations: "Test.",
        remediation: "Test.",
        config_example: "",
    },
];

const BAD_META_DESC: &[RuleDescriptor] = &[RuleDescriptor {
    id: "BAD-META",
    engine: "bad",
    default_severity: Severity::Info,
    summary: "Bad meta rule",
    description: "Bad meta rule",
}];

const BAD_META_CAT: &[RuleCatalogEntry] = &[RuleCatalogEntry {
    id: "BAD-META",
    engine: "bad",
    engine_name: "Bad",
    domain: RuleDomain::Config,
    default_severity: Severity::Info,
    confidence: Confidence::Exact,
    summary: "Bad meta rule",
    rationale: "Test.",
    detection: "Test.",
    thresholds_and_equations: "Test.",
    remediation: "Test.",
    config_example: "",
}];

#[test]
fn registration_rejects_reserved_duplicate_and_mismatched_identities() {
    // Reserved engine IDs ("config" and "all").
    for reserved in ["config", "all"] {
        let err = HostConfig::builder()
            .with_engine(Box::new(BadEngine {
                id: reserved,
                descriptors: &[],
                catalog: &[],
                mode: BadRuntimeMode::Clean,
            }))
            .build()
            .unwrap_err();
        assert_eq!(
            err,
            HostConfigError::EngineRegistry(RegistryError::ReservedEngineId(reserved.to_owned()))
        );
    }

    // Duplicate engine ID against core.
    let err = HostConfig::builder()
        .with_engine(Box::new(BadEngine {
            id: "ee",
            descriptors: &[],
            catalog: &[],
            mode: BadRuntimeMode::Clean,
        }))
        .build()
        .unwrap_err();
    assert_eq!(
        err,
        HostConfigError::EngineRegistry(RegistryError::DuplicateEngineId("ee".to_owned()))
    );

    // Duplicate catalog entry ID against a single descriptor (1:1 cardinality check).
    let err = HostConfig::builder()
        .with_engine(Box::new(BadEngine {
            id: "bad",
            descriptors: VALID_BAD_DESC,
            catalog: DUP_CAT,
            mode: BadRuntimeMode::Clean,
        }))
        .build()
        .unwrap_err();
    assert_eq!(
        err,
        HostConfigError::EngineRegistry(RegistryError::DuplicateCatalogId {
            engine: "bad".to_owned(),
            rule_id: "BAD-001".to_owned(),
        })
    );

    // Missing catalog metadata (empty catalog_entries).
    let err = HostConfig::builder()
        .with_engine(Box::new(BadEngine {
            id: "bad",
            descriptors: VALID_BAD_DESC,
            catalog: &[],
            mode: BadRuntimeMode::Clean,
        }))
        .build()
        .unwrap_err();
    assert!(matches!(
        err,
        HostConfigError::EngineRegistry(RegistryError::CatalogCardinalityMismatch { .. })
    ));

    // Duplicate extension section name (colliding with core section).
    let core_collision =
        ExtensionSectionSpec::from_typed::<AlphaSectionConfig, _>("thermal", |_, _| Ok(()))
            .unwrap();
    let err = HostConfig::builder()
        .with_extension_section(core_collision)
        .build()
        .unwrap_err();
    assert_eq!(
        err,
        HostConfigError::ConfigRegistry(ConfigRegistryError::DuplicateSectionName(
            "thermal".to_owned()
        ))
    );

    // Rule extension targeting unregistered rule.
    let err = HostConfig::builder()
        .with_rule_extension(alpha_rule_spec())
        .build()
        .unwrap_err();
    assert_eq!(
        err,
        HostConfigError::ConfigRegistry(ConfigRegistryError::UnregisteredRuleExtension(
            "ALP-001".to_owned()
        ))
    );

    // Duplicate fabricator profile ID against core.
    let dup_core_profile = find_builtin_profile("jlcpcb-2l-1oz").unwrap();
    let err = HostConfig::builder()
        .with_fab_profile(dup_core_profile)
        .build()
        .unwrap_err();
    assert_eq!(
        err,
        HostConfigError::ConfigRegistry(ConfigRegistryError::DuplicateFabProfile(
            "jlcpcb-2l-1oz".to_owned()
        ))
    );
}

#[test]
fn runtime_contract_violations_return_deterministic_exit_code_3() {
    let target = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let target_str = target.to_str().unwrap();

    type ContractCase = (
        &'static [RuleDescriptor],
        &'static [RuleCatalogEntry],
        BadRuntimeMode,
        fn(&EngineContractError) -> bool,
    );
    let cases: &[ContractCase] = &[
        (
            VALID_BAD_DESC,
            VALID_BAD_CAT,
            BadRuntimeMode::ForeignDiagEngine,
            |e| matches!(e, EngineContractError::ForeignDiagnosticEngine { .. }),
        ),
        (
            VALID_BAD_DESC,
            VALID_BAD_CAT,
            BadRuntimeMode::UnregisteredDiagRule,
            |e| matches!(e, EngineContractError::UnregisteredDiagnosticRule { .. }),
        ),
        (
            VALID_BAD_DESC,
            VALID_BAD_CAT,
            BadRuntimeMode::ForeignSkipRule,
            |e| matches!(e, EngineContractError::ForeignSkippedRule { .. }),
        ),
        (
            BAD_META_DESC,
            BAD_META_CAT,
            BadRuntimeMode::MetaSkipRule,
            |e| matches!(e, EngineContractError::MetaSkippedRule { .. }),
        ),
        (
            VALID_BAD_DESC,
            VALID_BAD_CAT,
            BadRuntimeMode::FullSkipEmitsDiag,
            |e| {
                matches!(
                    e,
                    EngineContractError::FullSkippedRuleEmittedDiagnostic { .. }
                )
            },
        ),
    ];

    for (descs, cat, mode, check_err) in cases {
        let host = HostConfig::builder()
            .with_engine(Box::new(BadEngine {
                id: "bad",
                descriptors: descs,
                catalog: cat,
                mode: *mode,
            }))
            .build()
            .expect("host registers cleanly");

        let mut stderr = Vec::new();
        let res = analyze_with_host(
            AnalysisRequest {
                target: Some(&target),
                config: None,
                report_root: None,
                overrides: CliOverrides {
                    engines: Some(vec!["bad".to_owned()]),
                    ..CliOverrides::default()
                },
                mode: LoadMode::All,
                as_of: None,
                strict_waivers: false,
                fail_on: FailThreshold::Error,
                output_requests: &[],
                verbose: false,
            },
            &host,
            &mut stderr,
        );
        let Err(CheckError::EngineContract(err)) = res else {
            panic!("expected CheckError::EngineContract");
        };
        assert!(
            check_err(&err),
            "unexpected contract error variant: {err:?}"
        );

        let (code, _, cli_err) = run_host_cli(
            &host,
            &["check", target_str, "--engines", "bad", "--format", "json"],
        );
        assert_eq!(code, exit_code::IO_OR_PARSE, "expected exit 3: {cli_err}");
    }
}

// ── 3 & 4. Typed config validation, schema parity, casing & waivers ──────────────────────────────

#[test]
fn typed_config_validation_spans_schema_parity_and_waivers() {
    let host = HostConfig::builder()
        .with_engine(Box::new(AlphaEngine {
            emit_findings: true,
            skip_alp002_on_2l: true,
        }))
        .with_extension_section(alpha_section_spec())
        .with_rule_extension(alpha_rule_spec())
        .with_fab_profile(extra_6l_profile())
        .build()
        .expect("extended host");

    // Valid config with extension section, extension rule parameter, enabled toggle,
    // trailing-star waiver, global wildcard waiver, and DFM-PROFILE waiver.
    let valid_toml = r#"
schema_version = 1

[alpha_ext]
max_distance_mm = 3.25
[alpha_ext.nested]
strict_mode = true

[rules."ALP-001"]
severity = "warning"
enabled = true
threshold_mm = 1.75

[rules."DFM-PROFILE"]
enabled = true

[[waivers]]
rule = "ALP-0*"
reason = "Verified synthetic alpha exception for test coverage."

[[waivers]]
rule = "DFM-PROFILE"
reason = "Intentional profile waiver compatibility test."

[[waivers]]
rule = "*"
refs = ["U99"]
reason = "Global wildcard waiver compatibility test."
"#;
    let parsed =
        load_config_from_str_with_registry("boardproof.toml", valid_toml, host.config_registry())
            .expect("valid extended config must parse");
    assert!(parsed.extensions.contains_key("alpha_ext"));
    let parsed_section: AlphaSectionConfig =
        parsed.extensions["alpha_ext"].clone().try_into().unwrap();
    assert!(
        parsed_section
            .nested
            .as_ref()
            .is_some_and(|n| n.strict_mode)
    );
    let alp_params: AlphaRuleParams = parsed.rules["ALP-001"].extra_as().unwrap();
    assert_eq!(alp_params.threshold_mm, Some(1.75));

    // Invalid extension type -> Exit 2 with original line/column span.
    let bad_type = "[alpha_ext]\nmax_distance_mm = \"banana\"\n";
    let err =
        load_config_from_str_with_registry("boardproof.toml", bad_type, host.config_registry())
            .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("line 2"), "expected line 2 in error: {msg}");

    // Unknown nested key -> Exit 2 with exact line/column span & suggestion.
    let bad_nested = "[alpha_ext.nested]\nstrict_mod = true\n";
    let err =
        load_config_from_str_with_registry("boardproof.toml", bad_nested, host.config_registry())
            .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("unknown field `strict_mod`"),
        "expected unknown field error: {msg}"
    );
    assert!(
        msg.contains("line 2, column 1"),
        "expected exact line/col span: {msg}"
    );

    // Out-of-range extension rule parameter -> Exit 2 with original line span.
    let bad_rule_range = "[rules.\"ALP-001\"]\nthreshold_mm = -100\n";
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        bad_rule_range,
        host.config_registry(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("line 2"));

    // Lowercase TOML rule key rejected with uppercase suggestion (no case-folding collision).
    let lower_rule = "[rules.\"alp-001\"]\nseverity = \"info\"\n";
    let err =
        load_config_from_str_with_registry("boardproof.toml", lower_rule, host.config_registry())
            .unwrap_err();
    assert!(err.to_string().contains("unknown rule ID `alp-001`"));

    // Project custom profile colliding with registered extra built-in profile must fail.
    let colliding_custom = r#"
[dfm.custom_profiles."jlcpcb-6l-1oz"]
applicable_layers = [6]
min_trace_width_mm = 0.127
min_copper_spacing_mm = 0.127
min_pth_drill_mm = 0.30
min_pth_annular_ring_mm = 0.15
"#;
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        colliding_custom,
        host.config_registry(),
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("conflicts with a built-in profile")
    );

    // Exported JSON Schema includes synchronized `alpha_ext` and `rules.ALP-001` definitions.
    let (schema_code, schema_json, _) = run_host_cli(&host, &["schema"]);
    assert_eq!(schema_code, exit_code::PASS);
    let schema_val: serde_json::Value = serde_json::from_str(&schema_json).unwrap();
    assert_eq!(
        schema_val["properties"]["alpha_ext"]["additionalProperties"],
        serde_json::Value::Bool(false)
    );
    assert!(
        schema_val["properties"]["alpha_ext"]["properties"]["max_distance_mm"].is_object(),
        "schema must export alpha_ext.max_distance_mm"
    );
    assert_eq!(
        schema_val["properties"]["rules"]["properties"]["ALP-001"]["additionalProperties"],
        serde_json::Value::Bool(false)
    );
    assert!(
        schema_val["properties"]["rules"]["properties"]["ALP-001"]["properties"]["threshold_mm"]
            .is_object(),
        "schema must export rules.ALP-001.threshold_mm"
    );
    assert!(
        schema_val["properties"]["rules"]["properties"]["ALP-001"]["properties"]["enabled"]
            .is_object()
    );
}

// ── 5. CLI subcommands & dynamic selection ───────────────────────────────────────────────────────

#[test]
fn cli_subcommands_and_dynamic_selection_integrate_external_engines_and_profiles() {
    let host = HostConfig::builder()
        .tool(ToolInfo {
            name: "boardproof-extended".to_owned(),
            version: "2.0.0".to_owned(),
            edition: "extended".to_owned(),
            license: "Apache-2.0".to_owned(),
        })
        .display_name("BoardProof Extended")
        .with_engine(Box::new(AlphaEngine {
            emit_findings: true,
            skip_alp002_on_2l: true,
        }))
        .with_fab_profile(extra_6l_profile())
        .build()
        .expect("host");

    // list-rules --engine alpha --json
    let (code, out, err) = run_host_cli(&host, &["list-rules", "--engine", "alpha", "--json"]);
    assert_eq!(code, exit_code::PASS, "{err}");
    let rules: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0]["id"], "ALP-001");
    assert_eq!(rules[1]["id"], "ALP-002");

    // list-rules --engine unknown -> Exit 2 with possible-values suggestion
    let (code, _, err) = run_host_cli(&host, &["list-rules", "--engine", "alph"]);
    assert_eq!(code, exit_code::USAGE_OR_CONFIG);
    assert!(
        err.contains("alpha") && err.contains("possible values"),
        "stderr: {err}"
    );

    // explain ALP-001
    let (code, out, err) = run_host_cli(&host, &["explain", "alp-001"]);
    assert_eq!(code, exit_code::PASS, "{err}");
    assert!(out.contains("ALP-001 — Synthetic alpha geometry audit"));

    // fab-profiles --json includes extra built-in profile
    let (code, out, err) = run_host_cli(&host, &["fab-profiles", "--json"]);
    assert_eq!(code, exit_code::PASS, "{err}");
    let profiles: Vec<FabProfile> = serde_json::from_str(&out).unwrap();
    assert_eq!(profiles.len(), builtin_fab_profiles().len() + 1);
    assert!(profiles.iter().any(|p| p.id == "jlcpcb-6l-1oz"));

    // Dynamic --engines alpha + case-insensitive --disable-rule alp-001
    let target = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let (code, out, err) = run_host_cli(
        &host,
        &[
            "check",
            target.to_str().unwrap(),
            "--engines",
            "alpha",
            "--disable-rule",
            "alp-001",
            "--format",
            "json",
        ],
    );
    assert_eq!(code, exit_code::PASS, "{err}");
    let report: ReportV1 = serde_json::from_str(&out).unwrap();
    assert_eq!(report.tool.name, "boardproof-extended");
    assert_eq!(report.tool.version, "2.0.0");
    assert!(report.diagnostics.is_empty());
    assert_eq!(
        report.project.engine_coverage.get("alpha"),
        Some(&EngineCoverage::Skipped)
    );
    assert_eq!(
        report.project.engine_coverage.get("ee"),
        Some(&EngineCoverage::Disabled)
    );
}

// ── 6. Coverage, partial evaluation, executed_rules() & ee004_no_protection ──────────────────────

#[test]
fn coverage_states_zero_finding_engine_and_ee004_partial_evaluation() {
    let host = HostConfig::builder()
        .with_engine(Box::new(AlphaEngine {
            emit_findings: false,
            skip_alp002_on_2l: true,
        }))
        .with_engine(Box::new(BetaEngine {
            emit_finding: false,
        }))
        .build()
        .expect("host");

    // 2L board: alpha is Partial (ALP-001 executed, ALP-002 skipped), beta is Executed with 0 findings.
    let target_2l = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let mut stderr = Vec::new();
    let analysis_2l = analyze_with_host(
        AnalysisRequest {
            target: Some(&target_2l),
            config: None,
            report_root: None,
            overrides: CliOverrides::default(),
            mode: LoadMode::All,
            as_of: None,
            strict_waivers: false,
            fail_on: FailThreshold::Error,
            output_requests: &[],
            verbose: false,
        },
        &host,
        &mut stderr,
    )
    .expect("2L analysis");

    assert_eq!(
        analysis_2l.report.project.engine_coverage.get("alpha"),
        Some(&EngineCoverage::Partial)
    );
    assert_eq!(
        analysis_2l.report.project.engine_coverage.get("beta"),
        Some(&EngineCoverage::Executed)
    );
    assert!(analysis_2l.report.summary.by_engine.contains_key("beta"));
    let exec_ids: Vec<&str> = analysis_2l.executed_rules().iter().map(|r| r.id).collect();
    assert!(exec_ids.contains(&"ALP-001"));
    assert!(!exec_ids.contains(&"ALP-002"));
    assert!(exec_ids.contains(&"BET-001"));

    // Schematic-only ee004_no_protection: EE-004 is Partial (emits ESD warning without violating
    // run_checked!), DFM-PROFILE stays in enabled_rules() for SARIF/waivers but NOT in executed_rules().
    let ee004_target = fixture_path("ee/ee004_no_protection");
    let analysis_sch = analyze_with_host(
        AnalysisRequest {
            target: Some(&ee004_target),
            config: None,
            report_root: None,
            overrides: CliOverrides::default(),
            mode: LoadMode::All,
            as_of: None,
            strict_waivers: false,
            fail_on: FailThreshold::Error,
            output_requests: &[],
            verbose: false,
        },
        &host,
        &mut stderr,
    )
    .expect("ee004_no_protection must pass run_checked under RuleSkipKind::Partial");

    assert!(
        analysis_sch
            .report
            .diagnostics
            .iter()
            .any(|d| d.rule_id == "EE-004"),
        "EE-004 schematic ESD warning must still emit"
    );
    assert_eq!(
        analysis_sch
            .skipped_rules()
            .get("EE-004")
            .map(String::as_str),
        Some("missing pcb")
    );
    assert_eq!(
        analysis_sch.rule_skips().get("EE-004").map(|s| s.kind),
        Some(RuleSkipKind::Partial)
    );
    let partial_ids: Vec<&str> = analysis_sch
        .partially_evaluated_rules()
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(partial_ids, vec!["EE-004", "EE-008"]);
    let sch_executed_ids: Vec<&str> = analysis_sch.executed_rules().iter().map(|r| r.id).collect();
    assert!(!sch_executed_ids.contains(&"EE-004"));
    assert!(!sch_executed_ids.contains(&"EE-008"));
    assert!(!sch_executed_ids.contains(&"DFM-PROFILE"));
    // Legacy serialized skipped_rules preserves EE-004 without introducing EE-008 noise.
    assert!(!analysis_sch.skipped_rules().contains_key("EE-008"));
    assert_eq!(
        analysis_sch.rule_skips().get("EE-008").map(|s| s.kind),
        Some(RuleSkipKind::Partial)
    );
    assert!(
        analysis_sch
            .enabled_rules()
            .iter()
            .any(|r| r.id == "DFM-PROFILE"),
        "DFM-PROFILE must remain in enabled_rules() for SARIF and waivers"
    );
}

// ── 7 & 8. Waiver-audit filter stability & zero-regression equivalence ───────────────────────────

#[test]
fn waiver_audit_config_bucket_does_not_alter_default_html_filter_bar_and_core_matches_cli() {
    let target = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("boardproof.toml");
    std::fs::write(
        &cfg_path,
        r#"
schema_version = 1

[[waivers]]
rule = "DFM-001"
reason = "Expired waiver to trigger WAIVER-EXPIRED under config engine."
expires = "2020-01-01"

[[waivers]]
rule = "EE-003"
reason = "Unused waiver to trigger WAIVER-UNUSED under config engine."
"#,
    )
    .unwrap();

    let html_core = dir.path().join("core.html");
    let html_default = dir.path().join("default.html");
    let core_host = HostConfig::core();

    let args_core = [
        "check",
        target.to_str().unwrap(),
        "--config",
        cfg_path.to_str().unwrap(),
        "--as-of",
        "2026-12-18",
        "--strict-waivers",
        "--format",
        "json",
        "--html-out",
        html_core.to_str().unwrap(),
    ];
    let (code_host, json_host, err_host) = run_host_cli(&core_host, &args_core);

    let mut out_default = Vec::new();
    let mut err_default = Vec::new();
    let code_default = exit_u8(run_from(
        [
            "boardproof",
            "check",
            target.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "--as-of",
            "2026-12-18",
            "--strict-waivers",
            "--format",
            "json",
            "--html-out",
            html_default.to_str().unwrap(),
        ],
        &mut out_default,
        &mut err_default,
    ));

    assert_eq!(code_host, code_default, "{err_host}");
    assert_eq!(json_host, String::from_utf8(out_default).unwrap());
    let report: ReportV1 = serde_json::from_str(&json_host).unwrap();
    assert!(
        report.summary.by_engine.contains_key("config"),
        "WAIVER-EXPIRED and WAIVER-UNUSED must populate summary.by_engine[\"config\"]"
    );

    let html_text = std::fs::read_to_string(&html_core).unwrap();
    assert_eq!(html_text, std::fs::read_to_string(&html_default).unwrap());
    assert!(
        !html_text.contains(r#"data-filter-engine="config""#),
        "waiver-audit config bucket must never inject a fifth engine filter button"
    );
    assert!(html_text.contains("Rules (33)"));
    assert!(html_text.contains("Rule Pass/Fail Matrix (33 Core Rules)"));

    // Verify manufacturer matching works with an extra registered 6L JLCPCB profile.
    let host_6l = HostConfig::builder()
        .with_fab_profile(extra_6l_profile())
        .build()
        .unwrap();
    let matched = Fab::Jlcpcb.matching_profile_in(&host_6l.all_builtin_fab_profiles(), 6, 35_000);
    assert_eq!(matched.as_deref(), Some("jlcpcb-6l-1oz"));
}

// ── Independent Draft 2020-12 JSON Schema validation (`jsonschema` crate) ────────────────────────

fn compile_draft2020_12_schema(schema: &serde_json::Value) -> jsonschema::Validator {
    jsonschema::draft202012::meta::validate(schema).unwrap_or_else(|err| {
        panic!("exported schema failed Draft 2020-12 meta-schema validation: {err}")
    });
    jsonschema::draft202012::new(schema)
        .unwrap_or_else(|err| panic!("failed to compile Draft 2020-12 validator: {err}"))
}

fn validate_against_draft2020_12(
    validator: &jsonschema::Validator,
    instance: &serde_json::Value,
) -> Result<(), String> {
    validator.validate(instance).map_err(|err| err.to_string())
}

fn toml_to_json(toml_str: &str) -> serde_json::Value {
    let val: toml::Value = toml::from_str(toml_str).expect("valid TOML syntax");
    serde_json::to_value(val).expect("TOML converts to JSON")
}

// ── R1: Core rule parameter preservation & shadowing rejection ───────────────────────────────────

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShadowingEe002Params {
    #[allow(dead_code)]
    max_vias: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AdditiveEe002Params {
    #[serde(default)]
    custom_tag: Option<String>,
}

#[test]
fn r1_core_rule_parameters_preserved_and_shadowing_rejected() {
    // Shadowing a core parameter (`max_vias` on EE-002) must fail registration.
    let shadow_err =
        RuleExtensionSpec::from_typed::<ShadowingEe002Params, _>("EE-002", |_, _| Ok(()))
            .unwrap_err();
    assert_eq!(
        shadow_err,
        ConfigRegistryError::ReservedRuleExtensionKey {
            rule_id: "EE-002".to_owned(),
            key: "max_vias".to_owned(),
        }
    );

    // Registering a non-colliding additive key on EE-002 must preserve core `max_vias`.
    let additive = RuleExtensionSpec::from_typed::<AdditiveEe002Params, _>("EE-002", |_, _| Ok(()))
        .expect("additive EE-002 spec");
    let host = HostConfig::builder()
        .with_rule_extension(additive)
        .build()
        .expect("extended EE-002 host");

    let cfg_toml = r#"
schema_version = 1

[rules."EE-002"]
max_vias = 3
custom_tag = "relaxed-power-via"
"#;
    let parsed =
        load_config_from_str_with_registry("boardproof.toml", cfg_toml, host.config_registry())
            .expect("core max_vias and extension custom_tag must both parse");
    let ee002 = &parsed.rules["EE-002"];
    assert_eq!(ee002.max_vias, Some(3), "core max_vias must stay populated");
    assert!(
        !ee002.extra.contains_key("max_vias"),
        "core max_vias must never be stolen into extra"
    );
    let extra: AdditiveEe002Params = ee002.extra_as().expect("typed extra");
    assert_eq!(extra.custom_tag.as_deref(), Some("relaxed-power-via"));

    // Exported JSON Schema must pass Draft 2020-12 meta-validation, accept core + additive keys,
    // and reject unknown keys.
    let (schema_code, schema_json, _) = run_host_cli(&host, &["schema"]);
    assert_eq!(schema_code, exit_code::PASS);
    let schema: serde_json::Value = serde_json::from_str(&schema_json).unwrap();
    let validator = compile_draft2020_12_schema(&schema);
    validate_against_draft2020_12(&validator, &toml_to_json(cfg_toml))
        .expect("exported schema must accept core max_vias + additive custom_tag");

    let bad_extra_toml = "[rules.\"EE-002\"]\nmax_vias = 3\nunknown_key = true\n";
    assert!(
        load_config_from_str_with_registry(
            "boardproof.toml",
            bad_extra_toml,
            host.config_registry()
        )
        .is_err()
    );
    assert!(validate_against_draft2020_12(&validator, &toml_to_json(bad_extra_toml)).is_err());

    // End-to-end check on ee002_two_via_failure: default triggers EE-002, max_vias = 3 passes.
    let target = fixture_path("ee/ee002_two_via_failure");
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("boardproof.toml");
    std::fs::write(&cfg_path, cfg_toml).unwrap();

    let (_, default_json, err_default) = run_host_cli(
        &host,
        &[
            "check",
            target.to_str().unwrap(),
            "--engines",
            "ee",
            "--format",
            "json",
        ],
    );
    let default_report: ReportV1 = serde_json::from_str(&default_json).expect(&err_default);
    assert!(
        default_report
            .diagnostics
            .iter()
            .any(|d| d.rule_id == "EE-002"),
        "baseline fixture must emit EE-002"
    );

    let (_, relaxed_json, err_relaxed) = run_host_cli(
        &host,
        &[
            "check",
            target.to_str().unwrap(),
            "--config",
            cfg_path.to_str().unwrap(),
            "--engines",
            "ee",
            "--format",
            "json",
        ],
    );
    let relaxed_report: ReportV1 = serde_json::from_str(&relaxed_json).expect(&err_relaxed);
    assert!(
        !relaxed_report
            .diagnostics
            .iter()
            .any(|d| d.rule_id == "EE-002"),
        "effective EE-002 max_vias = 3 must reach EE-002 rule calculation"
    );
}

// ── R2: EE-008 partial evaluation & ReturnPath guard parity ──────────────────────────────────────

#[test]
fn r2_ee008_partial_evaluation_and_return_path_skip_parity() {
    let host = HostConfig::core();
    let mut stderr = Vec::new();

    // Schematic-only ee008_long_trace: EE-008 layout trace check cannot run without PCB, so
    // audit-facing executed_rules() must exclude EE-008 while serialized skipped_rules stays clean.
    // Verify BOTH explicit LoadMode::Schematic AND a standalone directory with only `main.kicad_sch`.
    let sch_only = fixture_path("ee/ee008_long_trace/main.kicad_sch");
    let standalone_dir = tempfile::tempdir().unwrap();
    let standalone_sch = standalone_dir.path().join("main.kicad_sch");
    std::fs::copy(&sch_only, &standalone_sch).unwrap();

    for (target_path, mode) in [
        (sch_only.as_path(), LoadMode::Schematic),
        (standalone_sch.as_path(), LoadMode::All),
    ] {
        let analysis_sch = analyze_with_host(
            AnalysisRequest {
                target: Some(target_path),
                config: None,
                report_root: None,
                overrides: CliOverrides {
                    engines: Some(vec!["ee".to_owned()]),
                    ..CliOverrides::default()
                },
                mode,
                as_of: None,
                strict_waivers: false,
                fail_on: FailThreshold::Error,
                output_requests: &[],
                verbose: false,
            },
            &host,
            &mut stderr,
        )
        .expect("schematic-only ee008_long_trace");

        let exec_sch: Vec<&str> = analysis_sch.executed_rules().iter().map(|r| r.id).collect();
        let partial_sch: Vec<&str> = analysis_sch
            .partially_evaluated_rules()
            .iter()
            .map(|r| r.id)
            .collect();
        assert!(
            !exec_sch.contains(&"EE-008"),
            "EE-008 must not be certified fully executed ({target_path:?}, {mode:?})"
        );
        assert!(
            partial_sch.contains(&"EE-008"),
            "EE-008 must be recorded as partial ({target_path:?}, {mode:?})"
        );
        assert!(
            !analysis_sch.skipped_rules().contains_key("EE-008"),
            "legacy serialized skipped_rules must stay byte-compatible"
        );
        assert_eq!(
            analysis_sch.rule_skips().get("EE-008").map(|s| s.kind),
            Some(RuleSkipKind::Partial)
        );
    }

    // Full project ee008_long_trace (with PCB): EE-008 is fully executed and catches long trace.
    let full_proj = fixture_path("ee/ee008_long_trace");
    let analysis_full = analyze_with_host(
        AnalysisRequest {
            target: Some(&full_proj),
            config: None,
            report_root: None,
            overrides: CliOverrides {
                engines: Some(vec!["ee".to_owned()]),
                ..CliOverrides::default()
            },
            mode: LoadMode::All,
            as_of: None,
            strict_waivers: false,
            fail_on: FailThreshold::Error,
            output_requests: &[],
            verbose: false,
        },
        &host,
        &mut stderr,
    )
    .expect("full ee008_long_trace");

    let exec_full: Vec<&str> = analysis_full
        .executed_rules()
        .iter()
        .map(|r| r.id)
        .collect();
    assert!(exec_full.contains(&"EE-008"));
    assert!(analysis_full.partially_evaluated_rules().is_empty());
    assert!(
        analysis_full
            .report
            .diagnostics
            .iter()
            .any(|d| d.rule_id == "EE-008")
    );

    // Schematic-only ee008_missing_load emits schematic warning AND marks EE-008 Partial without
    // violating EngineRegistry::run_checked.
    let missing_load_sch = fixture_path("ee/ee008_missing_load/main.kicad_sch");
    let analysis_load = analyze_with_host(
        AnalysisRequest {
            target: Some(&missing_load_sch),
            config: None,
            report_root: None,
            overrides: CliOverrides {
                engines: Some(vec!["ee".to_owned()]),
                ..CliOverrides::default()
            },
            mode: LoadMode::All,
            as_of: None,
            strict_waivers: false,
            fail_on: FailThreshold::Error,
            output_requests: &[],
            verbose: false,
        },
        &host,
        &mut stderr,
    )
    .expect("ee008_missing_load schematic must pass run_checked");
    assert!(
        analysis_load
            .report
            .diagnostics
            .iter()
            .any(|d| d.rule_id == "EE-008"),
        "schematic EE-008 load-capacitance warning must still emit"
    );
    assert!(
        analysis_load
            .partially_evaluated_rules()
            .iter()
            .any(|r| r.id == "EE-008")
    );

    // ReturnPathEngine::skipped_rules must skip all RP rules when a 2-layer stackup lacks F.Cu/B.Cu.
    let dir = tempfile::tempdir().unwrap();
    let custom_layers_pcb = dir.path().join("no_bcu.kicad_pcb");
    std::fs::write(
        &custom_layers_pcb,
        r#"(kicad_pcb (version 20240108) (generator "pcbnew")
  (layers
    (0 "F.Cu" signal)
    (1 "In1.Cu" signal)
  )
  (net 0 "")
)
"#,
    )
    .unwrap();
    let analysis_rp = analyze_with_host(
        AnalysisRequest {
            target: Some(&custom_layers_pcb),
            config: None,
            report_root: None,
            overrides: CliOverrides {
                engines: Some(vec!["rp".to_owned()]),
                ..CliOverrides::default()
            },
            mode: LoadMode::All,
            as_of: None,
            strict_waivers: false,
            fail_on: FailThreshold::Error,
            output_requests: &[],
            verbose: false,
        },
        &host,
        &mut stderr,
    )
    .expect("2-layer board without B.Cu");
    for rule_id in ["RP-001", "RP-002", "RP-003", "RP-004"] {
        assert_eq!(
            analysis_rp.rule_skips().get(rule_id).map(|s| s.kind),
            Some(RuleSkipKind::Full),
            "{rule_id} must be marked Full skip when B.Cu is absent"
        );
    }
    assert!(analysis_rp.executed_rules().is_empty());
}

// ── R3: Fabricator profile ID canonicalization ───────────────────────────────────────────────────

#[test]
fn r3_fabricator_profile_id_canonicalization_rejects_malformed_ids() {
    for bad_id in [" jlcpcb-2l-1oz ", "", "   ", "fab,comma", "fab space"] {
        let mut p = find_builtin_profile("jlcpcb-2l-1oz").unwrap();
        p.id = bad_id.to_owned();
        let err = HostConfig::builder()
            .with_fab_profile(p)
            .build()
            .unwrap_err();
        assert!(
            matches!(
                err,
                HostConfigError::ConfigRegistry(ConfigRegistryError::InvalidFabProfile { ref id, .. })
                if id == bad_id
            ),
            "expected InvalidFabProfile for {bad_id:?}, got {err:?}"
        );
    }

    let core_host = HostConfig::core();
    // Untrimmed or comma-containing profile IDs rejected in [dfm.custom_profiles].
    let bad_custom = "\n[dfm.custom_profiles.\" bad-id \"]\napplicable_layers = [2]\nmin_trace_width_mm = 0.127\nmin_copper_spacing_mm = 0.127\nmin_pth_drill_mm = 0.30\nmin_pth_annular_ring_mm = 0.15\n";
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        bad_custom,
        core_host.config_registry(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("line 2"), "{err}");

    // Untrimmed profile ID rejected in [dfm].fab_profile.
    let bad_select = "[dfm]\nfab_profile = \" jlcpcb-2l-1oz \"\n";
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        bad_select,
        core_host.config_registry(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("line 2"), "{err}");

    // Untrimmed profile ID rejected via CLI override in EffectiveConfig::resolve_with_registry.
    let cfg = boardproof_config::BoardProofConfig::default();
    let err = EffectiveConfig::resolve_with_registry(
        &cfg,
        &CliOverrides {
            fab_profiles: Some(vec![" jlcpcb-2l-1oz ".to_owned()]),
            ..CliOverrides::default()
        },
        core_host.config_registry(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("canonical profile ID"), "{err}");
}

// ── R4 & R5: Namespaced schema definitions & tagged enum parity ──────────────────────────────────

mod electrical_ext {
    use schemars::JsonSchema;
    use serde::Deserialize;

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct Limits {
        #[allow(dead_code)]
        pub voltage: f64,
    }

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct Section {
        #[allow(dead_code)]
        pub limits: Limits,
    }
}

mod geometry_ext {
    use schemars::JsonSchema;
    use serde::Deserialize;

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct Limits {
        #[allow(dead_code)]
        pub trace_width: i64,
    }

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct Section {
        #[allow(dead_code)]
        pub limits: Limits,
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "kind", deny_unknown_fields)]
enum ExtensionMode {
    Distance {
        #[allow(dead_code)]
        millimeters: f64,
    },
    Current {
        #[allow(dead_code)]
        amps: f64,
    },
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ModeSettingsSection {
    #[allow(dead_code)]
    mode: ExtensionMode,
}

#[test]
fn r4_r5_namespaced_schema_definitions_and_tagged_enum_parity() {
    let host = HostConfig::builder()
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<electrical_ext::Section, _>("one", |_, _| Ok(()))
                .unwrap(),
        )
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<geometry_ext::Section, _>("two", |_, _| Ok(()))
                .unwrap(),
        )
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<ModeSettingsSection, _>("settings", |_, _| Ok(()))
                .unwrap(),
        )
        .build()
        .expect("collision-free multi-extension host");

    let (schema_code, schema_json, _) = run_host_cli(&host, &["schema"]);
    assert_eq!(schema_code, exit_code::PASS);
    let schema: serde_json::Value = serde_json::from_str(&schema_json).unwrap();
    let validator = compile_draft2020_12_schema(&schema);

    // Valid cases must pass BOTH runtime loader AND exported Draft 2020-12 JSON Schema.
    let valid_cases = [
        (
            "distinct identically-named Limits structs",
            r#"
schema_version = 1

[one.limits]
voltage = 24.0

[two.limits]
trace_width = 4
"#,
        ),
        (
            "tagged enum first variant (Distance)",
            r#"
schema_version = 1

[settings.mode]
kind = "Distance"
millimeters = 1.5
"#,
        ),
        (
            "tagged enum second variant (Current)",
            r#"
schema_version = 1

[settings.mode]
kind = "Current"
amps = 3.2
"#,
        ),
    ];

    for (label, toml_src) in valid_cases {
        load_config_from_str_with_registry("boardproof.toml", toml_src, host.config_registry())
            .unwrap_or_else(|e| panic!("runtime loader rejected valid case `{label}`: {e}"));
        validate_against_draft2020_12(&validator, &toml_to_json(toml_src))
            .unwrap_or_else(|e| panic!("exported schema rejected valid case `{label}`: {e}"));
    }

    // Invalid cases must fail BOTH runtime loader AND exported Draft 2020-12 JSON Schema.
    let invalid_cases = [
        (
            "geometry field placed in electrical Limits",
            "[one.limits]\ntrace_width = 4\n",
        ),
        (
            "electrical field placed in geometry Limits",
            "[two.limits]\nvoltage = 5.0\n",
        ),
        (
            "mismatched tagged enum variant field",
            "[settings.mode]\nkind = \"Current\"\nmillimeters = 1.5\n",
        ),
        (
            "unknown tagged enum variant",
            "[settings.mode]\nkind = \"Unknown\"\namps = 1.0\n",
        ),
    ];

    for (label, toml_src) in invalid_cases {
        assert!(
            load_config_from_str_with_registry("boardproof.toml", toml_src, host.config_registry())
                .is_err(),
            "runtime loader should reject invalid case `{label}`"
        );
        assert!(
            validate_against_draft2020_12(&validator, &toml_to_json(toml_src)).is_err(),
            "exported schema should reject invalid case `{label}`"
        );
    }
}

// ── R6: Structured TOML error spans with extensions, arrays, and quoted keys ─────────────────────

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpanTestEntry {
    #[allow(dead_code)]
    limit_mm: f64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpanTestSection {
    #[serde(default)]
    #[allow(dead_code)]
    entries: Vec<SpanTestEntry>,
    #[serde(default)]
    #[allow(dead_code)]
    nets: BTreeMap<String, f64>,
}

#[test]
fn r6_structured_toml_spans_preserved_with_extensions_arrays_and_quoted_keys() {
    let host = HostConfig::builder()
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<SpanTestSection, _>("span_ext", |_, _| Ok(()))
                .unwrap(),
        )
        .build()
        .expect("span host");

    // 1. Wrong value type in the second array element must point to line 6 (NOT line 1, col 3).
    let bad_array = "\
schema_version = 1

[[span_ext.entries]]
limit_mm = 1.0

[[span_ext.entries]]
limit_mm = \"banana\"
";
    let err =
        load_config_from_str_with_registry("boardproof.toml", bad_array, host.config_registry())
            .unwrap_err();
    assert!(
        err.to_string().contains("line 7"),
        "expected line 7 for 2nd array element error, got: {err}"
    );

    // 2. Invalid core waiver field alongside a valid extension must keep its exact core line (line 6).
    let bad_core_with_ext = "\
schema_version = 1

[span_ext]
entries = [{ limit_mm = 2.0 }]

[[waivers]]
rule = \"DFM-001\"
reason = 12345
";
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        bad_core_with_ext,
        host.config_registry(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("line 8"),
        "expected line 8 for core waiver type error alongside extension, got: {err}"
    );

    // 3. Quoted key containing a period inside an extension map must locate exact line (line 4).
    let bad_quoted_key = "\
schema_version = 1

[span_ext.nets]
\"clk.fast\" = \"not-a-number\"
";
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        bad_quoted_key,
        host.config_registry(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("line 4"),
        "expected line 4 for quoted dotted key error, got: {err}"
    );
}

// ── R7: Early engine selector validation exits 2 before KiCad ingestion ──────────────────────────

#[test]
fn r7_invalid_engine_selector_exits_2_before_kicad_ingestion() {
    let malformed = fixture_path("compat/malformed_pcb/unclosed.kicad_pcb");
    let malformed_str = malformed.to_str().unwrap();

    // Core CLI: `--engines dfn` must exit 2 (not 3 from parsing unclosed.kicad_pcb).
    let (code, _, err) = run_host_cli(
        &HostConfig::core(),
        &["check", malformed_str, "--engines", "dfn"],
    );
    assert_eq!(code, exit_code::USAGE_OR_CONFIG, "expected exit 2: {err}");
    assert!(err.contains("dfn"), "{err}");

    // Extended CLI: unknown engine fails with exit 2 and accepts registered external engine ID.
    let ext_host = HostConfig::builder()
        .with_engine(Box::new(AlphaEngine {
            emit_findings: false,
            skip_alp002_on_2l: false,
        }))
        .build()
        .unwrap();
    let (code_ext, _, err_ext) =
        run_host_cli(&ext_host, &["check", malformed_str, "--engines", "alpa"]);
    assert_eq!(
        code_ext,
        exit_code::USAGE_OR_CONFIG,
        "expected exit 2: {err_ext}"
    );
    assert!(
        err_ext.contains("alpha"),
        "expected alpha suggestion: {err_ext}"
    );

    // `list-rules --engine` uses the same validation and exit 2.
    let (code_lr, _, err_lr) = run_host_cli(&ext_host, &["list-rules", "--engine", "alpa"]);
    assert_eq!(
        code_lr,
        exit_code::USAGE_OR_CONFIG,
        "expected exit 2: {err_lr}"
    );
    assert!(err_lr.contains("alpha"), "{err_lr}");

    // Direct library consumer `analyze_with_host` also rejects invalid engine before KiCad load.
    let mut stderr = Vec::new();
    let Err(err) = analyze_with_host(
        AnalysisRequest {
            target: Some(&malformed),
            config: None,
            report_root: None,
            overrides: CliOverrides {
                engines: Some(vec!["dfn".to_owned()]),
                ..CliOverrides::default()
            },
            mode: LoadMode::All,
            as_of: None,
            strict_waivers: false,
            fail_on: FailThreshold::Error,
            output_requests: &[],
            verbose: false,
        },
        &HostConfig::core(),
        &mut stderr,
    ) else {
        panic!("direct analyze_with_host must fail for invalid engine");
    };
    assert!(
        matches!(err, CheckError::Config(_)),
        "direct analyze_with_host must return CheckError::Config before KiCad load, got: {err:?}"
    );
}

// ── R8 & end-to-end parameter propagation and external waiver suppression ────────────────────────

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(out, "{word:08x}");
    }
    out
}

#[test]
fn r8_html_and_help_compatibility_plus_end_to_end_extension_params_and_waivers() {
    // 1. Default outputs match independently captured pre-refactor v1.0 SHA-256 digests
    //    (captured from baseline `a72ba0c` before the extension seam refactor).
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = fixture_path("rp/rp001_usb_crosses_bcu_split/split.kicad_pcb");
    let dir = tempfile::tempdir().unwrap();
    let html_path = dir.path().join("core_compat.html");
    let sarif_path = dir.path().join("core_compat.sarif");
    let md_path = dir.path().join("core_compat.md");
    let (code, json_out, err) = run_host_cli(
        &HostConfig::core(),
        &[
            "check",
            target.to_str().unwrap(),
            "--report-root",
            repo_root.to_str().unwrap(),
            "--format",
            "json",
            "--html-out",
            html_path.to_str().unwrap(),
            "--sarif-out",
            sarif_path.to_str().unwrap(),
            "--markdown-out",
            md_path.to_str().unwrap(),
        ],
    );
    assert!(code <= exit_code::FAIL, "{err}");
    let html = std::fs::read_to_string(&html_path).unwrap();
    let sarif = std::fs::read_to_string(&sarif_path).unwrap();
    let md = std::fs::read_to_string(&md_path).unwrap();
    assert_eq!(
        sha256_hex(json_out.as_bytes()),
        "f844e67aa15e0e7d64e4b3ef52ef2025643518d93e7de31794b83dc8087fe77d",
        "default JSON output drifted from pre-refactor v1.0 baseline"
    );
    assert_eq!(
        sha256_hex(sarif.as_bytes()),
        "c560656fd548171a1ea7ad0ad517049b52ff546aa7edbd6a976a38b563c8232e",
        "default SARIF output drifted from pre-refactor v1.0 baseline"
    );
    assert_eq!(
        sha256_hex(md.as_bytes()),
        "a2175b58ce953505e318d452e3f4c0c61758da4a40b7cb80360aedaf3f73f2a0",
        "default Markdown output drifted from pre-refactor v1.0 baseline"
    );
    assert_eq!(
        sha256_hex(html.as_bytes()),
        "e70f68a9302f4e8e0efb54089b7c5b2a9915b7c64f3a7082aec2c29a9cba4340",
        "default HTML/SVG output drifted from pre-refactor v1.0 baseline"
    );
    let (_, schema_out, _) = run_host_cli(&HostConfig::core(), &["schema"]);
    assert_eq!(
        sha256_hex(schema_out.as_bytes()),
        "09632ce08745f2731b7e8922f2906294e2002b25e36c14e19339749d422b4add",
        "default JSON Schema output drifted from pre-refactor v1.0 baseline"
    );
    let (_, lr_json_out, _) = run_host_cli(&HostConfig::core(), &["list-rules", "--json"]);
    assert_eq!(
        sha256_hex(lr_json_out.as_bytes()),
        "ced211e6d0aac9115f119b813107441e05da1f75a23ba102e0732684ada4755f",
        "default list-rules --json output drifted from pre-refactor v1.0 baseline"
    );
    assert!(
        html.contains("\n<button type=\"button\" data-filter-engine=\"ee\">EE</button>"),
        "default HTML filter button must keep zero leading indentation"
    );
    assert!(
        !html.contains("\n          <button type=\"button\" data-filter-engine=\"ee\""),
        "default HTML filter button must not add 10-space indentation"
    );

    // 2. Core CLI `--help` restores pre-refactor possible-values descriptions, and extended CLI
    //    lists dynamically registered external engines.
    let (h_code, check_help, _) = run_host_cli(&HostConfig::core(), &["check", "--help"]);
    assert_eq!(h_code, exit_code::PASS);
    assert!(check_help.contains("Semantic EE cross-domain linter (`EE-001`..`EE-012`)"));
    assert!(check_help.contains("Multi-fab pre-flight DFM engine (`DFM-001`..`DFM-012`)"));
    assert!(check_help.contains("Open-physics thermal trace & via engine (`THM-001`..`THM-005`)"));
    assert!(check_help.contains("2-layer ground-pour return-path analyzer (`RP-001`..`RP-004`)"));

    let (lr_code, lr_help, _) = run_host_cli(&HostConfig::core(), &["list-rules", "--help"]);
    assert_eq!(lr_code, exit_code::PASS);
    assert!(lr_help.contains("Semantic EE cross-domain linter (`EE-001`..`EE-012`)"));

    let ext_host = HostConfig::builder()
        .with_engine(Box::new(AlphaEngine {
            emit_findings: true,
            skip_alp002_on_2l: true,
        }))
        .with_extension_section(alpha_section_spec())
        .with_rule_extension(alpha_rule_spec())
        .build()
        .unwrap();
    let (ext_h_code, ext_check_help, _) = run_host_cli(&ext_host, &["check", "--help"]);
    assert_eq!(ext_h_code, exit_code::PASS);
    assert!(ext_check_help.contains("Alpha Synthetic Engine"));

    // 3. Extension section and rule parameters reach AlphaEngine::run() end-to-end.
    let cfg_section = dir.path().join("section_only.toml");
    std::fs::write(&cfg_section, "[alpha_ext]\nmax_distance_mm = 7.5\n").unwrap();
    let (_, json_sec, err_sec) = run_host_cli(
        &ext_host,
        &[
            "check",
            target.to_str().unwrap(),
            "--config",
            cfg_section.to_str().unwrap(),
            "--engines",
            "alpha",
            "--format",
            "json",
        ],
    );
    let rep_sec: ReportV1 = serde_json::from_str(&json_sec).expect(&err_sec);
    let alp_sec = rep_sec
        .diagnostics
        .iter()
        .find(|d| d.rule_id == "ALP-001")
        .expect("ALP-001 finding");
    assert_eq!(
        alp_sec.metrics.get("threshold_mm"),
        Some(&MetricValue::Float(7.5))
    );

    let cfg_rule = dir.path().join("rule_override.toml");
    std::fs::write(
        &cfg_rule,
        "[alpha_ext]\nmax_distance_mm = 7.5\n\n[rules.\"ALP-001\"]\nthreshold_mm = 1.25\n",
    )
    .unwrap();
    let (_, json_rule, err_rule) = run_host_cli(
        &ext_host,
        &[
            "check",
            target.to_str().unwrap(),
            "--config",
            cfg_rule.to_str().unwrap(),
            "--engines",
            "alpha",
            "--format",
            "json",
        ],
    );
    let rep_rule: ReportV1 = serde_json::from_str(&json_rule).expect(&err_rule);
    let alp_rule = rep_rule
        .diagnostics
        .iter()
        .find(|d| d.rule_id == "ALP-001")
        .expect("ALP-001 finding");
    assert_eq!(
        alp_rule.metrics.get("threshold_mm"),
        Some(&MetricValue::Float(1.25))
    );

    // 4. End-to-end external wildcard waiver suppresses ALP-001 into waived_diagnostics.
    let cfg_waived = dir.path().join("waived.toml");
    std::fs::write(
        &cfg_waived,
        "[[waivers]]\nrule = \"ALP-0*\"\nreason = \"Approved synthetic alpha waiver.\"\n",
    )
    .unwrap();
    let (w_code, json_waived, err_waived) = run_host_cli(
        &ext_host,
        &[
            "check",
            target.to_str().unwrap(),
            "--config",
            cfg_waived.to_str().unwrap(),
            "--engines",
            "alpha",
            "--format",
            "json",
        ],
    );
    assert_eq!(w_code, exit_code::PASS, "{err_waived}");
    let rep_waived: ReportV1 = serde_json::from_str(&json_waived).expect(&err_waived);
    assert!(
        rep_waived.diagnostics.is_empty(),
        "ALP-001 must be suppressed out of active diagnostics"
    );
    assert_eq!(rep_waived.waived_diagnostics.len(), 1);
    assert_eq!(rep_waived.waived_diagnostics[0].rule_id, "ALP-001");
    assert_eq!(
        rep_waived.waived_diagnostics[0]
            .waiver
            .as_ref()
            .map(|w| w.reason.as_str()),
        Some("Approved synthetic alpha waiver.")
    );
}

// ── Second-pass review regressions: Draft 2020-12 tuples, explicit schema shadowing,
//    injective `__` namespacing, and tagged-enum exact spans ──────────────────────────────────────

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TupleBound {
    #[allow(dead_code)]
    mm: f64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TupleNodeSection {
    #[allow(dead_code)]
    distance_mm: f64,
    #[allow(dead_code)]
    range: (i64, i64),
    #[serde(default)]
    #[allow(dead_code)]
    bounds: Option<(TupleBound, TupleBound)>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExplicitShadowSchema {
    #[allow(dead_code)]
    max_vias: Option<String>,
    #[allow(dead_code)]
    extra: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExplicitMismatchSchema {
    #[allow(dead_code)]
    extra: Option<bool>,
    #[allow(dead_code)]
    undeclared_key: Option<String>,
}

mod ns_collision_a {
    use schemars::JsonSchema;
    use serde::Deserialize;

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[schemars(rename = "b__Limits")]
    #[serde(deny_unknown_fields)]
    pub struct RenamedLimits {
        #[allow(dead_code)]
        pub frequency: f64,
    }

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct Section {
        #[allow(dead_code)]
        pub limits: RenamedLimits,
    }
}

mod ns_collision_ab {
    use schemars::JsonSchema;
    use serde::Deserialize;

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct Limits {
        #[allow(dead_code)]
        pub trace_width: i64,
    }

    #[derive(Debug, Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct Section {
        #[allow(dead_code)]
        pub limits: Limits,
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaggedNestedDetail {
    #[allow(dead_code)]
    limit: f64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "kind", deny_unknown_fields)]
enum NestedTaggedMode {
    Current {
        #[allow(dead_code)]
        amps: f64,
        #[serde(default)]
        #[allow(dead_code)]
        detail: Option<TaggedNestedDetail>,
    },
    Distance {
        #[allow(dead_code)]
        millimeters: f64,
    },
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NestedTaggedSettings {
    #[allow(dead_code)]
    mode: NestedTaggedMode,
}

#[test]
fn draft2020_12_tuples_explicit_rule_shadowing_namespace_encoding_and_tagged_enum_spans() {
    // 1. Default core schema must pass full Draft 2020-12 meta-schema validation.
    let (core_code, core_schema_json, _) = run_host_cli(&HostConfig::core(), &["schema"]);
    assert_eq!(core_code, exit_code::PASS);
    let core_schema: serde_json::Value = serde_json::from_str(&core_schema_json).unwrap();
    let _ = compile_draft2020_12_schema(&core_schema);

    // 2. Explicit `RuleExtensionSpec::new` must reject schemas containing core/reserved properties
    //    even if omitted from `allowed_keys`, and reject allowlist/schema key mismatches.
    let noop_validator: boardproof_config::ExtensionValidator = std::sync::Arc::new(|_ctx| Ok(()));
    let shadow_err = RuleExtensionSpec::new(
        "EE-002",
        vec!["extra".to_owned()],
        schemars::schema_for!(ExplicitShadowSchema),
        std::sync::Arc::clone(&noop_validator),
    )
    .unwrap_err();
    assert_eq!(
        shadow_err,
        ConfigRegistryError::ReservedRuleExtensionKey {
            rule_id: "EE-002".to_owned(),
            key: "max_vias".to_owned(),
        }
    );

    let mismatch_err = RuleExtensionSpec::new(
        "EE-002",
        vec!["extra".to_owned()],
        schemars::schema_for!(ExplicitMismatchSchema),
        noop_validator,
    )
    .unwrap_err();
    assert!(
        matches!(
            mismatch_err,
            ConfigRegistryError::RuleExtensionSchemaKeyMismatch { ref rule_id, .. }
            if rule_id == "EE-002"
        ),
        "expected RuleExtensionSchemaKeyMismatch, got {mismatch_err:?}"
    );

    // 3. Tuples (scalar and referenced structs), `__` namespace collision pairs (`a` + `b__Limits`
    //    vs `a__b` + `Limits`), and nested tagged enums must all produce a valid Draft 2020-12
    //    schema and agree between runtime loader and `jsonschema`.
    let host = HostConfig::builder()
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<TupleNodeSection, _>("node", |_, _| Ok(())).unwrap(),
        )
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<ns_collision_a::Section, _>("a", |_, _| Ok(()))
                .unwrap(),
        )
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<ns_collision_ab::Section, _>("a__b", |_, _| Ok(()))
                .unwrap(),
        )
        .with_extension_section(
            ExtensionSectionSpec::from_typed::<NestedTaggedSettings, _>("settings", |_, _| Ok(()))
                .unwrap(),
        )
        .build()
        .expect("extended validation host");

    let (schema_code, schema_json, _) = run_host_cli(&host, &["schema"]);
    assert_eq!(schema_code, exit_code::PASS);
    let schema: serde_json::Value = serde_json::from_str(&schema_json).unwrap();
    let validator = compile_draft2020_12_schema(&schema);

    // Verify tuple conversion emitted `prefixItems` (not array-valued `items`).
    let range_schema = &schema["properties"]["node"]["properties"]["range"];
    assert!(
        range_schema["prefixItems"].is_array(),
        "tuple range must use Draft 2020-12 prefixItems: {range_schema}"
    );
    assert!(
        !range_schema
            .get("items")
            .is_some_and(serde_json::Value::is_array),
        "tuple range must never emit array-valued items in Draft 2020-12: {range_schema}"
    );

    // Verify injective length-prefixed definitions keep `a`/`b__Limits` and `a__b`/`Limits` distinct.
    assert!(schema["definitions"].get("ext_1_a__b__Limits").is_some());
    assert!(schema["definitions"].get("ext_4_a__b__Limits").is_some());

    let valid_toml = r#"
schema_version = 1

[node]
distance_mm = 1.25
range = [10, 20]
bounds = [{ mm = 0.5 }, { mm = 1.5 }]

[a.limits]
frequency = 4.3

[a__b.limits]
trace_width = 7
"#;
    load_config_from_str_with_registry("boardproof.toml", valid_toml, host.config_registry())
        .expect("valid tuple + distinct __ namespace config must pass runtime");
    validate_against_draft2020_12(&validator, &toml_to_json(valid_toml))
        .expect("valid tuple + distinct __ namespace config must pass Draft 2020-12 schema");

    for (label, invalid_toml) in [
        (
            "tuple wrong element type",
            "[node]\ndistance_mm = 1.0\nrange = [10, \"bad\"]\n",
        ),
        (
            "tuple wrong length",
            "[node]\ndistance_mm = 1.0\nrange = [10, 20, 30]\n",
        ),
        (
            "swapped field in section a (b__Limits)",
            "[a.limits]\ntrace_width = 7\n",
        ),
        (
            "swapped field in section a__b (Limits)",
            "[a__b.limits]\nfrequency = 4.3\n",
        ),
    ] {
        assert!(
            load_config_from_str_with_registry(
                "boardproof.toml",
                invalid_toml,
                host.config_registry()
            )
            .is_err(),
            "runtime should reject `{label}`"
        );
        assert!(
            validate_against_draft2020_12(&validator, &toml_to_json(invalid_toml)).is_err(),
            "Draft 2020-12 schema should reject `{label}`"
        );
    }

    // 4. Tagged enum errors must preserve exact offending property/value line and column spans.
    let bad_enum_val = "[settings.mode]\nkind = \"Current\"\namps = \"bad\"\n";
    let err =
        load_config_from_str_with_registry("boardproof.toml", bad_enum_val, host.config_registry())
            .unwrap_err();
    assert!(
        err.to_string().contains("line 3, column 8"),
        "expected exact offending value span (line 3, column 8), got: {err}"
    );

    let bad_enum_field = "[settings.mode]\nkind = \"Current\"\nmillimeters = 1.5\n";
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        bad_enum_field,
        host.config_registry(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("line 3, column 1"),
        "expected exact offending unknown field span (line 3, column 1), got: {err}"
    );

    let bad_enum_tag = "[settings.mode]\nkind = \"Unknown\"\namps = 1.0\n";
    let err =
        load_config_from_str_with_registry("boardproof.toml", bad_enum_tag, host.config_registry())
            .unwrap_err();
    assert!(
        err.to_string().contains("line 2, column 8"),
        "expected exact offending variant tag span (line 2, column 8), got: {err}"
    );

    let bad_enum_nested = "[settings.mode]\nkind = \"Current\"\namps = 2.0\n[settings.mode.detail]\nlimit = \"nope\"\n";
    let err = load_config_from_str_with_registry(
        "boardproof.toml",
        bad_enum_nested,
        host.config_registry(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("line 5, column 9"),
        "expected exact nested leaf span (line 5, column 9), got: {err}"
    );
}
