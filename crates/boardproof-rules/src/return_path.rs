mod connectivity;
mod detour;
mod nets;
use crate::*;
use boardproof_ir::{Feature, FillState, PointNm as P, geometry::*, nm_to_mm};
use connectivity::References;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

pub struct ReturnPathEngine;

static CATALOG: LazyLock<Vec<RuleCatalogEntry>> = LazyLock::new(|| {
    all_rule_catalog()
        .iter()
        .copied()
        .filter(|r| r.engine == "rp")
        .collect()
});

static RULES: [RuleDescriptor; 4] = [
    RuleDescriptor {
        id: "RP-001",
        engine: "rp",
        default_severity: Severity::Error,
        summary: "High-speed trace crosses a gap in its ground reference",
        description: "Project the signal centerline onto terminal-connected opposite-layer ground copper.",
    },
    RuleDescriptor {
        id: "RP-002",
        engine: "rp",
        default_severity: Severity::Warning,
        summary: "Ground return detour exceeds its budget",
        description: "Measure the bounded shortest return path across physically connected copper.",
    },
    RuleDescriptor {
        id: "RP-003",
        engine: "rp",
        default_severity: Severity::Warning,
        summary: "Insufficient opposite-side ground coverage",
        description: "Check the saved reference zone fill before analyzing return paths.",
    },
    RuleDescriptor {
        id: "RP-004",
        engine: "rp",
        default_severity: Severity::Warning,
        summary: "Differential pair has asymmetric routing",
        description: "Check intra-pair routed length and return-path continuity.",
    },
];

fn ground(net: &str, ctx: &AnalysisContext<'_>) -> bool {
    ctx.graph
        .nets
        .get(net)
        .is_some_and(|n| n.role == boardproof_ir::NetRole::Ground)
        || ctx
            .config
            .return_path
            .reference_nets
            .iter()
            .any(|n| n == net)
        || matches!(
            net.rsplit('/')
                .next()
                .unwrap_or(net)
                .to_ascii_uppercase()
                .as_str(),
            "GND" | "AGND" | "DGND" | "PGND" | "VSS" | "0V"
        )
}
fn excluded(net: &str, ctx: &AnalysisContext<'_>) -> bool {
    ground(net, ctx)
        || ctx.config.return_path.ignore_nets.iter().any(|n| n == net)
        || ctx
            .graph
            .nets
            .get(net)
            .is_some_and(|n| n.role == boardproof_ir::NetRole::PowerRail)
}
fn inferable(net: &str, ctx: &AnalysisContext<'_>) -> bool {
    ctx.config.nets.get(net).and_then(|n| n.role).is_none()
}

fn signal(net: &str, ctx: &AnalysisContext<'_>) -> bool {
    let cfg = &ctx.config.return_path;
    if excluded(net, ctx) {
        return false;
    }
    let annotated_role = ctx.config.nets.get(net).and_then(|n| n.role);
    use boardproof_config::NetRoleConfig::{Clock, DiffPair, Usb};
    if cfg.high_speed_nets.iter().any(|n| n == net)
        || matches!(annotated_role, Some(Clock | DiffPair | Usb))
        || (!cfg.high_speed_net_classes.is_empty()
            && ctx
                .graph
                .settings
                .net_classes_for(net)
                .iter()
                .any(|c| cfg.high_speed_net_classes.iter().any(|name| name == *c)))
    {
        return true;
    }
    if !inferable(net, ctx) {
        return false;
    }
    if let Some(role) = ctx.graph.nets.get(net).map(|n| n.role) {
        use boardproof_ir::NetRole::*;
        if cfg.auto_detect_nets && matches!(role, Clock | UsbDp | UsbDm | Spi | HighSpeedGeneric) {
            return true;
        }
    }
    cfg.auto_detect_nets && fast_name(net)
}
fn fast_name(net: &str) -> bool {
    let name = net.rsplit('/').next().unwrap_or(net).to_ascii_uppercase();
    matches!(
        name.as_str(),
        "USB_D+"
            | "USB_D-"
            | "USB_DP"
            | "USB_DM"
            | "D+"
            | "D-"
            | "DP"
            | "DM"
            | "USBDM"
            | "USBDP"
            | "SWDIO"
            | "CANH"
            | "CANL"
            | "MDIO"
            | "MDC"
    ) || ["CLK", "SCK", "XTAL", "OSC", "HSE"]
        .iter()
        .any(|w| name.contains(w))
        || ["SPI_", "QSPI_", "SDIO_", "MOSI", "MISO", "RMII_"]
            .iter()
            .any(|w| name.starts_with(w))
}

