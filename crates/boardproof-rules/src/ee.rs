//! Schematic and cross-domain electrical checks on the fitted circuit.
mod interfaces;
mod layout;
mod power;
use crate::*;
use boardproof_ir::{
    Component, ComponentRole as Role, DesignGraph, NetRole, Pin, PointNm, SyncIssue,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub struct SemanticEngine;
static CATALOG: LazyLock<Vec<RuleCatalogEntry>> = LazyLock::new(|| {
    all_rule_catalog()
        .iter()
        .copied()
        .filter(|r| r.engine == "ee")
        .collect()
});
static RULES: LazyLock<Vec<RuleDescriptor>> = LazyLock::new(|| {
    CATALOG
        .iter()
        .map(RuleCatalogEntry::as_descriptor)
        .collect()
});

struct Device<'a> {
    c: &'a Component,
    pins: Vec<&'a Pin>,
}
impl<'a> Device<'a> {
    fn named(&self, names: &[&str]) -> Option<&Pin> {
        self.pins.iter().copied().find(|p| named(p, names))
    }
    fn identity(&self) -> String {
        format!(
            "{} {} {}",
            self.c.library_id,
            self.c.properties.get("Value").map_or("", String::as_str),
            self.c
                .properties
                .get("Footprint")
                .map_or("", String::as_str)
        )
        .to_ascii_uppercase()
    }
    fn other(&self, net: &str) -> Option<&'a str> {
        if let [a, b] = self.pins.as_slice() {
            if a.net != b.net {
                if a.net == net {
                    return Some(&b.net);
                }
                if b.net == net {
                    return Some(&a.net);
                }
            }
        }
        None
    }
    fn usb_c(&self) -> bool {
        self.c.role == Role::UsbC
            || matches!(self.c.role, Role::Connector | Role::Unknown)
                && ["CC1", "CC2", "VBUS", "GND"]
                    .iter()
                    .all(|n| self.named(&[n]).is_some())
    }
    fn regulator(&self) -> bool {
        self.c.role == Role::Regulator
            || (self.c.role == Role::Ic
                && self.named(&["VI", "VIN", "IN"]).is_some()
                && self.named(&["VO", "VOUT", "OUT", "SW", "LX"]).is_some()
                && self.named(&["GND", "VSS"]).is_some())
    }
}
fn named(pin: &Pin, names: &[&str]) -> bool {
    names.iter().any(|n| pin.name.eq_ignore_ascii_case(n))
}
struct Circuit<'a> {
    parts: Vec<Device<'a>>,
    nets: BTreeMap<&'a str, Vec<usize>>,
    pads: BTreeMap<usize, BTreeMap<&'a str, Vec<usize>>>,
    drift: BTreeSet<(&'a str, &'a str)>,
    g: &'a DesignGraph,
}
impl<'a> Circuit<'a> {
    fn new(g: &'a DesignGraph) -> Self {
        let mut units = BTreeMap::<&str, Vec<&Component>>::new();
        for c in g.components.iter().filter(|c| c.on_board && c.fitted) {
            units.entry(&c.reference).or_default().push(c);
        }
        let mut parts = vec![];
        let mut nets = BTreeMap::<&str, Vec<usize>>::new();
        for (_, group) in units {
            if group[0].role == Role::Diode
                && group.len() > 1
                && group.iter().all(|c| c.pins.len() == 2)
            {
                parts.extend(group.into_iter().map(|c| Device {
                    c,
                    pins: c.pins.iter().collect(),
                }));
                continue;
            }
            if group[0].role == Role::Resistor {
                for c in group {
                    if c.pins.len() <= 2 {
                        parts.push(Device {
                            c,
                            pins: c.pins.iter().collect(),
                        });
                        continue;
                    }
                    if let Some(common) = c
                        .pins
                        .iter()
                        .find(|p| p.name.eq_ignore_ascii_case("common"))
                    {
                        for pin in c.pins.iter().filter(|p| p.number != common.number) {
                            parts.push(Device {
                                c,
                                pins: vec![common, pin],
                            });
                        }
                    } else {
                        let mut elements = BTreeMap::<_, Vec<_>>::new();
                        for p in &c.pins {
                            let Some((r, "1" | "2")) = p.name.split_once('.') else {
                                continue;
                            };
                            if r.strip_prefix('R').is_some_and(|s| {
                                !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
                            }) {
                                elements.entry(r).or_default().push(p);
                            }
                        }
                        for pins in elements
                            .into_values()
                            .filter(|pins| pins.len() == 2 && pins[0].name != pins[1].name)
                        {
                            parts.push(Device { c, pins });
                        }
                    }
                }
                continue;
            }
            let c = group[0];
            let mut pins: Vec<_> = group.iter().flat_map(|u| &u.pins).collect();
            pins.sort_by_key(|p| (&p.number, &p.net));
            pins.dedup_by_key(|p| (&p.number, &p.net));
            parts.push(Device { c, pins })
        }
        for (i, part) in parts.iter().enumerate() {
            for n in part
                .pins
                .iter()
                .map(|p| p.net.as_str())
                .collect::<BTreeSet<_>>()
            {
                nets.entry(n).or_default().push(i);
            }
        }
        let mut pads = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
        for (i, p) in g.pads.iter().enumerate() {
            pads.entry(p.footprint)
                .or_default()
                .entry(p.number.as_str())
                .or_default()
                .push(i)
        }
        let drift = g
            .sync_issues
            .iter()
            .filter_map(|issue| match issue {
                SyncIssue::PinMismatch { reference, number } => {
                    Some((reference.as_str(), number.as_str()))
                }
                _ => None,
            })
            .collect();
        Self {
            parts,
            nets,
            pads,
            drift,
            g,
        }
    }
    fn attached(&self, n: &str) -> impl Iterator<Item = &Device<'a>> {
        self.nets
            .get(n)
            .into_iter()
            .flatten()
            .map(|&i| &self.parts[i])
    }
    fn ground(&self, n: &str) -> bool {
        self.g
            .nets
            .get(n)
            .is_some_and(|r| r.role == NetRole::Ground)
    }
    fn power(&self, n: &str) -> bool {
        self.g
            .nets
            .get(n)
            .is_some_and(|r| r.role == NetRole::PowerRail)
    }
    fn pin_pads(&self, d: &Device<'_>, pin: &Pin) -> &[usize] {
        if self
            .drift
            .contains(&(d.c.reference.as_str(), pin.number.as_str()))
        {
            return &[];
        }
        d.c.footprint
            .and_then(|fp| self.pads.get(&fp)?.get(pin.number.as_str()))
            .map_or(&[], Vec::as_slice)
    }
}
fn setting<'a>(
    ctx: &'a AnalysisContext<'_>,
    id: &str,
) -> &'a boardproof_config::RuleOverrideConfig {
    static DEFAULT: LazyLock<boardproof_config::RuleOverrideConfig> =
        LazyLock::new(Default::default);
    ctx.config.rules.get(id).unwrap_or(&DEFAULT)
}
fn finding(id: &str, subtype: &str, c: &Component, nets: &[&str], message: String) -> Diagnostic {
    let entry = find_rule_catalog(id).unwrap();
    Diagnostic {
        fingerprint: String::new(),
        rule_id: id.into(),
        subtype: subtype.into(),
        engine: "ee".into(),
        severity: entry.default_severity,
        confidence: entry.confidence,
        title: entry.summary.into(),
        message,
        remediation: entry.remediation.into(),
        location: Location::from_nm(&c.file, c.source_line, &c.instance_path, None, None),
        related_locations: vec![],
        overlay_geometry: vec![],
        kicad_uuids: vec![],
        metrics: BTreeMap::new(),
        refs: vec![c.reference.clone()],
        nets: nets.iter().map(|n| n.to_string()).collect(),
        waiver: None,
    }
}
fn metric(d: &mut Diagnostic, key: &str, v: f64) {
    d.metrics
        .insert(key.into(), MetricValue::Float(libm::round(v * 1e6) / 1e6));
}
fn label(d: &mut Diagnostic, key: &str, v: &str) {
    d.metrics.insert(key.into(), MetricValue::Text(v.into()));
}
fn parity(ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
    let g = ctx.graph;
    let comps: BTreeMap<_, _> = g
        .components
        .iter()
        .map(|c| (c.reference.as_str(), c))
        .collect();
    let fps: BTreeMap<_, _> = g
        .footprints
        .iter()
        .map(|f| (f.reference.as_str(), f))
        .collect();
    let entry = find_rule_catalog("EE-012").unwrap();
    g.sync_issues
        .iter()
        .map(|s| {
            let (r, sub, msg, pin) = match s {
                SyncIssue::DuplicateFootprint(r) => (
                    r,
                    "duplicate_footprint",
                    format!("Multiple PCB footprints match schematic component {r}."),
                    None,
                ),
                SyncIssue::ReferenceMismatch {
                    board, schematic, ..
                } => (
                    board,
                    "reference_mismatch",
                    format!("PCB footprint {board} links to schematic component {schematic}."),
                    None,
                ),
                SyncIssue::MissingFootprint(r) => (
                    r,
                    "missing_footprint",
                    format!("{r} requires a PCB footprint."),
                    None,
                ),
                SyncIssue::MissingSymbol(r) => (
                    r,
                    "missing_symbol",
                    format!("PCB footprint {r} has no matching schematic symbol."),
                    None,
                ),
                SyncIssue::PinMismatch {
                    reference: r,
                    number,
                } => (
                    r,
                    "pad_net_mismatch",
                    format!("{r} pad {number} and its schematic pin have different connectivity."),
                    Some(number),
                ),
            };
            let board_location = |fp: Option<&boardproof_ir::Footprint>| {
                Location::from_nm(
                    std::path::Path::new(&g.metadata.entry)
                        .with_extension("kicad_pcb")
                        .to_string_lossy(),
                    fp.and_then(|f| f.source_line),
                    "board",
                    None,
                    None,
                )
            };
            let sch_location = |c: &Component| {
                Location::from_nm(&c.file, c.source_line, &c.instance_path, None, None)
            };
            let mut refs = vec![r.clone()];
            let mut related_locations = vec![];
            let mut kicad_uuids = vec![];
            let mut metrics = BTreeMap::new();
            let location = if let SyncIssue::ReferenceMismatch {
                board,
                schematic,
                footprint,
                component,
            } = s
            {
                let fp = footprint
                    .and_then(|i| g.footprints.get(i))
                    .filter(|f| f.reference == *board)
                    .or_else(|| fps.get(board.as_str()).copied());
                if let Some(uuid) = fp.and_then(|f| f.uuid.as_ref()) {
                    kicad_uuids.push(uuid.clone());
                }
                if let Some(c) = component
                    .and_then(|i| g.components.get(i))
                    .filter(|c| c.reference == *schematic)
                    .or_else(|| comps.get(schematic.as_str()).copied())
                {
                    related_locations.push(RelatedLocation {
                        label: format!("Linked schematic symbol {schematic}"),
                        location: sch_location(c),
                    });
                }
                refs.push(schematic.clone());
                metrics.insert("board_ref".into(), MetricValue::Text(board.clone()));
                metrics.insert("schematic_ref".into(), MetricValue::Text(schematic.clone()));
                board_location(fp)
            } else if let Some(c) = comps.get(r.as_str()) {
                sch_location(c)
            } else {
                board_location(fps.get(r.as_str()).copied())
            };
            if let Some(pin) = pin {
                metrics.insert("pin".into(), MetricValue::Text(pin.clone()));
            }
            Diagnostic {
                fingerprint: String::new(),
                rule_id: entry.id.into(),
                subtype: sub.into(),
                engine: "ee".into(),
                title: entry.summary.into(),
                severity: entry.default_severity,
                confidence: entry.confidence,
                message: msg,
                remediation: entry.remediation.into(),
                location,
                metrics,
                refs,
                nets: vec![],
                related_locations,
                kicad_uuids,
                overlay_geometry: vec![],
                waiver: None,
            }
        })
        .collect()
}
impl VerificationEngine for SemanticEngine {
    fn id(&self) -> &'static str {
        "ee"
    }
    fn display_name(&self) -> &'static str {
        "Semantic EE Linter"
    }
    fn rule_descriptors(&self) -> &[RuleDescriptor] {
        &RULES
    }
    fn catalog_entries(&self) -> &[RuleCatalogEntry] {
        &CATALOG
    }
    fn skipped_rules(&self, ctx: &AnalysisContext<'_>) -> BTreeMap<String, RuleSkip> {
        let mut skipped = BTreeMap::new();
        if ctx.graph.schematic_files.is_empty() {
            for rule in CATALOG.iter() {
                skipped.insert(rule.id.to_owned(), RuleSkip::full("missing schematic"));
            }
        } else if ctx.graph.metadata.copper_layers == 0 {
            skipped.insert("EE-002".to_owned(), RuleSkip::full("missing pcb"));
            skipped.insert("EE-004".to_owned(), RuleSkip::partial("missing pcb"));
            skipped.insert(
                "EE-008".to_owned(),
                RuleSkip::partial_audit_only("missing pcb"),
            );
            skipped.insert("EE-012".to_owned(), RuleSkip::full("missing pcb"));
        }
        skipped
    }
    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        if ctx.graph.schematic_files.is_empty() {
            return vec![];
        }
        let circuit = Circuit::new(ctx.graph);
        let routes = layout::Routes::new(ctx);
        let mut out = vec![];
        power::check(ctx, &circuit, &routes, &mut out);
        interfaces::check(ctx, &circuit, &routes, &mut out);
        if ctx.config.is_rule_enabled("EE-012", "ee") {
            out.extend(parity(ctx))
        }
        out.retain(|d| ctx.config.is_rule_enabled(&d.rule_id, "ee"));
        for d in &mut out {
            d.nets.sort();
            d.nets.dedup();
            d.refs.sort();
            d.refs.dedup();
            let mut keys = d
                .metrics
                .get("pin")
                .and_then(|x| {
                    if let MetricValue::Text(n) = x {
                        Some(vec![n.clone()])
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            if let Some(MetricValue::Text(board)) = d.metrics.get("board_ref") {
                keys.push(format!("board_ref={board}"));
                keys.extend(d.kicad_uuids.iter().cloned());
                keys.extend(d.related_locations.iter().map(|r| r.location.scope.clone()));
            }
            d.fingerprint = compute_fingerprint(&FingerprintInput {
                rule_id: &d.rule_id,
                subtype: &d.subtype,
                nets: &d.nets,
                refs: &d.refs,
                item_keys: &keys,
                scope: &d.location.scope,
                x_nm: d.location.x_nm,
                y_nm: d.location.y_nm,
            });
        }
        out
    }
}
