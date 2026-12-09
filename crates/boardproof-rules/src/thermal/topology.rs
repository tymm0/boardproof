use super::*;
use boardproof_ir::{ComponentRole as Role, CopperEdge, CopperGraph, CopperNode, Feature};
use petgraph::{unionfind::UnionFind, visit::EdgeRef};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Mode {
    Tap,
    Bound,
    Series,
}
impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Series => "series_established",
            Self::Bound => "upper_bound",
            Self::Tap => "high_impedance_tap",
        }
    }
    pub fn severity(self) -> Severity {
        if self == Self::Series {
            Severity::Error
        } else {
            Severity::Warning
        }
    }
    pub fn confidence(self) -> Confidence {
        if self == Self::Series {
            Confidence::High
        } else {
            Confidence::Medium
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Terminal {
    Connector,
    Source,
    Load,
    Tap,
}
pub(super) struct Terminals<'a> {
    graph: &'a boardproof_ir::DesignGraph,
    fitted: BTreeMap<usize, bool>,
    pins: BTreeMap<(usize, &'a str), (&'a boardproof_ir::Component, &'a boardproof_ir::Pin)>,
}
impl<'a> Terminals<'a> {
    pub fn new(g: &'a boardproof_ir::DesignGraph) -> Self {
        let mut pins = BTreeMap::new();
        let mut fitted = BTreeMap::new();
        for c in &g.components {
            if let Some(i) = c.footprint {
                fitted.insert(i, c.fitted);
                for p in &c.pins {
                    pins.insert((i, p.number.as_str()), (c, p));
                }
            }
        }
        Self {
            graph: g,
            pins,
            fitted,
        }
    }
    fn role(&self, i: usize, sources: &[String]) -> Terminal {
        let p = &self.graph.pads[i];
        let fp = &self.graph.footprints[p.footprint];
        let linked = self.pins.get(&(p.footprint, p.number.as_str()));
        if !self.fitted.get(&p.footprint).copied().unwrap_or(!fp.dnp) {
            return Terminal::Tap;
        }
        if sources.contains(&fp.reference) {
            return Terminal::Source;
        }
        let role = linked.map_or_else(
            || Role::classify(&fp.reference, &fp.library_id),
            |(c, _)| c.role,
        );
        let pin = linked
            .map(|(_, p)| p.name.as_str())
            .filter(|name| !name.is_empty())
            .or(p.pin_function.as_deref())
            .unwrap_or_default()
            .to_ascii_uppercase();
        let battery = fp
            .reference
            .strip_prefix("BT")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            || fp.library_id.to_ascii_lowercase().contains("battery");
        if sources.is_empty()
            && (battery
                || linked
                    .map(|(_, p)| p.electrical_type.as_str())
                    .filter(|ty| !ty.is_empty())
                    .or(p.pin_type.as_deref())
                    == Some("power_out")
                || (role == Role::Regulator && matches!(pin.as_str(), "OUT" | "VOUT" | "VO")))
        {
            return Terminal::Source;
        }
        let passive_tap = match role {
            // A low-ohmic shunt, fuse resistor or series load can carry rail current.
            Role::Resistor => linked
                .and_then(|(c, _)| c.value.resistance_ohm)
                .or_else(|| {
                    fp.properties.get("Value").and_then(|v| {
                        boardproof_ir::EngineeringValue::parse(v, Role::Resistor, &fp.properties)
                            .resistance_ohm
                    })
                })
                .is_some_and(|r| r >= 1000.0),
            Role::TestPoint | Role::Capacitor | Role::MountingHole => true,
            _ => false,
        };
        if passive_tap
            || matches!(pin.as_str(), "FB" | "VSENSE" | "SENSE" | "VFB")
            || pin.starts_with("ADC")
        {
            Terminal::Tap
        } else if sources.is_empty() && matches!(role, Role::Connector | Role::UsbC) {
            Terminal::Connector
        } else {
            Terminal::Load
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Trace { track: usize, start: i64 },
    Barrel { via: usize, from: usize, to: usize },
    PlatedPad,
}
pub(super) struct Link {
    pub ends: [usize; 2],
    pub part: Part,
    pub length: i64,
    pub area: f64,
    pub k: f64,
}
pub(super) struct Network {
    pub links: Vec<Link>,
    pub pads: Vec<(usize, usize, Terminal)>,
    pub nodes: usize,
    pub unmodeled_joints: BTreeSet<usize>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sheets {
    Contract,
    Omit,
}
impl Network {
    pub fn build(
        ctx: &AnalysisContext<'_>,
        raw: &CopperGraph,
        term: &Terminals<'_>,
        sources: &[String],
        sheets: Sheets,
    ) -> Self {
        // Regions wholly inside the union of routed copper add no sheet conductance.
        // Other extended surfaces establish connectivity but have no sheet-resistance model.
        let mut redundant = BTreeSet::new();
        let mut surfaces = Vec::new();
        for n in raw.node_indices() {
            let CopperNode::Surface(id) = raw[n] else {
                continue;
            };
            if sheets == Sheets::Omit {
                continue;
            }
            let s = &ctx.spatial.surfaces[id];
            let copper = ctx
                .spatial
                .query(&s.layer, s.search_box(0).into_iter())
                .into_iter()
                .map(|i| &ctx.spatial.surfaces[i])
                .filter(|t| matches!(t.feature, Feature::Track(_)) && t.net == s.net)
                .flat_map(|t| t.region.iter().cloned())
                .collect::<Vec<_>>();
            if !copper.is_empty()
                && boardproof_ir::geometry::boolean(
                    &s.region,
                    &copper,
                    boardproof_ir::geometry::Boolean::Difference,
                )
                .is_ok_and(|remaining| remaining.is_empty())
            {
                redundant.insert(n);
            } else {
                surfaces.push(n);
            }
        }
        // A wide end cap can reach a subdivision station farther down the same
        // continuous centerline. Such a contact would short part of the run.
        let mut axes = BTreeMap::<_, Vec<_>>::new();
        let mut runs = BTreeMap::new();
        for i in raw.node_indices() {
            let CopperNode::TrackPoint { track, .. } = raw[i] else {
                continue;
            };
            if runs.insert(track, track).is_none() {
                let t = &ctx.graph.tracks[track];
                if t.mid.is_none() && t.start != t.end {
                    let (dx, dy) = traces::direction(t.start, t.end);
                    let offset = i128::from(dx) * i128::from(t.start.y)
                        - i128::from(dy) * i128::from(t.start.x);
                    axes.entry((&t.layer, dx, dy, offset)).or_default().push((
                        t.start.min(t.end),
                        t.start.max(t.end),
                        track,
                    ));
                }
            }
        }
        for spans in axes.values_mut() {
            spans.sort_unstable();
            let (_, mut end, mut run) = spans[0];
            for &(a, b, t) in spans.iter() {
                if a > end {
                    run = t;
                }
                end = end.max(b);
                runs.insert(t, run);
            }
        }
        let mut joints = UnionFind::new(raw.node_count());
        for e in raw.edge_references() {
            if matches!(e.weight(), CopperEdge::Contact)
                && !matches!(raw[e.source()], CopperNode::Surface(_))
                && !matches!(raw[e.target()], CopperNode::Surface(_))
            {
                if matches!((raw[e.source()], raw[e.target()]), (
                    CopperNode::TrackPoint { track: t, at: a },
                    CopperNode::TrackPoint { track: u, at: b },
                ) if a != b && runs[&t] == runs[&u])
                {
                    continue;
                }
                joints.union(e.source().index(), e.target().index());
            }
        }
        // Multiple primitives can contact a sheet at the same existing junction.
        // Only sheets joining distinct junctions introduce an unknown resistance.
        let mut extended = Vec::new();
        for &n in &surfaces {
            let mut contacts = raw
                .neighbors(n)
                .filter(|p| !redundant.contains(p))
                .map(|p| joints.find(p.index()));
            if let Some(first) = contacts.next() {
                if contacts.any(|other| other != first) {
                    extended.push(n);
                }
            }
        }
        for n in surfaces {
            for p in raw.neighbors(n).filter(|p| !redundant.contains(p)) {
                joints.union(n.index(), p.index());
            }
        }
        let mut roots = BTreeMap::new();
        let mut node = |i: usize| {
            let next = roots.len();
            *roots.entry(joints.find(i)).or_insert(next)
        };
        let mut pads = vec![];
        let mut seen = BTreeSet::new();
        for i in raw.node_indices() {
            if let CopperNode::Pad(p) = raw[i] {
                if raw.neighbors(i).next().is_some() && seen.insert(p) {
                    pads.push((node(i.index()), p, term.role(p, sources)));
                }
            }
        }
        // Account for unconnected terminals as well. A missing load connection
        // must not establish full rail current on a different component.
        for i in raw.node_indices() {
            if let CopperNode::Pad(p) = raw[i] {
                if seen.insert(p) {
                    pads.push((node(i.index()), p, term.role(p, sources)))
                }
            }
        }
        // A lone connector can supply known loads. With several connectors, direction
        // is ambiguous unless the design identifies a supply such as a regulator.
        let connector_footprints: BTreeSet<_> = pads
            .iter()
            .filter(|p| p.2 == Terminal::Connector)
            .map(|p| ctx.graph.pads[p.1].footprint)
            .collect();
        let connector_supplies = connector_footprints.len() == 1
            && pads.iter().any(|p| p.2 == Terminal::Load)
            && !pads.iter().any(|p| p.2 == Terminal::Source);
        for (_, _, terminal) in &mut pads {
            if *terminal == Terminal::Connector {
                *terminal = if connector_supplies {
                    Terminal::Source
                } else {
                    Terminal::Load
                };
            }
        }
        let mut links = vec![];
        let mut straight_spans = BTreeSet::new();
        for edge in raw.edge_references() {
            let (part, length, area, k) = match edge.weight() {
                CopperEdge::Contact => continue,
                CopperEdge::Track {
                    track,
                    start_nm,
                    length_nm,
                    width_nm,
                    thickness_nm,
                    layer,
                } => {
                    if *thickness_nm <= 0 {
                        continue;
                    }
                    // Overlapping collinear declarations share stations at both
                    // overlap endpoints. The physical copper conducts only once.
                    if let (
                        None,
                        CopperNode::TrackPoint { at: a, .. },
                        CopperNode::TrackPoint { at: b, .. },
                    ) = (
                        ctx.graph.tracks[*track].mid,
                        raw[edge.source()],
                        raw[edge.target()],
                    ) {
                        if !straight_spans.insert((layer, a.min(b), a.max(b), *width_nm)) {
                            continue;
                        }
                    }
                    let k = if matches!(layer.as_str(), "F.Cu" | "B.Cu") {
                        ctx.config.thermal.k_external
                    } else {
                        ctx.config.thermal.k_internal
                    };
                    (
                        Part::Trace {
                            track: *track,
                            start: *start_nm,
                        },
                        *length_nm,
                        physics::trace_area(*width_nm, *thickness_nm),
                        k,
                    )
                }
                CopperEdge::Barrel {
                    feature,
                    length_nm,
                    from,
                    to,
                } => match *feature {
                    Feature::Via(i) => {
                        let v = &ctx.graph.vias[i];
                        let pos = |layer: &str| v.layers.iter().position(|l| l == layer).unwrap();
                        (
                            Part::Barrel {
                                via: i,
                                from: pos(from),
                                to: pos(to),
                            },
                            *length_nm,
                            physics::barrel_area(v.drill_nm, ctx.config.default_via_plating_um),
                            physics::K_VIA,
                        )
                    }
                    Feature::Pad(_) => (Part::PlatedPad, 0, 1.0, physics::K_VIA),
                    _ => unreachable!(),
                },
            };
            links.push(Link {
                ends: [node(edge.source().index()), node(edge.target().index())],
                part,
                length,
                area,
                k,
            });
        }
        let unmodeled_joints = extended.into_iter().map(|n| node(n.index())).collect();
        Self {
            unmodeled_joints,
            links,
            pads,
            nodes: roots.len(),
        }
    }
    pub fn counts(&self) -> Vec<Counts> {
        let mut result = vec![Counts::default(); self.nodes];
        for &(n, _, role) in &self.pads {
            result[n].add_role(role)
        }
        result
    }
}
#[derive(Clone, Copy, Default)]
pub(super) struct Counts {
    sources: usize,
    loads: usize,
}
impl Counts {
    pub fn add(&mut self, c: Self) {
        self.sources += c.sources;
        self.loads += c.loads;
    }
    fn minus(self, b: Self) -> Self {
        Self {
            sources: self.sources - b.sources,
            loads: self.loads - b.loads,
        }
    }
    pub(super) fn add_role(&mut self, r: Terminal) {
        match r {
            Terminal::Source => self.sources += 1,
            Terminal::Load | Terminal::Connector => self.loads += 1,
            Terminal::Tap => {}
        }
    }
    fn primary(self) -> bool {
        self.sources + self.loads > 0
    }
}
/// Iterative low-link traversal. Counts on either side of a bridge prove which
/// terminals lose supply. Edge IDs distinguish a second parallel edge from its parent.
pub(super) fn modes(counts: &[Counts], edges: &[[usize; 2]]) -> Vec<Mode> {
    let n = counts.len();
    let mut adj = vec![vec![]; n];
    for (i, &[a, b]) in edges.iter().enumerate() {
        adj[a].push((b, i));
        adj[b].push((a, i));
    }
    let mut total = Counts::default();
    for &c in counts {
        total.add(c)
    }
    let mut sums = counts.to_vec();
    let mut time = 0;
    let mut disc = vec![usize::MAX; n];
    let mut low = vec![0; n];
    let mut parent = vec![None; n];
    let mut result = vec![Mode::Bound; edges.len()];
    let mut order = vec![];
    let mut end = vec![0; n];
    let mut tap_ranges = vec![0isize; n + 1];
    // Starting each component at a primary terminal leaves every terminal-free
    // attached block below its articulation, including loops with no bridge.
    let roots = (0..n).filter(|&i| counts[i].primary()).chain(0..n);
    for root in roots {
        if disc[root] != usize::MAX {
            continue;
        }
        let mut bridges = vec![];
        disc[root] = time;
        low[root] = time;
        time += 1;
        order.push(root);
        let mut stack = vec![(root, 0)];
        while let Some((u, next)) = stack.last_mut() {
            let u = *u;
            if let Some(&(v, e)) = adj[u].get(*next) {
                *next += 1;
                if parent[u].is_some_and(|(_, edge)| edge == e) {
                    continue;
                }
                if disc[v] == usize::MAX {
                    parent[v] = Some((u, e));
                    disc[v] = time;
                    low[v] = time;
                    time += 1;
                    order.push(v);
                    stack.push((v, 0));
                } else {
                    low[u] = low[u].min(disc[v])
                }
            } else {
                stack.pop();
                end[u] = time;
                if let Some((p, e)) = parent[u] {
                    if low[u] >= disc[p] && !sums[u].primary() {
                        tap_ranges[disc[u]] += 1;
                        tap_ranges[end[u]] -= 1;
                    }
                    if low[u] > disc[p] {
                        bridges.push((e, u))
                    }
                    low[p] = low[p].min(low[u]);
                    let s = sums[u];
                    sums[p].add(s);
                }
            }
        }
        let component = sums[root];
        if component.sources + component.loads <= 1 {
            tap_ranges[disc[root]] += 1;
            tap_ranges[end[root]] -= 1;
        }
        for (e, v) in bridges {
            let a = sums[v];
            let b = component.minus(a);
            if total.sources > 0
                && total.loads > 0
                && ((a.sources == total.sources && b.loads == total.loads)
                    || (b.sources == total.sources && a.loads == total.loads))
            {
                result[e] = Mode::Series;
            }
        }
    }
    let mut depth = 0;
    for (i, &node) in order.iter().enumerate() {
        depth += tap_ranges[i];
        if depth > 0 {
            for &(_, edge) in &adj[node] {
                result[edge] = Mode::Tap
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_paths_between_primary_terminals_can_carry_rail_current() {
        let mut counts = vec![Counts::default(); 10];
        counts[1].add_role(Terminal::Source);
        counts[4].add_role(Terminal::Load);
        counts[6].add_role(Terminal::Tap);
        let edges = [
            [1, 2],
            [2, 3],
            [3, 4],
            [2, 0],
            [2, 5],
            [5, 6],
            [6, 2],
            [7, 8],
            [8, 9],
            [9, 7],
        ];
        use Mode::{Bound as B, Series as S, Tap as T};
        assert_eq!(modes(&counts, &edges), [S, S, S, T, T, T, T, T, T, T]);
        counts[8].add_role(Terminal::Load);
        assert_eq!(modes(&counts, &edges), [B, B, B, T, T, T, T, T, T, T]);
        counts[8] = Counts::default();
        let mut parallel = edges.to_vec();
        parallel.extend([[6, 3], [1, 2]]);
        assert_eq!(
            modes(&counts, &parallel),
            [B, B, S, T, B, B, B, T, T, T, B, B]
        );
        for edge in &mut parallel {
            edge.swap(0, 1);
        }
        parallel.reverse();
        assert_eq!(
            modes(&counts, &parallel)
                .into_iter()
                .rev()
                .collect::<Vec<_>>(),
            [B, B, S, T, B, B, B, T, T, T, B, B]
        );
    }
}