struct Route<'a> {
    net: &'a str,
    layer: &'a str,
    tracks: Vec<(usize, bool)>,
}
/// Walk through degree-two vertices and straight through a branch when
/// exactly one collinear continuation exists on each side.
fn routes<'a>(ctx: &AnalysisContext<'a>, pairs: &[nets::Pair]) -> Vec<Route<'a>> {
    let mut groups = BTreeMap::<(&str, &str), Vec<usize>>::new();
    let pair_nets: BTreeSet<_> = pairs
        .iter()
        .flat_map(|p| [p.pos.as_str(), p.neg.as_str()])
        .collect();
    let mut pin_nets = BTreeSet::new();
    if ctx.config.return_path.auto_detect_nets {
        let mut pads = BTreeMap::<_, Vec<_>>::new();
        for p in &ctx.graph.pads {
            if let Some(net) = p.net.as_deref() {
                if p.pin_function
                    .as_deref()
                    .is_some_and(|name| name.split('/').any(fast_name))
                {
                    pin_nets.insert(net);
                }
                pads.entry((p.footprint, p.number.as_str()))
                    .or_default()
                    .push(net);
            }
        }
        for c in &ctx.graph.components {
            for pin in c.pins.iter().filter(|p| p.name.split('/').any(fast_name)) {
                if let Some(fp) = c.footprint {
                    if let Some(nets) = pads.get(&(fp, pin.number.as_str())) {
                        pin_nets.extend(nets.iter().copied());
                    }
                }
            }
        }
    }
    let mut selected = BTreeMap::new();
    for (i, t) in ctx.graph.tracks.iter().enumerate() {
        if t.mid.is_none() && t.start == t.end {
            continue;
        }
        if let Some(net) = t.net.as_deref().filter(|&n| {
            *selected.entry(n).or_insert_with(|| {
                signal(n, ctx)
                    || pair_nets.contains(n)
                    || (pin_nets.contains(n) && inferable(n, ctx) && !excluded(n, ctx))
            })
        }) {
            if matches!(t.layer.as_str(), "F.Cu" | "B.Cu") {
                groups.entry((net, &t.layer)).or_default().push(i);
            }
        }
    }
    let mut routes = vec![];
    for ((net, layer), ids) in groups {
        let mut ends = BTreeMap::<P, Vec<usize>>::new();
        for &id in &ids {
            let t = &ctx.graph.tracks[id];
            ends.entry(t.start).or_default().push(id);
            ends.entry(t.end).or_default().push(id);
        }
        let mut visited = BTreeSet::new();
        let mut continuation = BTreeMap::new();
        for (&p, incident) in &ends {
            let mut connect = |i, j| {
                continuation.insert((p, i), j);
                continuation.insert((p, j), i);
            };
            if let [i, j] = incident.as_slice() {
                connect(*i, *j);
                continue;
            }
            if incident.len() < 3 {
                continue;
            }
            let direction = |i: usize| {
                let line = &ctx.spatial.centerlines[i];
                let q = if line.first() == Some(&p) {
                    line.iter().find(|&&v| v != p)
                } else {
                    line.iter().rev().find(|&&v| v != p)
                }?;
                let (x, y) = (
                    i128::from(q.x) - i128::from(p.x),
                    i128::from(q.y) - i128::from(p.y),
                );
                let (mut a, mut b) = (x.abs(), y.abs());
                while b != 0 {
                    (a, b) = (b, a % b);
                }
                Some((x / a, y / a))
            };
            let mut directions = BTreeMap::<_, Vec<_>>::new();
            for &id in incident {
                if let Some(d) = direction(id) {
                    directions.entry(d).or_default().push(id);
                }
            }
            for (&(x, y), ids) in &directions {
                if let ([i], Some([j])) =
                    (ids.as_slice(), directions.get(&(-x, -y)).map(Vec::as_slice))
                {
                    connect(*i, *j);
                }
            }
        }
        let starts = ends
            .iter()
            .flat_map(|(&p, ids)| ids.iter().map(move |&i| (p, i)))
            .filter(|end| !continuation.contains_key(end))
            .chain(
                ids.iter()
                    .map(|&i| (ctx.graph.tracks[i].start.min(ctx.graph.tracks[i].end), i)),
            );
        for (mut point, mut id) in starts {
            let mut tracks = vec![];
            while visited.insert(id) {
                let track = &ctx.graph.tracks[id];
                let reverse = point != track.start;
                tracks.push((id, reverse));
                point = if reverse { track.start } else { track.end };
                let Some(&next) = continuation.get(&(point, id)) else {
                    break;
                };
                id = next;
            }
            if !tracks.is_empty() {
                routes.push(Route { net, layer, tracks });
            }
        }
    }
    routes
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Under {
    Reference(usize),
    Slot,
    Trace,
    Floating,
}

