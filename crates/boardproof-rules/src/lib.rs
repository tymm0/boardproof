//! Pure, deterministic verification engine traits, diagnostics, rule catalog, and parallel runner.
//!
//! Engines in this crate operate strictly read-only on `&AnalysisContext` with zero
//! filesystem, environment, network, or wall-clock access.

pub mod catalog;
mod ee;
pub use ee::SemanticEngine;
mod thermal;
pub use thermal::ThermalEngine;
mod dfm;
pub mod diagnostic;
pub use dfm::DfmEngine;
pub mod registry;
mod return_path;
pub use return_path::ReturnPathEngine;

use std::collections::BTreeMap;

use boardproof_config::{
    EffectiveConfig, IsoDate, RuleSeveritySetting, WaiverMatchInput, WaiverMatcher,
};
use boardproof_ir::DesignGraph;
pub use boardproof_ir::SpatialIndex;
use rayon::prelude::*;

pub use catalog::{
    RuleCatalogEntry, RuleDomain, all_rule_catalog, find_rule_catalog, find_rule_descriptor,
    suggest_rule_id,
};
pub use diagnostic::{
    AppliedWaiver, Confidence, Diagnostic, FingerprintInput, Location, MetricValue,
    OverlayPrimitive, OverlayStyle, RelatedLocation, Severity, WaiverSource, cmp_diagnostics,
    compute_fingerprint, quantize_to_0_1mm, sort_diagnostics,
};
pub use registry::{
    EngineContractError, EngineRegistry, EngineRunOutput, RegistryError, RuleSkip, RuleSkipKind,
};

pub use boardproof_config::catalog::RuleDescriptor;

/// Deterministic run metadata supplied by the caller (no ambient clock reads).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunMetadata {
    /// Optional explicit ISO-8601 effective date (`YYYY-MM-DD`) for waiver expiration checks.
    pub as_of_date: Option<String>,
    /// Emit warnings for unused active waivers in `boardproof.toml` (`--strict-waivers`).
    pub strict_waivers: bool,
    /// Optional POSIX-normalized path to the active `boardproof.toml` for waiver audit diagnostics.
    pub config_file: Option<String>,
}

/// Immutable read-only analysis context passed to every [`VerificationEngine`].
#[derive(Debug)]
pub struct AnalysisContext<'a> {
    /// Unified cross-domain design graph IR.
    pub graph: &'a DesignGraph,
    /// Pre-built per-layer spatial index.
    pub spatial: &'a SpatialIndex,
    /// Effective merged configuration.
    pub config: &'a EffectiveConfig,
    /// Deterministic run metadata.
    pub run: &'a RunMetadata,
}

/// Primary extension seam for deterministic verification engines.
pub trait VerificationEngine: Send + Sync {
    /// Stable engine identifier (e.g., `"ee"`, `"dfm"`, `"thm"`, `"rp"`).
    fn id(&self) -> &'static str;

    /// Human-readable name displayed in reports and `list-rules`.
    fn display_name(&self) -> &'static str;

    /// Metadata descriptors for every rule implemented by this engine.
    fn rule_descriptors(&self) -> &[RuleDescriptor];

    /// Optional rich catalog metadata for `list-rules`, `explain`, and HTML rule matrices.
    ///
    /// Lightweight mocks calling [`run_engines`] directly may rely on this default empty slice;
    /// host registration via [`EngineRegistry::try_register`] enforces 1:1 coverage with
    /// [`Self::rule_descriptors`].
    fn catalog_entries(&self) -> &[RuleCatalogEntry] {
        &[]
    }

    /// Optional per-rule full-skip or partial-evaluation statuses computed deterministically
    /// from the immutable [`AnalysisContext`].
    fn skipped_rules(&self, _ctx: &AnalysisContext<'_>) -> BTreeMap<String, RuleSkip> {
        BTreeMap::new()
    }

    /// Execute enabled rules deterministically against the immutable Design IR.
    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic>;
}

