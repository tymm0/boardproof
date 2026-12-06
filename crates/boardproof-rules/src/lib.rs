//! Pure, deterministic verification engine traits, diagnostics, and parallel runner.
//!
//! Engines in this crate operate strictly read-only on `&AnalysisContext` with zero
//! filesystem, environment, network, or wall-clock access.

pub mod diagnostic;
mod return_path;
pub use return_path::ReturnPathEngine;

use boardproof_config::EffectiveConfig;
use boardproof_ir::DesignGraph;
pub use boardproof_ir::SpatialIndex;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

pub use diagnostic::{
    AppliedWaiver, Confidence, Diagnostic, FingerprintInput, Location, MetricValue,
    OverlayPrimitive, OverlayStyle, RelatedLocation, Severity, WaiverSource, cmp_diagnostics,
    compute_fingerprint, quantize_to_0_1mm, sort_diagnostics,
};

/// Static metadata describing a single verification rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDescriptor {
    /// Permanent Rule ID (e.g., `"RP-001"`).
    pub id: &'static str,
    /// Owning engine ID (e.g., `"rp"`).
    pub engine: &'static str,
    /// Default severity when not overridden by user configuration.
    pub default_severity: Severity,
    /// Short human-readable title.
    pub summary: &'static str,
    /// Detailed rationale and remediation overview.
    pub description: &'static str,
}

/// Deterministic run metadata supplied by the caller (no ambient clock reads).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunMetadata {
    /// Optional explicit ISO-8601 effective date (`YYYY-MM-DD`) for waiver expiration checks.
    pub as_of_date: Option<String>,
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

    /// Execute enabled rules deterministically against the immutable Design IR.
    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic>;
}

/// Execute all registered [`VerificationEngine`] implementations in parallel via `rayon`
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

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
}