#[derive(Clone)]
struct Piece {
    a: P,
    b: P,
    length: f64,
    track: usize,
    reference: Option<usize>,
    slot: bool,
    trace: bool,
    floating: bool,
}

fn chord(
    ctx: &AnalysisContext<'_>,
    refs: &References,
    layer: &str,
    a: P,
    b: P,
    id: usize,
    out: &mut Vec<Piece>,
) {
    if a == b {
        return;
    }
    let mut events = vec![];
    for i in ctx.spatial.query(layer, [a, b].into_iter()) {
        let s = &ctx.spatial.surfaces[i];
        let is_ground = s.net.as_deref().is_some_and(|n| ground(n, ctx));
        let role = match s.feature {
            Feature::Island if is_ground && refs.grounded.contains(&refs.component[i]) => {
                Under::Reference(i)
            }
            Feature::Floating | Feature::Island if is_ground => Under::Floating,
            Feature::Track(_) if !is_ground => Under::Trace,
            Feature::Slot => Under::Slot,
            _ => continue,
        };
        for (lo, hi) in s.intervals(a, b) {
            events.push((lo, role, 1_i32));
            events.push((hi, role, -1));
        }
    }
    events.sort_by(|l, r| l.0.total_cmp(&r.0));
    let mut active = BTreeMap::<Under, i32>::new();
    let mut lo = 0.0;
    let length = distance(a, b);
    for (hi, role, delta) in events.into_iter().chain([(1.0, Under::Slot, 0)]) {
        if hi > lo {
            let reference = match active.first_key_value() {
                Some((Under::Reference(i), _)) => Some(*i),
                _ => None,
            };
            out.push(Piece {
                a: interpolate(a, b, lo),
                b: interpolate(a, b, hi),
                length: (hi - lo) * length,
                track: id,
                reference,
                slot: active.contains_key(&Under::Slot),
                trace: active.contains_key(&Under::Trace),
                floating: active.contains_key(&Under::Floating),
            });
        }
        let count = active.entry(role).or_default();
        *count += delta;
        if *count == 0 {
            active.remove(&role);
        }
        lo = hi;
    }
}
/// Stations come from actual pad/track copper contacts in the IR physical graph.
fn pad_stations(ctx: &AnalysisContext<'_>) -> BTreeMap<usize, BTreeSet<i64>> {
    use boardproof_ir::{CopperEdge, CopperNode};
    let mut taps = BTreeMap::<_, BTreeSet<_>>::new();
    for net in ctx.spatial.physical_nets.values() {
        let terminals: BTreeSet<_> = net
            .node_indices()
            .filter(|&i| matches!(net[i], CopperNode::Pad(_)))
            .flat_map(|i| net.neighbors(i))
            .collect();
        for edge in net.raw_edges() {
            if let CopperEdge::Track {
                track,
                start_nm,
                length_nm,
                ..
            } = edge.weight
            {
                for (node, at) in [
                    (edge.source(), start_nm),
                    (edge.target(), start_nm + length_nm),
                ] {
                    if terminals.contains(&node) {
                        taps.entry(track).or_default().insert(at);
                    }
                }
            }
        }
    }
    taps
}