/// Execute all supplied [`VerificationEngine`] implementations in parallel via `rayon`
/// and merge their outputs in canonical deterministic order.
#[must_use]
pub fn run_engines(
    engines: &[&dyn VerificationEngine],
    ctx: &AnalysisContext<'_>,
) -> Vec<Diagnostic> {
    let mut diagnostics: Vec<Diagnostic> = engines
        .par_iter()
        .flat_map_iter(|engine| engine.run(ctx))
        .collect();
    sort_diagnostics(&mut diagnostics);
    diagnostics
}

/// Execute enabled [`VerificationEngine`] implementations in parallel, apply rule enable/disable
/// filtering, severity overrides, and `boardproof.toml` waivers, and return canonically sorted
/// diagnostics.
#[must_use]
pub fn run_engines_with_config(
    engines: &[&dyn VerificationEngine],
    ctx: &AnalysisContext<'_>,
) -> Vec<Diagnostic> {
    let active_engines: Vec<&dyn VerificationEngine> = engines
        .iter()
        .copied()
        .filter(|engine| {
            ctx.config.is_engine_enabled(engine.id())
                || engine
                    .rule_descriptors()
                    .iter()
                    .any(|desc| ctx.config.force_enabled_rules.contains(desc.id))
        })
        .collect();

    let raw = run_engines(&active_engines, ctx);
    apply_config_and_waivers(raw, ctx)
}

