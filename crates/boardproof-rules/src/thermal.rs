//! Deterministic one-dimensional copper thermal and DC screening.
mod drop;
mod physics;
mod topology;
mod traces;
mod vias;
use crate::*;
use boardproof_ir::{NetRole, PointNm as P};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub struct ThermalEngine;
static CATALOG: LazyLock<Vec<RuleCatalogEntry>> = LazyLock::new(|| {
    all_rule_catalog()
        .iter()
        .copied()
        .filter(|r| r.engine == "thm")
        .collect()
});
static RULES: LazyLock<Vec<RuleDescriptor>> = LazyLock::new(|| {
    CATALOG
        .iter()
        .map(RuleCatalogEntry::as_descriptor)
        .collect()
});

fn suffix(name: &str) -> Option<f64> {
    let (_, s) = name.rsplit_once('_')?;
    let (v, scale) = s
        .strip_suffix("mA")
        .map(|v| (v, 0.001))
        .or_else(|| s.strip_suffix('A').map(|v| (v, 1.0)))?;
    if v.is_empty()
        || v.split('.')
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    v.parse::<f64>()
        .ok()
        .map(|n| n * scale)
        .filter(|v| v.is_finite())
}
fn number(d: &mut Diagnostic, key: &str, value: f64) {
    d.metrics.insert(
        key.into(),
        MetricValue::Float(libm::round(value * 1e6) / 1e6),
    );
}