fn outside_escapes(
    parts: Vec<Piece>,
    mut taps: Vec<f64>,
    total: f64,
    margin: f64,
    closed: bool,
) -> Vec<Piece> {
    if taps.is_empty() || margin == 0.0 {
        return parts;
    }
    taps.sort_by(f64::total_cmp);
    if closed {
        taps.insert(0, taps[taps.len() - 1] - total);
        taps.push(taps[1] + total);
    }
    let mut keep = Vec::new();
    let mut start = 0.0_f64;
    for tap in taps {
        let end = (tap - margin).clamp(0., total);
        if start < end {
            keep.push((start, end));
        }
        start = start.max(tap + margin);
    }
    if start < total {
        keep.push((start, total));
    }
    let mut pos = 0.;
    let mut range = 0;
    let mut out = Vec::new();
    for p in parts {
        let end = pos + p.length;
        while range < keep.len() {
            let (a, b) = keep[range];
            if a >= end {
                break;
            }
            let lo = a.max(pos);
            let hi = b.min(end);
            if lo < hi {
                if lo == pos && hi == end {
                    out.push(p.clone());
                } else {
                    out.push(Piece {
                        a: interpolate(p.a, p.b, (lo - pos) / p.length),
                        b: interpolate(p.a, p.b, (hi - pos) / p.length),
                        length: hi - lo,
                        ..p.clone()
                    });
                }
            }
            if b > end {
                break;
            }
            range += 1;
        }
        pos = end;
    }
    out
}

struct Items {
    keys: Vec<String>,
    uuids: Vec<String>,
}
impl Items {
    fn reference(
        ctx: &AnalysisContext<'_>,
        key: String,
        islands: impl IntoIterator<Item = usize>,
    ) -> Self {
        let uuids = islands
            .into_iter()
            .filter_map(|i| ctx.spatial.island_zones.get(&i))
            .flatten()
            .filter_map(|&z| ctx.graph.zones[z].uuid.clone())
            .collect::<BTreeSet<_>>();
        Self {
            keys: vec![key],
            uuids: uuids.into_iter().collect(),
        }
    }
    fn tracks(ctx: &AnalysisContext<'_>, indices: impl IntoIterator<Item = usize>) -> Self {
        let mut keys = BTreeSet::new();
        let mut uuids = BTreeSet::new();
        for id in indices {
            let t = &ctx.graph.tracks[id];
            if let Some(uuid) = &t.uuid {
                uuids.insert(uuid.clone());
                keys.insert(uuid.clone());
            } else {
                let point = |p: P| {
                    format!(
                        "{},{}",
                        quantize_to_0_1mm(Some(p.x)),
                        quantize_to_0_1mm(Some(p.y))
                    )
                };
                let (a, b) = (t.start.min(t.end), t.start.max(t.end));
                let mid = t.mid.map(point).unwrap_or_default();
                keys.insert(format!("track:{}:{}-{mid}-{}", t.layer, point(a), point(b)));
            }
        }
        Self {
            keys: keys.into_iter().collect(),
            uuids: uuids.into_iter().collect(),
        }
    }
}
fn diagnostic(
    ctx: &AnalysisContext<'_>,
    rule: &RuleDescriptor,
    subtype: &str,
    layer: &str,
    net: &str,
    point: Option<P>,
    items: &Items,
) -> Diagnostic {
    let nets = vec![net.to_owned()];
    let x_nm = point.map(|p| p.x);
    let y_nm = point.map(|p| p.y);
    let fingerprint = compute_fingerprint(&FingerprintInput {
        rule_id: rule.id,
        subtype,
        refs: &[],
        nets: &nets,
        item_keys: &items.keys,
        scope: layer,
        x_nm,
        y_nm,
    });
    Diagnostic {
        fingerprint,
        rule_id: rule.id.into(),
        subtype: subtype.into(),
        engine: "rp".into(),
        severity: rule.default_severity,
        confidence: Confidence::Exact,
        title: rule.summary.into(),
        message: String::new(),
        remediation: String::new(),
        location: Location::from_nm(&ctx.graph.metadata.entry, None, layer, x_nm, y_nm),
        related_locations: vec![],
        overlay_geometry: vec![],
        kicad_uuids: items.uuids.clone(),
        metrics: BTreeMap::new(),
        refs: vec![],
        nets,
        waiver: None,
    }
}

