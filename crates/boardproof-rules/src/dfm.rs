mod assembly;
mod fabrication;
mod geometry;
mod shape;
use crate::*;
use boardproof_config::FabProfile;
use boardproof_ir::{DesignGraph, Feature, PointNm as P, nm_to_mm};
use geometry::Gap;
use std::sync::LazyLock;

pub struct DfmEngine;
static CATALOG: LazyLock<Vec<RuleCatalogEntry>> = LazyLock::new(|| {
    all_rule_catalog()
        .iter()
        .copied()
        .filter(|r| r.engine == "dfm")
        .collect()
});
static RULES: LazyLock<Vec<RuleDescriptor>> = LazyLock::new(|| {
    CATALOG
        .iter()
        .map(RuleCatalogEntry::as_descriptor)
        .collect()
});

#[derive(Default)]
struct Site<'a> {
    scope: &'a str,
    at: Option<P>,
    line: Option<u32>,
    refs: Vec<String>,
    nets: Vec<String>,
    keys: Vec<String>,
    uuids: Vec<String>,
}
impl<'a> Site<'a> {
    fn new(scope: &'a str, at: Option<P>) -> Self {
        Self {
            scope,
            at,
            ..Self::default()
        }
    }
    fn feature(mut self, g: &DesignGraph, f: Feature) -> Self {
        let (line, uuid, net, owner) = match f {
            Feature::Pad(i) => {
                let p = &g.pads[i];
                (p.source_line, &p.uuid, &p.net, Some(p.footprint))
            }
            Feature::Track(i) => {
                let t = &g.tracks[i];
                (t.source_line, &t.uuid, &t.net, None)
            }
            Feature::Via(i) => {
                let v = &g.vias[i];
                (v.source_line, &v.uuid, &v.net, None)
            }
            Feature::Graphic(i) => {
                let s = &g.copper_graphics[i];
                (s.source_line, &s.uuid, &s.net, s.footprint)
            }
            _ => return self,
        };
        self.line = self.line.or(line);
        if let Some(u) = uuid {
            self.uuids.push(u.clone());
            self.keys.push(u.clone())
        } else {
            self.keys.push(format!("{f:?}"))
        }
        self.nets.extend(net.iter().cloned());
        if let Some(fp) = owner {
            self.refs.push(g.footprints[fp].reference.clone())
        }
        self
    }
    fn finding(
        mut self,
        ctx: &AnalysisContext<'_>,
        profile: Option<&FabProfile>,
        id: &str,
        sub: &str,
        severity: Severity,
        message: String,
    ) -> Diagnostic {
        self.refs.retain(|reference| !reference.is_empty());
        for list in [&mut self.refs, &mut self.nets, &mut self.uuids] {
            list.sort();
            list.dedup()
        }
        let mut metrics = BTreeMap::from([("layer".into(), MetricValue::Text(self.scope.into()))]);
        let message = if let Some(p) = profile {
            self.keys.push(p.id.clone());
            if id == "DFM-008" {
                metrics.insert(
                    "silkscreen".into(),
                    MetricValue::Text(ctx.config.silkscreen.as_str().into()),
                );
                if ctx.config.silkscreen == boardproof_config::Silkscreen::HighPrecision {
                    metrics.insert(
                        "silkscreen_spec_revision".into(),
                        MetricValue::Text("2026-12-08".into()),
                    );
                }
            }
            metrics.insert("fab_profile".into(), MetricValue::Text(p.id.clone()));
            metrics.insert(
                "fab_spec_revision".into(),
                MetricValue::Text(p.spec_revision_date.clone()),
            );
            format!("{} ({}): {message}", p.id, p.spec_revision_date)
        } else {
            message
        };
        let (x_nm, y_nm) = (self.at.map(|v| v.x), self.at.map(|v| v.y));
        let rule = find_rule_catalog(id).expect("DFM emitter must use a registered rule ID");
        Diagnostic {
            fingerprint: compute_fingerprint(&FingerprintInput {
                rule_id: id,
                subtype: sub,
                refs: &self.refs,
                nets: &self.nets,
                item_keys: &self.keys,
                scope: self.scope,
                x_nm,
                y_nm,
            }),
            rule_id: id.into(),
            subtype: sub.into(),
            engine: "dfm".into(),
            severity,
            confidence: rule.confidence,
            title: rule.summary.into(),
            message,
            remediation: rule.remediation.into(),
            location: Location::from_nm(
                &ctx.graph.metadata.entry,
                self.line,
                self.scope,
                x_nm,
                y_nm,
            ),
            metrics,
            refs: self.refs,
            nets: self.nets,
            kicad_uuids: self.uuids,
            related_locations: vec![],
            overlay_geometry: vec![],
            waiver: None,
        }
    }
}
struct Check<'a, 'g> {
    ctx: &'a AnalysisContext<'g>,
    p: &'a FabProfile,
    out: &'a mut Vec<Diagnostic>,
}
impl Check<'_, '_> {
    fn enabled(&self, id: &str) -> bool {
        self.ctx.config.is_rule_enabled(id, "dfm")
    }
    fn emit(
        &mut self,
        id: &str,
        sub: &str,
        site: Site<'_>,
        severity: Severity,
        msg: String,
    ) -> &mut Diagnostic {
        self.out
            .push(site.finding(self.ctx, Some(self.p), id, sub, severity, msg));
        self.out.last_mut().unwrap()
    }
    fn measure(
        &mut self,
        id: &str,
        sub: &str,
        site: Site<'_>,
        nm: f64,
        min: i64,
        rec: Option<i64>,
    ) -> Option<&mut Diagnostic> {
        // A fractional nanometer below an integer minimum still violates it.
        // Discard only floating-point noise at the integer boundary.
        let measured = libm::floor(nm + 1e-6) as i64;
        let (limit, severity) = if measured < min {
            (min, find_rule_catalog(id)?.default_severity)
        } else {
            (rec.filter(|&r| measured < r)?, Severity::Warning)
        };
        let msg = format!(
            "{} measures {} mm, below the {} mm limit.",
            sub.replace('_', " "),
            nm_to_mm(measured),
            nm_to_mm(limit)
        );
        let d = self.emit(id, sub, site, severity, msg);
        d.metrics
            .insert("measured_mm".into(), MetricValue::Float(nm_to_mm(measured)));
        d.metrics
            .insert("limit_mm".into(), MetricValue::Float(nm_to_mm(limit)));
        Some(d)
    }
}
fn overlay(d: &mut Diagnostic, gap: Gap) {
    let points_mm = [gap.a.grid(), gap.b.grid()]
        .into_iter()
        .map(|p| (nm_to_mm(p.x), nm_to_mm(p.y)))
        .collect();
    d.overlay_geometry.push(OverlayPrimitive::Polyline {
        points_mm,
        width_mm: 0.05,
        dashed: false,
        style: match d.severity {
            Severity::Error => OverlayStyle::Error,
            Severity::Warning => OverlayStyle::Warning,
            Severity::Info => OverlayStyle::Info,
        },
    });
}
fn applies(ctx: &AnalysisContext<'_>, p: &FabProfile) -> bool {
    ctx.config.allow_layer_mismatch
        || p.applicable_layers
            .contains(&ctx.graph.metadata.copper_layers)
}
impl DfmEngine {
    /// Enabled fabrication checks that no selected profile can run on this stackup.
    pub fn skipped_profile_rules(ctx: &AnalysisContext<'_>) -> impl Iterator<Item = &'static str> {
        let applicable = ctx
            .config
            .resolved_fab_profiles
            .iter()
            .any(|p| applies(ctx, p));
        [
            "DFM-001", "DFM-002", "DFM-003", "DFM-004", "DFM-005", "DFM-006", "DFM-007", "DFM-011",
        ]
        .into_iter()
        .chain(
            ctx.config
                .resolved_fab_profiles
                .is_empty()
                .then_some("DFM-008"),
        )
        .filter(move |id| !applicable && ctx.config.is_rule_enabled(id, "dfm"))
    }
}
impl VerificationEngine for DfmEngine {
    fn id(&self) -> &'static str {
        "dfm"
    }
    fn display_name(&self) -> &'static str {
        "Multi-Fab Pre-Flight DFM"
    }
    fn rule_descriptors(&self) -> &[RuleDescriptor] {
        &RULES
    }
    fn catalog_entries(&self) -> &[RuleCatalogEntry] {
        &CATALOG
    }
    fn skipped_rules(&self, ctx: &AnalysisContext<'_>) -> BTreeMap<String, RuleSkip> {
        let mut skipped = BTreeMap::new();
        if ctx.graph.metadata.copper_layers == 0 {
            for rule in CATALOG.iter().filter(|r| !r.is_meta()) {
                skipped.insert(rule.id.to_owned(), RuleSkip::full("missing pcb"));
            }
        } else {
            for id in Self::skipped_profile_rules(ctx) {
                skipped.insert(id.to_owned(), RuleSkip::full("no applicable fab profile"));
            }
        }
        skipped
    }
    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let layers = ctx.graph.metadata.copper_layers;
        if layers == 0 {
            return vec![];
        }
        let mut out = vec![];
        let profiles = &ctx.config.resolved_fab_profiles;
        if profiles.is_empty() && ctx.config.fab.is_some() {
            if let Some(reason) = &ctx.config.fab_note {
                out.push(Site::new("stackup", None).finding(
                    ctx,
                    None,
                    "DFM-PROFILE",
                    "no_matching_profile",
                    Severity::Info,
                    reason.clone(),
                ));
            }
        }
        let mut tied_pads = std::collections::BTreeSet::new();
        for group in &ctx.graph.net_ties {
            for (k, &a) in group.iter().enumerate() {
                for &b in &group[..k] {
                    tied_pads.insert((a.min(b), a.max(b)));
                }
            }
        }
        fabrication::spacing(ctx, &mut out, &tied_pads);
        if ctx.config.is_rule_enabled("DFM-009", "dfm") {
            assembly::junctions(ctx, &mut out);
        }
        if ctx.config.is_rule_enabled("DFM-010", "dfm") {
            assembly::passives(ctx, &mut out);
        }
        if ctx.config.is_rule_enabled("DFM-012", "dfm") {
            fabrication::outline(ctx, &mut out);
        }
        if profiles.is_empty() {
            return out;
        }
        let mask = assembly::MaskIndex::new(ctx.graph);
        for p in profiles {
            let mut check = Check {
                ctx,
                p,
                out: &mut out,
            };
            let applicable = applies(ctx, p);
            if !applicable {
                let message = format!(
                    "Skipping fab-tier rules DFM-001 through DFM-007 and DFM-011 on this {layers}-layer board. Select a matching custom profile or use --force-fab-profile."
                );
                check.emit(
                    "DFM-PROFILE",
                    "layer_count",
                    Site::new("stackup", None),
                    Severity::Info,
                    message,
                );
            }
            let outer = ctx
                .graph
                .stackup
                .copper
                .iter()
                .filter(|(l, c)| matches!(l.as_str(), "F.Cu" | "B.Cu") && !c.inferred)
                .map(|(_, c)| c.thickness_nm)
                .max();
            if let (Some(t), Some(oz)) = (outer, p.applicable_copper_oz) {
                if t as f64 > oz * 35_000.0 {
                    let recommendation = if p.id == "jlcpcb-2l-1oz" && t <= 70_000 {
                        "Select jlcpcb-2l-2oz."
                    } else {
                        "Select a profile for the heavier outer copper."
                    };
                    let thickness_um = t as f64 / 1000.0;
                    let message = format!(
                        "Outer copper is {thickness_um} µm and the selected profile specifies {oz} oz. {recommendation}"
                    );
                    check.emit(
                        "DFM-PROFILE",
                        "copper_weight",
                        Site::new("stackup", None),
                        Severity::Warning,
                        message,
                    );
                }
            }
            if applicable {
                fabrication::run(&mut check);
            }
            assembly::run(&mut check, &mask, applicable, &tied_pads);
        }
        out
    }
}

// KiCad footprints can build one terminal out of several superimposed
// lands. A missing net alone never joins unrelated pads.
fn same_terminal(p: &boardproof_ir::Pad, q: &boardproof_ir::Pad) -> bool {
    p.footprint == q.footprint && !p.number.is_empty() && p.number == q.number && p.net == q.net
}