fn identify(d: &mut Diagnostic, keys: &[String]) {
    d.fingerprint = compute_fingerprint(&FingerprintInput {
        rule_id: &d.rule_id,
        subtype: &d.subtype,
        nets: &d.nets,
        refs: &d.refs,
        item_keys: keys,
        scope: &d.location.scope,
        x_nm: d.location.x_nm,
        y_nm: d.location.y_nm,
    });
}
struct Rail<'a, 'g> {
    name: &'a str,
    ctx: &'a AnalysisContext<'g>,
    current: Option<f64>,
    budget: f64,
    voltage: Option<f64>,
    wide_class: bool,
}
impl<'a, 'g> Rail<'a, 'g> {
    fn new(name: &'a str, ctx: &'a AnalysisContext<'g>) -> Self {
        let cfg = ctx.config;
        let explicit = cfg.nets.get(name);
        let classes = ctx.graph.settings.net_classes_for(name);
        let class_cfg = classes.iter().filter_map(|&n| cfg.net_classes.get(n));
        let current = explicit
            .and_then(|v| v.current_a)
            .or_else(|| {
                class_cfg
                    .clone()
                    .filter_map(|v| v.current_a)
                    .max_by(f64::total_cmp)
            })
            .or_else(|| {
                cfg.thermal
                    .parse_net_name_currents
                    .then(|| suffix(name))
                    .flatten()
            });
        let budget = explicit
            .and_then(|v| v.max_temp_rise_c)
            .or_else(|| {
                class_cfg
                    .clone()
                    .filter_map(|v| v.max_temp_rise_c)
                    .min_by(f64::total_cmp)
            })
            .unwrap_or(cfg.thermal.max_temp_rise_c);
        let voltage = explicit
            .and_then(|v| v.voltage_v)
            .or_else(|| class_cfg.clone().find_map(|v| v.voltage_v))
            .or_else(|| ctx.graph.nets.get(name)?.nominal_voltage_v);
        let wide_class = classes
            .iter()
            .filter_map(|&n| {
                ctx.graph
                    .settings
                    .net_classes
                    .get(n)?
                    .get("track_width")?
                    .parse::<f64>()
                    .ok()
            })
            .any(|w| w >= 0.5);
        Self {
            name,
            ctx,
            current,
            budget,
            voltage,
            wide_class,
        }
    }
    fn enabled(&self, id: &str) -> bool {
        self.ctx.config.is_rule_enabled(id, "thm")
    }
    fn setting(&self, id: &str) -> Option<&boardproof_config::RuleOverrideConfig> {
        self.ctx.config.rules.get(id)
    }
    #[allow(clippy::too_many_arguments)]
    fn finding(
        &self,
        id: &str,
        subtype: &str,
        scope: &str,
        at: Option<P>,
        mut refs: Vec<String>,
        severity: Severity,
        confidence: Confidence,
    ) -> Diagnostic {
        let nets = vec![self.name.to_owned()];
        refs.sort();
        refs.dedup();
        let (x_nm, y_nm) = (at.map(|p| p.x), at.map(|p| p.y));
        let entry = find_rule_catalog(id).unwrap();
        Diagnostic {
            fingerprint: compute_fingerprint(&FingerprintInput {
                rule_id: id,
                subtype,
                nets: &nets,
                refs: &refs,
                item_keys: &[],
                scope,
                x_nm,
                y_nm,
            }),
            rule_id: id.into(),
            subtype: subtype.into(),
            engine: "thm".into(),
            severity,
            confidence,
            title: entry.summary.into(),
            message: String::new(),
            remediation: entry.remediation.into(),
            location: Location::from_nm(&self.ctx.graph.metadata.entry, None, scope, x_nm, y_nm),
            related_locations: vec![],
            refs,
            nets,
            metrics: BTreeMap::new(),
            waiver: None,
            kicad_uuids: vec![],
            overlay_geometry: vec![],
        }
    }
}
impl VerificationEngine for ThermalEngine {
    fn id(&self) -> &'static str {
        "thm"
    }
    fn display_name(&self) -> &'static str {
        "Open-Physics Thermal Engine"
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
            for rule in CATALOG.iter() {
                skipped.insert(rule.id.to_owned(), RuleSkip::full("missing pcb"));
            }
        }
        skipped
    }
    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        if ctx.graph.metadata.copper_layers == 0 {
            return vec![];
        }
        let terms = topology::Terminals::new(ctx.graph);
        let mut out = vec![];
        let mut missing = vec![];
        let names: BTreeSet<_> = ctx
            .spatial
            .physical_nets
            .keys()
            .chain(ctx.graph.nets.keys())
            .collect();
        for name in names {
            let c = Rail::new(name, ctx);
            if c.current.is_none() {
                let power = ctx
                    .graph
                    .nets
                    .get(name)
                    .is_some_and(|n| n.role == NetRole::PowerRail);
                if power {
                    missing.push(name.clone())
                }
            }
            if !c.current.is_some_and(|i| i > 0.0) && !c.wide_class {
                continue;
            }
            let Some(raw) = ctx.spatial.physical_nets.get(name) else {
                continue;
            };
            let sources = ctx
                .config
                .nets
                .get(name)
                .map_or(&[][..], |n| n.source_refs.as_slice());
            let network = |sheets| topology::Network::build(ctx, raw, &terms, sources, sheets);
            let net = network(topology::Sheets::Contract);
            if c.enabled("THM-001") || c.enabled("THM-003") {
                let modes = topology::modes(
                    &net.counts(),
                    &net.links.iter().map(|e| e.ends).collect::<Vec<_>>(),
                );
                out.extend(traces::check(&c, &net, &modes));
            }
            if c.current.is_some_and(|i| i > 0.0) {
                if c.enabled("THM-002") {
                    out.extend(drop::check(&c, &net, || network(topology::Sheets::Omit)))
                }
                if c.enabled("THM-004") {
                    out.extend(vias::check(&c, &net))
                }
            }
        }
        if !missing.is_empty() && ctx.config.is_rule_enabled("THM-005", "thm") {
            let c = Rail::new(&missing[0], ctx);
            let mut d = c.finding(
                "THM-005",
                "unannotated_power_rails",
                "board",
                None,
                vec![],
                Severity::Info,
                Confidence::Medium,
            );
            d.message = format!(
                "Declare the steady-state current for {} in boardproof.toml.",
                missing.join(", ")
            );
            d.remediation = missing
                .iter()
                .map(|n| {
                    format!(
                        "[nets.{}]\n# current_a = 1.0  # Set to the rail's design current.",
                        toml_key(n)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            d.nets = missing;
            identify(&mut d, &[]);
            out.push(d)
        }
        out
    }
}
fn toml_key(s: &str) -> String {
    let mut q = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' | '\\' => {
                q.push('\\');
                q.push(ch)
            }
            c if c.is_control() => q.push_str(&format!("\\u{:04x}", c as u32)),
            c => q.push(c),
        }
    }
    q.push('"');
    q
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn current_suffix_is_strict() {
        for (s, expected) in [("VBUS_3A", 3.0), ("MOTOR_5.5A", 5.5), ("+12V_2500mA", 2.5)] {
            assert_eq!(suffix(s), Some(expected))
        }
        for s in ["ADC3A", "X_1e2A", "X_.2A", "X_2.A", "X_3A_SENSE", "X_3a"] {
            assert_eq!(suffix(s), None)
        }
    }
}