fn gap(
    ctx: &AnalysisContext<'_>,
    refs: &References,
    route: &Route<'_>,
    layer: &str,
    parts: &[Piece],
    entry: Option<usize>,
    exit: Option<usize>,
) -> Option<Diagnostic> {
    let length = libm::round(parts.iter().map(|p| p.length).sum()) as i64;
    let topology = match (entry, exit) {
        (Some(_), Some(_)) => "interior_crossing",
        (None, None) => "wholly_unreferenced",
        _ => "uncovered_end",
    };
    if length <= 0
        || (length <= ctx.config.return_path.min_split_crossing_nm
            && (entry.is_none()
                || exit.is_none()
                || (entry == exit && !parts.iter().any(|p| p.slot || p.trace))))
    {
        return None;
    }
    let surfaces = &ctx.spatial.surfaces;
    let name = |i: usize| surfaces[i].net.as_deref().unwrap_or("");
    let floating = libm::round(parts.iter().filter(|p| p.floating).map(|p| p.length).sum()) as i64;
    let cause = match entry.zip(exit) {
        Some((a, b)) if name(a) != name(b) => "domain_split",
        Some((a, b)) if refs.component[a] != refs.component[b] => "disconnected_island",
        _ if parts.iter().any(|p| p.slot) => "board_slot",
        _ if parts.iter().any(|p| p.trace) => "trace_cut",
        _ if floating > 0 => "floating_island",
        _ => "unpoured_void",
    };
    // Saved track boundaries are editor details. Key the crossing by its directed
    // copper gap, retaining exact nm to distinguish nearby traces in one waiver bin.
    let mut path = Vec::new();
    for point in std::iter::once(parts[0].a).chain(parts.iter().map(|p| p.b)) {
        if path.last() == Some(&point) {
            continue;
        }
        while let [.., a, b] = path.as_slice() {
            if orient(*a, *b, point) != 0 || !(a.min(&point)..=a.max(&point)).contains(&b) {
                break;
            }
            path.pop();
        }
        path.push(point);
    }
    let key = path
        .iter()
        .map(|p| format!("{},{}", p.x, p.y))
        .collect::<Vec<_>>()
        .join("/");
    let mut d = diagnostic(
        ctx,
        &RULES[0],
        cause,
        route.layer,
        route.net,
        Some(parts[0].a),
        &Items::reference(ctx, key, entry.into_iter().chain(exit)),
    );
    d.location.line = ctx.graph.tracks[parts[0].track].source_line;
    d.message = format!(
        "{} lacks connected ground on {} for {:.3} mm.",
        route.net,
        layer,
        nm_to_mm(length)
    );
    d.remediation =
        "Route this section over a continuous ground pour or restore ground continuity beneath it."
            .into();
    let text = |s: &str| MetricValue::Text(s.into());
    for (k, v) in [
        ("net", text(route.net)),
        ("signal_layer", text(route.layer)),
        ("reference_layer", text(layer)),
        ("gap_length_mm", MetricValue::Float(nm_to_mm(length))),
        (
            "floating_overlap_mm",
            MetricValue::Float(nm_to_mm(floating)),
        ),
        (
            "entry_ref_net",
            entry.map_or(MetricValue::Null, |i| text(name(i))),
        ),
        (
            "exit_ref_net",
            exit.map_or(MetricValue::Null, |i| text(name(i))),
        ),
        ("gap_topology", text(topology)),
        ("split_type", text(cause)),
    ] {
        d.metrics.insert(k.into(), v);
    }
    let mm = |p: &P| (nm_to_mm(p.x), nm_to_mm(p.y));
    let width = ctx.graph.tracks[parts[0].track].width_nm;
    d.overlay_geometry.push(OverlayPrimitive::Polyline {
        points_mm: path.iter().map(mm).collect(),
        width_mm: nm_to_mm(width),
        dashed: false,
        style: OverlayStyle::Error,
    });
    if let Ok(rings) = stroke(&path, width) {
        for r in rings {
            d.overlay_geometry.push(OverlayPrimitive::Polygon {
                ring_mm: r.iter().map(mm).collect(),
                style: OverlayStyle::Error,
            });
        }
    }
    Some(d)
}

fn lateral_corridor(a: P, b: P, margin: i64) -> Ring {
    let scale = margin as f64 / distance(a, b);
    let dx = libm::round((a.y as f64 - b.y as f64) * scale) as i64;
    let dy = libm::round((b.x as f64 - a.x as f64) * scale) as i64;
    let offset =
        |p: P, sign: i64| P::new(p.x.saturating_add(sign * dx), p.y.saturating_add(sign * dy));
    vec![offset(a, -1), offset(b, -1), offset(b, 1), offset(a, 1)]
}

// The projection already supplies a covered centerline. The corridor extends
// beyond its island iff a boundary edge intersects the corridor's open interior.
// Use the separating axes of the convex corridor and the candidate segment.
fn corridor_boundary(surface: &boardproof_ir::Surface, corridor: &[P]) -> Vec<(P, P)> {
    let mut lo = corridor[0];
    let mut hi = lo;
    for p in corridor {
        lo = P::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = P::new(hi.x.max(p.x), hi.y.max(p.y));
    }
    surface.edges_in_box(lo, hi)
}