/// Apply rule filtering, severity overrides, and deterministic waiver matching to diagnostics.
#[must_use]
pub fn apply_config_and_waivers(
    diagnostics: Vec<Diagnostic>,
    ctx: &AnalysisContext<'_>,
) -> Vec<Diagnostic> {
    let mut filtered: Vec<Diagnostic> = diagnostics
        .into_iter()
        .filter(|d| ctx.config.is_rule_enabled(&d.rule_id, &d.engine))
        .map(|mut d| {
            if let Some(override_sev) = ctx.config.rule_severity_override(&d.rule_id) {
                match override_sev {
                    RuleSeveritySetting::Error => d.severity = Severity::Error,
                    RuleSeveritySetting::Warning => d.severity = Severity::Warning,
                    RuleSeveritySetting::Info => d.severity = Severity::Info,
                    RuleSeveritySetting::Off => {}
                }
            }
            d
        })
        .collect();

    // Sort before waiver matching so multi-waiver consumption order is deterministic.
    sort_diagnostics(&mut filtered);

    let as_of = ctx
        .run
        .as_of_date
        .as_deref()
        .and_then(|s| IsoDate::parse(s).ok());
    let active_variant = ctx.graph.metadata.variant.as_str();

    let mut matcher = WaiverMatcher::new(&ctx.config.waivers, as_of);

    let mut inline = BTreeMap::<(&str, &str), &boardproof_ir::InlineWaiver>::new();
    for (reference, waiver) in ctx
        .graph
        .footprints
        .iter()
        .map(|f| (&f.reference, &f.inline_waiver))
        .chain(
            ctx.graph
                .components
                .iter()
                .map(|c| (&c.reference, &c.inline_waiver)),
        )
    {
        if let Some(waiver) = waiver {
            for rule in &waiver.rule_ids {
                inline.entry((reference, rule)).or_insert(waiver);
            }
        }
    }
    for diag in &mut filtered {
        if diag.waiver.is_some() {
            continue;
        }
        let input = WaiverMatchInput {
            rule_id: &diag.rule_id,
            refs: &diag.refs,
            nets: &diag.nets,
            fingerprint: &diag.fingerprint,
            scope: &diag.location.scope,
            variant: active_variant,
        };
        if let Some(matched) = matcher.find_match(&input) {
            diag.waiver = Some(AppliedWaiver {
                source: WaiverSource::ConfigFile,
                reason: matched.reason,
                author: matched.author,
                expires: matched.expires,
            });
        } else if let Some((reference, waiver)) = diag.refs.iter().find_map(|r| {
            inline
                .get(&(r.as_str(), diag.rule_id.as_str()))
                .map(|w| (r, w))
        }) {
            diag.waiver = Some(AppliedWaiver {
                source: WaiverSource::InlineProperty,
                reason: waiver
                    .reason
                    .clone()
                    .unwrap_or_else(|| format!("BoardProof_Ignore on {reference}")),
                author: None,
                expires: None,
            });
        }
    }

    let config_file = ctx
        .run
        .config_file
        .as_deref()
        .unwrap_or("boardproof.toml")
        .to_owned();

    // Always emit a warning for expired waivers (and never let them suppress findings).
    for expired in matcher.expired_waivers() {
        let item_keys = vec![format!("waiver:{}", expired.index)];
        let fp = compute_fingerprint(&FingerprintInput {
            rule_id: "WAIVER-EXPIRED",
            subtype: "expired_waiver",
            refs: &[],
            nets: &[],
            item_keys: &item_keys,
            scope: "waivers",
            x_nm: None,
            y_nm: None,
        });
        let mut metrics = BTreeMap::new();
        metrics.insert(
            "waiver_index".to_owned(),
            MetricValue::Int(expired.index as i64),
        );
        metrics.insert(
            "waived_rule".to_owned(),
            MetricValue::Text(expired.rule.clone()),
        );
        metrics.insert(
            "expires".to_owned(),
            MetricValue::Text(expired.expires.clone()),
        );
        metrics.insert("as_of".to_owned(), MetricValue::Text(expired.as_of.clone()));

        filtered.push(Diagnostic {
            fingerprint: fp,
            rule_id: "WAIVER-EXPIRED".to_owned(),
            subtype: "expired_waiver".to_owned(),
            engine: "config".to_owned(),
            severity: Severity::Warning,
            confidence: Confidence::Exact,
            title: format!(
                "Waiver #{} for `{}` expired on {}",
                expired.index + 1,
                expired.rule,
                expired.expires
            ),
            message: format!(
                "Waiver #{} targeting `{}` expired on {} (effective date {}) and no longer suppresses findings. Reason: {}",
                expired.index + 1,
                expired.rule,
                expired.expires,
                expired.as_of,
                expired.reason
            ),
            remediation: "Resolve the underlying engineering issue or review and update the waiver expiration date in boardproof.toml.".to_owned(),
            location: Location::from_nm(config_file.clone(), None, "waivers", None, None),
            related_locations: Vec::new(),
            overlay_geometry: Vec::new(),
            kicad_uuids: Vec::new(),
            metrics,
            refs: Vec::new(),
            nets: Vec::new(),
            waiver: None,
        });
    }

    // Under `--strict-waivers`, emit a warning for every non-expired waiver that matched zero findings.
    if ctx.run.strict_waivers {
        for unused in matcher.unused_waivers() {
            let item_keys = vec![format!("waiver:{}", unused.index)];
            let fp = compute_fingerprint(&FingerprintInput {
                rule_id: "WAIVER-UNUSED",
                subtype: "unused_waiver",
                refs: &[],
                nets: &[],
                item_keys: &item_keys,
                scope: "waivers",
                x_nm: None,
                y_nm: None,
            });
            let mut metrics = BTreeMap::new();
            metrics.insert(
                "waiver_index".to_owned(),
                MetricValue::Int(unused.index as i64),
            );
            metrics.insert(
                "waived_rule".to_owned(),
                MetricValue::Text(unused.rule.clone()),
            );

            filtered.push(Diagnostic {
                fingerprint: fp,
                rule_id: "WAIVER-UNUSED".to_owned(),
                subtype: "unused_waiver".to_owned(),
                engine: "config".to_owned(),
                severity: Severity::Warning,
                confidence: Confidence::Exact,
                title: format!(
                    "Waiver #{} for `{}` matched zero diagnostics",
                    unused.index + 1,
                    unused.rule
                ),
                message: format!(
                    "Active waiver #{} targeting `{}` matched zero diagnostics in this run. Reason: {}",
                    unused.index + 1,
                    unused.rule,
                    unused.reason
                ),
                remediation: "Remove stale waivers from boardproof.toml once the underlying issue is fixed.".to_owned(),
                location: Location::from_nm(config_file.clone(), None, "waivers", None, None),
                related_locations: Vec::new(),
                overlay_geometry: Vec::new(),
                kicad_uuids: Vec::new(),
                metrics,
                refs: Vec::new(),
                nets: Vec::new(),
                waiver: None,
            });
        }
    }

    sort_diagnostics(&mut filtered);
    filtered
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use boardproof_config::WaiverRule;

    use super::*;

    struct DummyEngine {
        id: &'static str,
        diag: Diagnostic,
    }

    impl VerificationEngine for DummyEngine {
        fn id(&self) -> &'static str {
            self.id
        }

        fn display_name(&self) -> &'static str {
            "Dummy Engine"
        }

        fn rule_descriptors(&self) -> &[RuleDescriptor] {
            &[]
        }

        fn run(&self, _ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
            vec![self.diag.clone()]
        }
    }

    fn sample_diag(rule_id: &str, severity: Severity, x_nm: Option<i64>) -> Diagnostic {
        let refs = vec!["U1".to_owned()];
        let nets = vec!["USB_D+".to_owned()];
        let item_keys = vec!["track:0001".to_owned()];
        let fp = compute_fingerprint(&FingerprintInput {
            rule_id,
            subtype: "sample",
            refs: &refs,
            nets: &nets,
            item_keys: &item_keys,
            scope: "F.Cu",
            x_nm,
            y_nm: Some(2_000_000),
        });
        Diagnostic {
            fingerprint: fp,
            rule_id: rule_id.to_owned(),
            subtype: "sample".to_owned(),
            engine: "rp".to_owned(),
            severity,
            confidence: Confidence::Exact,
            title: "Sample".to_owned(),
            message: "Sample message".to_owned(),
            remediation: "Sample fix".to_owned(),
            location: Location::from_nm("board.kicad_pcb", Some(10), "F.Cu", x_nm, Some(2_000_000)),
            related_locations: Vec::new(),
            overlay_geometry: Vec::new(),
            kicad_uuids: Vec::new(),
            metrics: BTreeMap::new(),
            refs,
            nets,
            waiver: None,
        }
    }

    #[test]
    fn catalog_covers_distinct_analysis_and_meta_rules() {
        let all = all_rule_catalog();
        assert_eq!(all.iter().filter(|r| !r.is_meta()).count(), 33);
        assert_eq!(all.iter().filter(|r| r.is_meta()).count(), 3);
        let ids: std::collections::BTreeSet<&str> = all.iter().map(|r| r.id).collect();
        assert_eq!(ids.len(), all.len());
        for r in all {
            assert_eq!(find_rule_descriptor(r.id), Some(r.as_descriptor()));
        }
        assert!(find_rule_catalog("thm-001").is_some());
        assert_eq!(suggest_rule_id("RP-009"), Some("RP-001"));
    }

    #[test]
    fn fingerprint_is_16_hex_chars_and_order_independent() {
        let refs_a = vec!["U2".to_owned(), "U1".to_owned()];
        let nets_a = vec!["USB_D+".to_owned(), "GND".to_owned()];
        let keys_a = vec!["track:b".to_owned(), "track:a".to_owned()];
        let a = compute_fingerprint(&FingerprintInput {
            rule_id: "RP-001",
            subtype: "domain_split",
            refs: &refs_a,
            nets: &nets_a,
            item_keys: &keys_a,
            scope: "F.Cu",
            x_nm: Some(1_240_000),
            y_nm: Some(2_000_000),
        });

        let refs_b = vec!["U1".to_owned(), "U2".to_owned()];
        let nets_b = vec!["GND".to_owned(), "USB_D+".to_owned()];
        let keys_b = vec!["track:a".to_owned(), "track:b".to_owned()];
        let b = compute_fingerprint(&FingerprintInput {
            rule_id: "RP-001",
            subtype: "domain_split",
            refs: &refs_b,
            nets: &nets_b,
            item_keys: &keys_b,
            scope: "F.Cu",
            x_nm: Some(1_210_000),
            y_nm: Some(2_000_000),
        });
        assert_eq!(a.len(), 16);
        assert_eq!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn parallel_runner_sorts_canonically() {
        let graph = DesignGraph::default();
        let spatial = SpatialIndex::build(&graph).unwrap();
        let config = EffectiveConfig::default_v1();
        let run = RunMetadata::default();
        let ctx = AnalysisContext {
            graph: &graph,
            spatial: &spatial,
            config: &config,
            run: &run,
        };

        let e_warn = DummyEngine {
            id: "a",
            diag: sample_diag("RP-001", Severity::Warning, Some(1_000_000)),
        };
        let e_err_b = DummyEngine {
            id: "b",
            diag: sample_diag("RP-001", Severity::Error, Some(5_000_000)),
        };
        let e_err_a = DummyEngine {
            id: "c",
            diag: sample_diag("RP-001", Severity::Error, Some(1_000_000)),
        };

        let engines: Vec<&dyn VerificationEngine> = vec![&e_warn, &e_err_b, &e_err_a];
        let out = run_engines(&engines, &ctx);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].severity, Severity::Error);
        assert_eq!(out[0].location.x_nm, Some(1_000_000));
        assert_eq!(out[1].severity, Severity::Error);
        assert_eq!(out[1].location.x_nm, Some(5_000_000));
        assert_eq!(out[2].severity, Severity::Warning);
    }

    #[test]
    fn apply_config_and_waivers_handles_active_expired_and_strict_unused() {
        let graph = DesignGraph::default();
        let spatial = SpatialIndex::build(&graph).unwrap();
        let mut config = EffectiveConfig::default_v1();
        config.waivers = vec![
            WaiverRule {
                rule: "RP-001".to_owned(),
                refs: vec!["U1".to_owned()],
                nets: vec!["USB_D+".to_owned()],
                fingerprint: None,
                layer: Some("F.Cu".to_owned()),
                variants: Some(vec!["default".to_owned()]),
                reason: "Reviewed prototype USB crossing on rev A.".to_owned(),
                author: Some("alex".to_owned()),
                expires: Some("2027-06-01".to_owned()),
            },
            WaiverRule {
                rule: "DFM-001".to_owned(),
                refs: vec![],
                nets: vec![],
                fingerprint: None,
                layer: None,
                variants: None,
                reason: "Old waiver that expired last year.".to_owned(),
                author: None,
                expires: Some("2025-01-01".to_owned()),
            },
            WaiverRule {
                rule: "EE-003".to_owned(),
                refs: vec![],
                nets: vec![],
                fingerprint: None,
                layer: None,
                variants: None,
                reason: "Stale unused waiver for strict check.".to_owned(),
                author: None,
                expires: None,
            },
        ];

        let run = RunMetadata {
            as_of_date: Some("2026-12-06".to_owned()),
            strict_waivers: true,
            config_file: Some("boardproof.toml".to_owned()),
        };
        let ctx = AnalysisContext {
            graph: &graph,
            spatial: &spatial,
            config: &config,
            run: &run,
        };

        let out = apply_config_and_waivers(
            vec![sample_diag("RP-001", Severity::Error, Some(1_000_000))],
            &ctx,
        );
        // Active warnings come first (WAIVER-EXPIRED, WAIVER-UNUSED), waived RP-001 comes last.
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].rule_id, "WAIVER-EXPIRED");
        assert!(out[0].waiver.is_none());
        assert_eq!(out[1].rule_id, "WAIVER-UNUSED");
        assert!(out[1].waiver.is_none());
        assert_eq!(out[2].rule_id, "RP-001");
        assert!(out[2].waiver.is_some());
    }
}