fn enters_corridor(a: P, b: P, corridor: &[P]) -> bool {
    edges(corridor).all(|(u, v)| orient(u, v, a) > 0 || orient(u, v, b) > 0)
        && corridor.iter().any(|&p| orient(a, b, p) > 0)
        && corridor.iter().any(|&p| orient(a, b, p) < 0)
}

/// Optional lateral edge warning for an otherwise covered centerline.
fn near_edge(
    ctx: &AnalysisContext<'_>,
    route: &Route<'_>,
    layer: &str,
    parts: &[Piece],
) -> Option<Diagnostic> {
    let margin = ctx.config.return_path.edge_proximity_margin_nm;
    if margin <= 0 {
        return None;
    }
    let mut pieces = parts.iter().peekable();
    while let Some(p) = pieces.next() {
        let Some(reference) = p.reference else {
            continue;
        };
        if p.a == p.b {
            continue;
        }
        let mut end = p.b;
        while let Some(q) = pieces.next_if(|q| {
            q.reference == p.reference
                && q.a == end
                && orient(p.a, end, q.b) == 0
                && (p.a.min(q.b)..=p.a.max(q.b)).contains(&end)
        }) {
            end = q.b;
        }
        let corridor = lateral_corridor(p.a, end, margin);
        // Each island is already the union of the connected fill on this net and layer.
        let surface = &ctx.spatial.surfaces[reference];
        if corridor_boundary(surface, &corridor)
            .into_iter()
            .any(|(a, b)| enters_corridor(a, b, &corridor))
        {
            let mut d = diagnostic(
                ctx,
                &RULES[0],
                "pour_edge_proximity",
                route.layer,
                route.net,
                Some(p.a),
                &Items::reference(
                    ctx,
                    format!("{},{}-{},{}", p.a.x, p.a.y, end.x, end.y),
                    [reference],
                ),
            );
            d.location.line = ctx.graph.tracks[p.track].source_line;
            d.severity = Severity::Warning;
            d.title = "High-speed trace runs near a ground-pour edge".into();
            d.message = format!(
                "The configured lateral margin around {} extends beyond connected ground on {}.",
                route.net, layer
            );
            d.remediation = "Move the trace farther inside the reference pour.".into();
            d.metrics.insert(
                "edge_proximity_margin_mm".into(),
                MetricValue::Float(nm_to_mm(margin)),
            );
            return Some(d);
        }
    }
    None
}

impl VerificationEngine for ReturnPathEngine {
    fn id(&self) -> &'static str {
        "rp"
    }
    fn display_name(&self) -> &'static str {
        "Two-layer return path"
    }
    fn rule_descriptors(&self) -> &[RuleDescriptor] {
        &RULES
    }
    fn catalog_entries(&self) -> &[RuleCatalogEntry] {
        &CATALOG
    }
    fn skipped_rules(&self, ctx: &AnalysisContext<'_>) -> BTreeMap<String, RuleSkip> {
        let mut skipped = BTreeMap::new();
        let layers = ctx.graph.metadata.copper_layers;
        let has_outer_pair = ["F.Cu", "B.Cu"]
            .iter()
            .all(|l| ctx.graph.stackup.copper.contains_key(*l));
        if layers == 0 {
            for rule in CATALOG.iter() {
                skipped.insert(rule.id.to_owned(), RuleSkip::full("missing pcb"));
            }
        } else if layers != 2 {
            let reason =
                format!("Two-layer return-path analysis skipped on a {layers}-copper-layer board.");
            for rule in CATALOG.iter() {
                skipped.insert(rule.id.to_owned(), RuleSkip::full(reason.clone()));
            }
        } else if !has_outer_pair {
            let reason =
                "Two-layer return-path analysis requires both F.Cu and B.Cu copper layers.";
            for rule in CATALOG.iter() {
                skipped.insert(rule.id.to_owned(), RuleSkip::full(reason));
            }
        }
        skipped
    }
    fn run(&self, ctx: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        if ctx.graph.metadata.copper_layers != 2
            || !["F.Cu", "B.Cu"]
                .iter()
                .all(|l| ctx.graph.stackup.copper.contains_key(*l))
        {
            return vec![];
        }
        let mut out = vec![];
        let mut skipped = BTreeSet::new();
        for (z, &state) in ctx.graph.zones.iter().zip(&ctx.spatial.zone_states) {
            let Some(net) = z.net.as_deref().filter(|n| ground(n, ctx)) else {
                continue;
            };
            let reason = match state {
                FillState::Unfilled => {
                    skipped.insert(z.layer.as_str());
                    "unfilled"
                }
                FillState::StaleFillDetected => "stale_fill_detected",
                _ => continue,
            };
            let mut d = diagnostic(
                ctx,
                &RULES[2],
                reason,
                &z.layer,
                net,
                z.outline.first().and_then(|r| r.first()).copied(),
                &Items {
                    keys: vec![z.id.clone()],
                    uuids: z.uuid.iter().cloned().collect(),
                },
            );
            d.title = "Ground zone fill needs attention".into();
            d.location.line = z.source_line;
            d.message = if state == FillState::Unfilled {
                format!("Ground zone on {} has no saved fill.", z.layer)
            } else {
                format!(
                    "Cached ground fill on {} conflicts with the current board geometry.",
                    z.layer
                )
            };
            d.remediation =
                "Press B in KiCad to refill zones, save the board, and run the check again.".into();
            out.push(d);
        }
        let refs = References::build(ctx);
        let pairs = nets::pairs(ctx);
        let selected = routes(ctx, &pairs);
        let pad_stations = pad_stations(ctx);
        let projected: Vec<_> = selected
            .into_par_iter()
            .map(|route| project(ctx, &refs, route, &skipped, &pad_stations))
            .collect();

        let (detours, (coverage, symmetry)) = rayon::join(
            || detour::findings(ctx, &refs, &projected),
            || {
                rayon::join(
                    || nets::coverage(ctx, &projected),
                    || nets::symmetry(ctx, &refs, &pairs, &projected),
                )
            },
        );
        out.extend(detours);
        out.extend(coverage);
        out.extend(symmetry);
        for projection in projected {
            out.extend(projection.edge);
            out.extend(projection.crossings.into_iter().map(|c| c.finding));
        }
        out
    }
}

fn crossing_midpoint(pieces: &[Piece]) -> P {
    let mut left = pieces.iter().map(|p| p.length).sum::<f64>() / 2.;
    for p in pieces {
        if left <= p.length {
            return interpolate(p.a, p.b, left / p.length);
        }
        left -= p.length;
    }
    pieces.last().unwrap().b
}

struct Crossing {
    midpoint: P,
    range: std::ops::Range<usize>,
    anchors: Option<(usize, usize)>,
    finding: Diagnostic,
}
struct Projected<'a> {
    route: Route<'a>,
    parts: Vec<Piece>,
    crossings: Vec<Crossing>,
    edge: Option<Diagnostic>,
    skipped: bool,
}
fn project<'a>(
    ctx: &AnalysisContext<'a>,
    refs: &References,
    route: Route<'a>,
    skipped: &BTreeSet<&str>,
    pad_stations: &BTreeMap<usize, BTreeSet<i64>>,
) -> Projected<'a> {
    let layer = if route.layer == "F.Cu" {
        "B.Cu"
    } else {
        "F.Cu"
    };
    let skipped = skipped.contains(layer);
    let mut parts = vec![];
    let mut taps = Vec::new();
    let mut offset = 0.;
    for &(i, reverse) in &route.tracks {
        let first = parts.len();
        let line = &ctx.spatial.centerlines[i];
        let mut append = |a: P, b: P| {
            if skipped {
                if a != b {
                    parts.push(Piece {
                        a,
                        b,
                        track: i,
                        length: distance(a, b),
                        reference: None,
                        slot: false,
                        trace: false,
                        floating: false,
                    });
                }
            } else {
                chord(ctx, refs, layer, a, b, i, &mut parts);
            }
        };
        if reverse {
            for w in line.windows(2).rev() {
                append(w[1], w[0]);
            }
        } else {
            for w in line.windows(2) {
                append(w[0], w[1]);
            }
        }

        // Project against the bounded-error polygonal arc but retain its analytic routed length.
        if let Some(mid) = ctx.graph.tracks[i].mid {
            let track = &ctx.graph.tracks[i];
            let chords: f64 = line.windows(2).map(|w| distance(w[0], w[1])).sum();
            if chords > 0.0 {
                let scale = arc_length(track.start, mid, track.end) / chords;
                for p in &mut parts[first..] {
                    p.length *= scale;
                }
            }
        }
        let length: f64 = parts[first..].iter().map(|p| p.length).sum();
        if let Some(stations) = pad_stations.get(&i) {
            for &station in stations {
                let at = if station == length.round() as i64 {
                    length
                } else {
                    (station as f64).min(length)
                };
                taps.push(offset + if reverse { length - at } else { at });
            }
        }
        offset += length;
    }
    if parts.is_empty() {
        return Projected {
            route,
            parts,
            crossings: vec![],
            edge: None,
            skipped,
        };
    }
    let closed = parts.first().map(|p| p.a) == parts.last().map(|p| p.b);
    let margin = ctx.config.return_path.pad_escape_margin_nm as f64;
    let mut parts = outside_escapes(parts, taps, offset, margin, closed);
    if skipped {
        return Projected {
            route,
            parts,
            crossings: vec![],
            edge: None,
            skipped,
        };
    }
    if closed && parts.first().map(|p| p.a) == parts.last().map(|p| p.b) {
        if let Some(anchor) = parts.iter().position(|p| p.reference.is_some()) {
            parts.rotate_left(anchor);
        }
    }
    let edge = near_edge(ctx, &route, layer, &parts);
    let mut crossings = vec![];
    let mut start = 0;
    while start < parts.len() {
        if parts[start].reference.is_some() {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < parts.len()
            && parts[end].reference.is_none()
            && parts[end - 1].b == parts[end].a
        {
            end += 1;
        }
        let entry = start
            .checked_sub(1)
            .filter(|&i| parts[i].b == parts[start].a)
            .and_then(|i| parts[i].reference);
        let exit = parts
            .get(end)
            .or_else(|| {
                if closed && parts.first()?.a == parts.last()?.b {
                    parts.first()
                } else {
                    None
                }
            })
            .filter(|p| p.a == parts[end - 1].b)
            .and_then(|p| p.reference);
        if let Some(d) = gap(ctx, refs, &route, layer, &parts[start..end], entry, exit) {
            crossings.push(Crossing {
                midpoint: crossing_midpoint(&parts[start..end]),
                range: start..end,
                anchors: entry.zip(exit),
                finding: d,
            });
        }
        start = end;
    }
    Projected {
        route,
        parts,
        crossings,
        edge,
        skipped: false,
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn indexed_boundaries_match_polygon_difference_with_remote_drills() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../tests/fixtures/rp/rp001_floating_island_excluded/via_to_terminal.kicad_pcb",
        );
        let mut board = boardproof_kicad::load_target(&file).unwrap();
        let probes = [
            (
                P::new(1_000_000, 800_000),
                P::new(4_000_000, 800_000),
                100_000,
            ),
            (
                P::new(1_000_000, 600_000),
                P::new(4_000_000, 600_000),
                100_000,
            ),
            (
                P::new(1_000_000, 2_500_000),
                P::new(4_000_000, 2_950_000),
                100_000,
            ),
            (
                P::new(1_000_000, 2_900_000),
                P::new(4_000_000, 2_900_000),
                100_000,
            ),
        ];
        let measure = |g: &boardproof_ir::DesignGraph| {
            let spatial = SpatialIndex::build(g).unwrap();
            let island = spatial
                .surfaces
                .iter()
                .find(|s| s.layer == "B.Cu" && s.feature == Feature::Island)
                .unwrap();
            let work = probes.map(|(a, b, m)| {
                let corridor = lateral_corridor(a, b, m);
                let candidates = corridor_boundary(island, &corridor);
                let oracle = boolean(
                    std::slice::from_ref(&corridor),
                    &island.region,
                    Boolean::Difference,
                )
                .unwrap();
                assert_eq!(
                    candidates
                        .iter()
                        .any(|&(a, b)| enters_corridor(a, b, &corridor)),
                    !oracle.is_empty()
                );
                (candidates.len(), oracle.is_empty())
            });
            (work, island.vertex_count())
        };
        let (before, n) = measure(&board);
        assert_eq!(before.map(|(_, clean)| clean), [false, true, false, true]);
        let via = board.vias[0].clone();
        for x in 0..12 {
            let mut drill = via.clone();
            drill.uuid = None;
            drill.center = P::new(
                7_000_000 + 500_000 * (x % 4),
                -1_600_000 + 500_000 * (x / 4),
            );
            board.vias.push(drill);
        }
        let (after, m) = measure(&board);
        assert!(m > n + 64);
        assert_eq!(before, after);
    }
}
