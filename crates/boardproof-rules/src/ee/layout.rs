use super::*;
use boardproof_ir::{CopperEdge, CopperGraph, CopperNode, geometry::distance, nm_to_mm};
use petgraph::{graph::NodeIndex, visit::EdgeRef};
use std::{cmp::Reverse, collections::BinaryHeap};

type ContactTree = rstar::RTree<rstar::primitives::GeomWithData<[f64; 2], NodeIndex>>;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PourSearch {
    Measured,
    LowerBound,
}

#[derive(Debug, PartialEq)]
enum PathResult<T> {
    Witness(T),
    ExceedsBudget,
    Unresolved,
}
enum Search {
    Reached(Route),
    Complete,
    Limited,
}
impl Search {
    fn witness(self) -> Option<Route> {
        match self {
            Self::Reached(r) => Some(r),
            _ => None,
        }
    }
}
pub(super) enum RouteResult {
    Within(Route),
    ExceedsBudget,
    Disconnected,
    Unresolved(usize),
}
pub(super) struct Routes<'a> {
    ctx: &'a AnalysisContext<'a>,
    nodes: BTreeMap<usize, Vec<NodeIndex>>,
    via_layers: BTreeMap<usize, Vec<NodeIndex>>,
    planes: BTreeMap<usize, Plane<'a>>,
    plane_of: BTreeMap<usize, usize>,
    #[cfg(test)]
    measured_pairs: std::cell::Cell<usize>,
    pad_groups: BTreeMap<usize, BTreeSet<(usize, bool)>>,
}
#[derive(Clone)]
pub(super) struct Route {
    pub pad: usize,
    pub length: i64,
    pub vias: u32,
    points: Vec<PointNm>,
}
pub(super) fn nm(mm: f64) -> i64 {
    libm::round(mm * 1e6) as i64
}
pub(super) fn overlay(
    ctx: &AnalysisContext<'_>,
    d: &mut Diagnostic,
    src: usize,
    dst: usize,
    route: Option<&Route>,
) {
    let pad = &ctx.graph.pads[src];
    let file = std::path::Path::new(&ctx.graph.metadata.entry).with_extension("kicad_pcb");
    d.location = Location::from_nm(
        file.to_string_lossy(),
        pad.source_line,
        pad.layers.first().map_or("board", String::as_str),
        Some(pad.center.x),
        Some(pad.center.y),
    );
    let direct = [pad.center, ctx.graph.pads[dst].center];
    let points = route.map_or(direct.as_slice(), |r| r.points.as_slice());
    d.overlay_geometry.push(OverlayPrimitive::Polyline {
        points_mm: points
            .iter()
            .map(|p| (nm_to_mm(p.x), nm_to_mm(p.y)))
            .collect(),
        dashed: true,
        width_mm: 0.15,
        style: OverlayStyle::Warning,
    });
}
impl<'a> Routes<'a> {
    pub fn new(ctx: &'a AnalysisContext<'a>) -> Self {
        let mut routes = Self {
            ctx,
            nodes: BTreeMap::new(),
            via_layers: BTreeMap::new(),
            planes: BTreeMap::new(),
            plane_of: BTreeMap::new(),
            #[cfg(test)]
            measured_pairs: Default::default(),
            pad_groups: BTreeMap::new(),
        };
        if ["EE-002", "EE-004", "EE-008"]
            .iter()
            .any(|r| ctx.config.is_rule_enabled(r, "ee"))
        {
            for net in ctx.spatial.physical_nets.values() {
                let mut groups = petgraph::unionfind::UnionFind::new(net.node_count());
                for edge in net.edge_references() {
                    groups.union(edge.source().index(), edge.target().index());
                }
                let mut sheets = petgraph::unionfind::UnionFind::new(net.node_count());
                for e in net.edge_references() {
                    if matches!(net[e.source()], CopperNode::Surface(_))
                        && matches!(net[e.target()], CopperNode::Surface(_))
                    {
                        sheets.union(e.source().index(), e.target().index());
                    }
                }
                let extended: BTreeSet<_> = net
                    .node_indices()
                    .filter(|&n| matches!(net[n], CopperNode::Surface(_)))
                    .map(|n| groups.find(n.index()))
                    .collect();
                for n in net.node_indices() {
                    match net[n] {
                        CopperNode::Pad(p) => {
                            let group = groups.find(n.index());
                            routes
                                .pad_groups
                                .entry(p)
                                .or_default()
                                .insert((group, extended.contains(&group)));
                            routes.nodes.entry(p).or_default().push(n)
                        }
                        CopperNode::Via(v) if net.neighbors(n).next().is_some() => {
                            routes.via_layers.entry(v).or_default().push(n)
                        }
                        CopperNode::Surface(i) => {
                            let CopperNode::Surface(id) =
                                net[NodeIndex::new(sheets.find(n.index()))]
                            else {
                                unreachable!()
                            };
                            routes.plane_of.insert(i, id);
                            let surface = &ctx.spatial.surfaces[i];
                            let plane = routes.planes.entry(id).or_default();
                            plane.surfaces.push(surface);
                            for j in net.neighbors(n) {
                                let Some(at) = center(ctx, net[j]) else {
                                    continue;
                                };
                                let feature = match net[j] {
                                    CopperNode::Pad(p) => boardproof_ir::Feature::Pad(p),
                                    CopperNode::Via(v) => boardproof_ir::Feature::Via(v),
                                    CopperNode::TrackPoint { track, .. } => {
                                        boardproof_ir::Feature::Track(track)
                                    }
                                    _ => unreachable!(),
                                };
                                let landings = plane.landings.entry(j).or_default();
                                for k in ctx.spatial.query(&surface.layer, [at].into_iter()) {
                                    let land = &ctx.spatial.surfaces[k];
                                    if land.feature != feature {
                                        continue;
                                    }
                                    if surface.contains(at) && land.contains(at) {
                                        landings.insert(at);
                                    } else {
                                        landings.extend(
                                            surface.copper_contacts(land).into_iter().filter_map(
                                                |p| surface.covered_anchor(p, Some(land)),
                                            ),
                                        );
                                    }
                                }
                                plane.contacts.insert(rstar::primitives::GeomWithData::new(
                                    [at.x as f64, at.y as f64],
                                    j,
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        routes
    }
    pub fn connected(&self, a: usize, b: usize, require_surface: bool) -> bool {
        self.ctx.graph.pads[a].net == self.ctx.graph.pads[b].net
            && self
                .pad_groups
                .get(&a)
                .zip(self.pad_groups.get(&b))
                .is_some_and(|(x, y)| {
                    x.intersection(y)
                        .any(|&(_, extended)| !require_surface || extended)
                })
    }
    /// Return the pad and track junctions physically touching the receiver.
    pub fn receiver_junctions(&self, pads: &BTreeSet<usize>) -> BTreeSet<NodeIndex> {
        let mut blocked = BTreeSet::new();
        for &pad in pads {
            let Some(g) = self.ctx.graph.pads[pad]
                .net
                .as_ref()
                .and_then(|n| self.ctx.spatial.physical_nets.get(n))
            else {
                continue;
            };
            let mut pending = self.nodes.get(&pad).cloned().unwrap_or_default();
            while let Some(n) = pending.pop() {
                if !blocked.insert(n) {
                    continue;
                }
                pending.extend(
                    g.edges(n)
                        .filter(|e| {
                            matches!(e.weight(), CopperEdge::Contact)
                                && !matches!(g[e.target()], CopperNode::Surface(_))
                        })
                        .map(|e| e.target()),
                );
            }
        }
        blocked
    }
    fn point(&self, g: &CopperGraph, n: NodeIndex) -> Option<PointNm> {
        center(self.ctx, g[n])
    }
    /// Search from this specific pad. At a junction keep all nondominated
    /// (length, via count) labels; a longer path can still use fewer vias.
    pub fn bounded(
        &self,
        start: usize,
        targets: &BTreeSet<usize>,
        limit: i64,
        max_vias: u32,
    ) -> RouteResult {
        if let Some(r) = self.find(start, |p| targets.contains(&p), limit, max_vias) {
            return RouteResult::Within(r);
        }
        if !targets.iter().any(|&p| self.connected(start, p, false)) {
            return RouteResult::Disconnected;
        }
        let optimistic = self.search(
            start,
            |p| targets.contains(&p),
            limit,
            max_vias,
            &BTreeSet::new(),
            PourSearch::LowerBound,
        );
        match optimistic {
            Search::Reached(r) => RouteResult::Unresolved(r.pad),
            Search::Complete => RouteResult::ExceedsBudget,
            Search::Limited => RouteResult::Unresolved(
                *targets
                    .iter()
                    .find(|&&p| self.connected(start, p, false))
                    .unwrap(),
            ),
        }
    }
    pub fn find(
        &self,
        start: usize,
        target: impl Fn(usize) -> bool,
        limit: i64,
        max_vias: u32,
    ) -> Option<Route> {
        self.find_avoiding(start, target, limit, max_vias, &BTreeSet::new())
    }
    pub fn find_avoiding(
        &self,
        start: usize,
        target: impl Fn(usize) -> bool,
        limit: i64,
        max_vias: u32,
        blocked: &BTreeSet<NodeIndex>,
    ) -> Option<Route> {
        self.search(
            start,
            target,
            limit,
            max_vias,
            blocked,
            PourSearch::Measured,
        )
        .witness()
    }
    fn search(
        &self,
        start: usize,
        target: impl Fn(usize) -> bool,
        limit: i64,
        max_vias: u32,
        blocked: &BTreeSet<NodeIndex>,
        pours: PourSearch,
    ) -> Search {
        let Some((g, starts)) = self.ctx.graph.pads[start]
            .net
            .as_ref()
            .and_then(|n| self.ctx.spatial.physical_nets.get(n))
            .zip(self.nodes.get(&start))
        else {
            return Search::Complete;
        };
        let mut remaining = g.node_count().saturating_mul(16).max(64);
        let mut non_exact_budget = 64usize;
        let mut queue = BinaryHeap::new();
        let mut labels = BTreeMap::<NodeIndex, Vec<(i64, u32)>>::new();
        let mut parent = BTreeMap::<_, (_, Vec<PointNm>, Option<usize>)>::new();
        for &n in starts {
            queue.push(Reverse((0, 0, n)));
            labels.insert(n, vec![(0, 0)]);
        }
        while let Some(Reverse((dist, vias, n))) = queue.pop() {
            if blocked.contains(&n) || !labels[&n].contains(&(dist, vias)) {
                continue;
            }
            if let CopperNode::Pad(p) = g[n] {
                if target(p) {
                    let mut points = vec![];
                    let mut anchors = BTreeSet::new();
                    let mut state = (dist, vias, n);
                    loop {
                        let at = self.point(g, state.2);
                        if !matches!(g[state.2], CopperNode::TrackPoint { .. }) {
                            anchors.extend(at);
                        }
                        points.extend(at);
                        let Some((prev, bends, _)) = parent.get(&state) else {
                            break;
                        };
                        anchors.extend(bends.iter().copied());
                        points.extend(bends.iter().rev().copied());
                        state = *prev;
                    }
                    points.reverse();
                    points.dedup();
                    let mut path = Vec::<PointNm>::new();
                    for p in points {
                        while let [.., a, b] = path.as_slice() {
                            let dx = i128::from(b.x) - i128::from(a.x);
                            let dy = i128::from(b.y) - i128::from(a.y);
                            let ex = i128::from(p.x) - i128::from(b.x);
                            let ey = i128::from(p.y) - i128::from(b.y);
                            if anchors.contains(b) || dx * ey != dy * ex || dx * ex + dy * ey <= 0 {
                                break;
                            }
                            path.pop();
                        }
                        path.push(p);
                    }
                    return Search::Reached(Route {
                        pad: p,
                        length: dist,
                        vias,
                        points: path,
                    });
                }
            }
            let arrived = parent
                .get(&(dist, vias, n))
                .and_then(|(_, _, plane)| *plane);
            let mut visit = |next: NodeIndex,
                             length: i64,
                             count: u32,
                             bends: Vec<PointNm>,
                             plane: Option<usize>| {
                let d = dist.saturating_add(length);
                let v = vias.saturating_add(count);
                if d > limit || v > max_vias {
                    return;
                }
                let front = labels.entry(next).or_default();
                if front.iter().any(|&(l, k)| l <= d && k <= v) {
                    return;
                }
                front.retain(|&(l, k)| l < d || k < v);
                front.push((d, v));
                parent.insert((d, v, next), ((dist, vias, n), bends, plane));
                queue.push(Reverse((d, v, next)));
            };
            // Crossing any number of internal annuli in one physical barrel uses one via.
            if let CopperNode::Via(v) = g[n] {
                for &layer in self.via_layers.get(&v).into_iter().flatten() {
                    if layer != n {
                        visit(layer, 0, 1, vec![], None)
                    }
                }
            }
            for edge in g.edges(n) {
                let next = edge.target();
                if let CopperNode::Surface(i) = g[next] {
                    // Measure a path through the fill between the actual contacts.
                    let Some(a) = self.point(g, n) else { continue };
                    let id = self.plane_of[&i];
                    // The previous expansion already offered every exit on this sheet.
                    // An intermediate contact cannot shorten a complete geodesic.
                    if arrived == Some(id) {
                        continue;
                    }
                    let plane = &self.planes[&id];
                    let radius = (limit - dist) as f64;
                    let at = [a.x as f64, a.y as f64];
                    let window =
                        rstar::AABB::from_corners(at.map(|x| x - radius), at.map(|x| x + radius));
                    let mut contacts: Vec<(i64, NodeIndex, PointNm)> = plane
                        .contacts
                        .locate_in_envelope(&window)
                        .filter_map(|contact| {
                            let exit = contact.data;
                            if exit == n {
                                return None;
                            }
                            let b = self.point(g, exit)?;
                            let straight = libm::round(distance(a, b)) as i64;
                            (straight <= limit - dist).then_some((straight, exit, b))
                        })
                        .collect();
                    contacts.sort_unstable_by_key(|&(straight, exit, _)| (straight, exit.index()));
                    for (straight, exit, b) in contacts {
                        if remaining == 0 {
                            break;
                        }
                        remaining -= 1;
                        let exact = plane.exact(n, exit, a, b);
                        if pours == PourSearch::LowerBound && !exact {
                            visit(exit, straight, 0, vec![], Some(id));
                            continue;
                        }
                        if !exact {
                            if non_exact_budget == 0 {
                                remaining = 0;
                                break;
                            }
                            non_exact_budget -= 1;
                        }
                        #[cfg(test)]
                        self.measured_pairs.set(self.measured_pairs.get() + 1);
                        match plane.route(n, exit, a, b, limit - dist) {
                            PathResult::Witness((length, bends)) => {
                                visit(exit, length, 0, bends, Some(id));
                            }
                            PathResult::Unresolved if pours == PourSearch::LowerBound => {
                                visit(exit, straight, 0, vec![], Some(id))
                            }
                            _ => {}
                        }
                    }
                } else {
                    let (length, count) = match edge.weight() {
                        CopperEdge::Track { length_nm, .. } => (*length_nm, 0),
                        CopperEdge::Barrel {
                            feature: boardproof_ir::Feature::Via(_),
                            ..
                        } => continue,
                        CopperEdge::Barrel { .. } | CopperEdge::Contact => (0, 0),
                    };
                    visit(next, length, count, vec![], None)
                }
            }
        }
        if remaining == 0 {
            Search::Limited
        } else {
            Search::Complete
        }
    }
}
#[derive(Clone, Default)]
pub(super) struct Walk {
    pub length: i64,
    pub pad: usize,
    legs: Vec<(usize, Route)>,
}
impl Walk {
    pub fn overlay(&self, ctx: &AnalysisContext<'_>, d: &mut Diagnostic) {
        let mut first = None;
        for (start, r) in &self.legs {
            overlay(ctx, d, *start, r.pad, Some(r));
            first.get_or_insert_with(|| d.location.clone());
        }
        if let Some(loc) = first {
            d.location = loc;
        }
    }
}
pub(super) enum WalkResult {
    Reached(Walk),
    Absent,
    Unresolved,
}
impl Routes<'_> {
    /// Internal component connections have zero routed length. Keep distinct
    /// copper legs so the overlay does not draw a trace across the package.
    pub fn walk(
        &self,
        starts: &BTreeSet<usize>,
        targets: &BTreeSet<usize>,
        bridges: &[(usize, usize)],
        blocked: &BTreeSet<usize>,
        limit: i64,
        mode: PourSearch,
    ) -> WalkResult {
        let mut queue = BinaryHeap::new();
        let mut best = BTreeMap::new();
        for &s in starts {
            best.insert(
                s,
                Walk {
                    pad: s,
                    ..Walk::default()
                },
            );
            queue.push(Reverse((0_i64, s)));
        }
        let mut uncertain = false;
        let mut stops = bridges
            .iter()
            .flat_map(|&(a, b)| [a, b])
            .collect::<BTreeSet<_>>();
        stops.extend(targets);
        while let Some(Reverse((dist, at))) = queue.pop() {
            let walk = best[&at].clone();
            if dist != walk.length {
                continue;
            }
            if targets.contains(&at) {
                return WalkResult::Reached(walk);
            }
            let net = &self.ctx.graph.pads[at].net;
            let avoid = blocked
                .iter()
                .copied()
                .filter(|&p| self.ctx.graph.pads[p].net == *net)
                .collect();
            let barriers = self.receiver_junctions(&avoid);
            if self
                .nodes
                .get(&at)
                .is_some_and(|ns| ns.iter().all(|n| barriers.contains(n)))
            {
                continue;
            }
            for &(a, b) in bridges {
                let next = if a == at {
                    b
                } else if b == at {
                    a
                } else {
                    continue;
                };
                if best.get(&next).is_none_or(|w| w.length > dist) {
                    best.insert(
                        next,
                        Walk {
                            pad: next,
                            ..walk.clone()
                        },
                    );
                    queue.push(Reverse((dist, next)));
                }
            }
            for &end in &stops {
                if !self.connected(at, end, false)
                    || best.get(&end).is_some_and(|w| w.length <= dist)
                {
                    continue;
                }
                match self.search(at, |p| p == end, limit - dist, u32::MAX, &barriers, mode) {
                    Search::Reached(r) => {
                        let length = dist.saturating_add(r.length);
                        if best.get(&end).is_none_or(|w| w.length > length) {
                            let mut legs = walk.legs.clone();
                            legs.push((at, r));
                            best.insert(
                                end,
                                Walk {
                                    length,
                                    pad: end,
                                    legs,
                                },
                            );
                            queue.push(Reverse((length, end)));
                        }
                    }
                    Search::Limited => uncertain = true,
                    Search::Complete => {}
                }
            }
        }
        if uncertain {
            WalkResult::Unresolved
        } else {
            WalkResult::Absent
        }
    }
}

fn center(ctx: &AnalysisContext<'_>, node: CopperNode) -> Option<PointNm> {
    match node {
        CopperNode::Pad(i) => Some(ctx.graph.pads[i].center),
        CopperNode::Via(i) => Some(ctx.graph.vias[i].center),
        CopperNode::TrackPoint { at, .. } => Some(at),
        CopperNode::Surface(_) => None,
    }
}

#[derive(Default)]
struct Plane<'a> {
    surfaces: Vec<&'a boardproof_ir::Surface>,
    landings: BTreeMap<NodeIndex, BTreeSet<PointNm>>,
    contacts: ContactTree,
}
impl Plane<'_> {
    fn visible(&self, a: PointNm, b: PointNm) -> bool {
        if a == b {
            return true;
        }
        let mut spans = self
            .surfaces
            .iter()
            .flat_map(|s| s.intervals(a, b))
            .collect::<Vec<_>>();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut end = 0.0_f64;
        for (lo, hi) in spans {
            if lo > end {
                return false;
            }
            end = end.max(hi);
            if end >= 1.0 {
                return true;
            }
        }
        false
    }
    fn exact(&self, src: NodeIndex, dst: NodeIndex, a: PointNm, b: PointNm) -> bool {
        self.surfaces.len() == 1
            && self.landings[&src].len() == 1
            && self.landings[&src].contains(&a)
            && self.landings[&dst].len() == 1
            && self.landings[&dst].contains(&b)
    }
    fn route(
        &self,
        src: NodeIndex,
        dst: NodeIndex,
        a: PointNm,
        b: PointNm,
        budget: i64,
    ) -> PathResult<(i64, Vec<PointNm>)> {
        if libm::round(distance(a, b)) as i64 > budget {
            return PathResult::ExceedsBudget;
        }
        let mut unresolved = !self.exact(src, dst, a, b);
        let mut pairs = Vec::new();
        for &p in &self.landings[&src] {
            for &q in &self.landings[&dst] {
                let access = libm::round(distance(a, p) + distance(q, b)) as i64;
                let direct = libm::round(distance(p, q)) as i64;
                let lower = access.saturating_add(direct);
                if lower <= budget {
                    pairs.push((lower, access, p, q));
                }
            }
        }
        pairs.sort_unstable();
        const MAX_LANDING_PAIRS: usize = 16;
        if pairs.len() > MAX_LANDING_PAIRS {
            unresolved = true;
            pairs.truncate(MAX_LANDING_PAIRS);
        }
        let mut best: Option<(i64, Vec<PointNm>)> = None;
        for (lower, access, p, q) in pairs {
            if best.as_ref().is_some_and(|(l, _)| lower >= *l) {
                break;
            }
            let limit = budget.min(best.as_ref().map_or(i64::MAX, |(l, _)| *l)) - access;
            if limit < 0 {
                continue;
            }
            let (l, bends) = match pour_path(self, p, q, limit, 256) {
                PathResult::ExceedsBudget => continue,
                PathResult::Unresolved => {
                    unresolved = true;
                    continue;
                }
                PathResult::Witness(path) => path,
            };
            let points = std::iter::once(p)
                .chain(bends)
                .chain([q])
                .collect::<Vec<_>>();
            let candidate = (l + access, points);
            if best.as_ref().is_none_or(|v| candidate < *v) {
                best = Some(candidate);
            }
        }
        match best {
            Some(path) => PathResult::Witness(path),
            None if unresolved => PathResult::Unresolved,
            None => PathResult::ExceedsBudget,
        }
    }
}
/// Use straight visibility inside the fill, including its boundary. Bound the
/// local visibility graph so highly detailed planes cannot cause quadratic board scans.
fn pour_path(
    plane: &Plane<'_>,
    a: PointNm,
    b: PointNm,
    budget: i64,
    corner_limit: usize,
) -> PathResult<(i64, Vec<PointNm>)> {
    let length = |p, q| libm::round(distance(p, q)) as i64;
    let visible = |p, q| plane.visible(p, q);
    let direct = length(a, b);
    if direct > budget {
        return PathResult::ExceedsBudget;
    }
    if visible(a, b) {
        return PathResult::Witness((direct, vec![]));
    }
    // A detour can use the entire remaining budget, regardless of its direct length.
    let radius = budget;
    let lo = PointNm::new(a.x.saturating_sub(radius), a.y.saturating_sub(radius));
    let hi = PointNm::new(a.x.saturating_add(radius), a.y.saturating_add(radius));
    let mut corners = BTreeSet::new();
    for (p, q) in plane.surfaces.iter().flat_map(|s| s.edges_in_box(lo, hi)) {
        for v in [p, q] {
            if v != a && v != b && length(a, v).saturating_add(length(v, b)) <= radius {
                corners.insert(v);
                if corners.len() > corner_limit {
                    return PathResult::Unresolved;
                }
            }
        }
    }
    const MAX_POUR_VIS_EVALS: usize = 1_024;
    let points: Vec<_> = [a, b].into_iter().chain(corners).collect();
    let mut distances = vec![i64::MAX; points.len()];
    let mut previous = vec![0; points.len()];
    let mut queue = BinaryHeap::from([Reverse((direct, 0_i64, 0_usize))]);
    distances[0] = 0;
    let mut evals = 0usize;
    while let Some(Reverse((est, dist, i))) = queue.pop() {
        if dist != distances[i] || est > radius {
            continue;
        }
        if i == 1 {
            let mut bends = vec![];
            let mut j = previous[i];
            while j != 0 {
                bends.push(points[j]);
                j = previous[j];
            }
            bends.reverse();
            return PathResult::Witness((dist, bends));
        }
        for (j, &p) in points.iter().enumerate() {
            let d = dist.saturating_add(length(points[i], p));
            let f = d.saturating_add(length(p, b));
            if d < distances[j] && f <= radius {
                evals += 1;
                if evals > MAX_POUR_VIS_EVALS {
                    return PathResult::Unresolved;
                }
                if visible(points[i], p) {
                    distances[j] = d;
                    previous[j] = i;
                    queue.push(Reverse((f, d, j)));
                }
            }
        }
    }
    PathResult::ExceedsBudget
}

pub(super) struct CapPads {
    by_net: BTreeMap<String, rstar::RTree<rstar::primitives::GeomWithData<[f64; 2], usize>>>,
    ids: BTreeSet<usize>,
}
impl CapPads {
    pub fn new(c: &Circuit<'_>, ctx: &AnalysisContext<'_>) -> Self {
        let mut by_net = BTreeMap::<_, Vec<_>>::new();
        let mut ids = BTreeSet::new();
        for d in c.parts.iter().filter(|d| {
            d.c.role == Role::Capacitor
                && super::power::bypass(d)
                && ctx
                    .config
                    .components
                    .get(&d.c.reference)
                    .is_none_or(|o| o.bulk_only != Some(true))
        }) {
            for pin in &d.pins {
                if !d.other(&pin.net).is_some_and(|other| c.ground(other)) {
                    continue;
                }
                for &i in c.pin_pads(d, pin) {
                    let p = &c.g.pads[i];
                    if let Some(net) = &p.net {
                        by_net.entry(net.clone()).or_default().push(
                            rstar::primitives::GeomWithData::new(
                                [p.center.x as f64, p.center.y as f64],
                                i,
                            ),
                        );
                        ids.insert(i);
                    }
                }
            }
        }
        Self {
            by_net: by_net
                .into_iter()
                .map(|(k, v)| (k, rstar::RTree::bulk_load(v)))
                .collect(),
            ids,
        }
    }
    pub fn check(
        &self,
        ctx: &AnalysisContext<'_>,
        routes: &Routes<'_>,
        dev: &Device<'_>,
        pin: &Pin,
        src: usize,
    ) -> Option<Diagnostic> {
        let p = &ctx.graph.pads[src];
        let tree = self.by_net.get(p.net.as_ref()?)?;
        let pos = [p.center.x as f64, p.center.y as f64];
        let cfg = setting(ctx, "EE-002");
        let radius = nm(cfg.max_euclidean_mm.unwrap_or(5.));
        let trace = nm(cfg.max_trace_mm.unwrap_or(8.));
        let max_vias = cfg.max_vias.unwrap_or(1);
        let envelope = rstar::AABB::from_corners(
            pos.map(|v| v - radius as f64),
            pos.map(|v| v + radius as f64),
        );
        let candidates: BTreeSet<_> = tree
            .locate_in_envelope(&envelope)
            .filter(|e| distance(p.center, ctx.graph.pads[e.data].center) <= radius as f64)
            .map(|e| e.data)
            .collect();
        let status = routes.bounded(src, &candidates, trace, max_vias);
        if let RouteResult::Within(route) = &status {
            debug_assert!(candidates.contains(&route.pad));
            return None;
        }
        if let RouteResult::Unresolved(dst) = status {
            let mut d = finding(
                "EE-002",
                "unresolved_pour_path",
                dev.c,
                &[&pin.net],
                format!(
                    "Could not establish a decoupling path within the routing limits for {} pin {} through its connected copper fill.",
                    dev.c.reference, pin.number
                ),
            );
            d.severity = Severity::Info;
            d.confidence = Confidence::Medium;
            d.refs.push(
                ctx.graph.footprints[ctx.graph.pads[dst].footprint]
                    .reference
                    .clone(),
            );
            label(&mut d, "pin", &pin.number);
            label(&mut d, "trace_distance_status", "unresolved");
            overlay(ctx, &mut d, src, dst, None);
            return Some(d);
        }
        let bound = nm(cfg.report_search_limit_mm.unwrap_or(50.));
        let measured = routes.find(src, |i| self.ids.contains(&i), bound, u32::MAX);
        let dst = if let Some(r) = &measured {
            r.pad
        } else {
            tree.nearest_neighbor(&pos)?.data
        };
        let cap = &ctx.graph.footprints[ctx.graph.pads[dst].footprint].reference;
        let mut d = finding(
            "EE-002",
            "decoupling_placement",
            dev.c,
            &[&pin.net],
            format!(
                "{} pin {} has no decoupling capacitor within the placement and routing limits on {}. Checked {cap}.",
                dev.c.reference, pin.number, pin.net
            ),
        );
        d.refs.push(cap.clone());
        label(&mut d, "pin", &pin.number);
        metric(
            &mut d,
            "euclidean_distance_mm",
            distance(p.center, ctx.graph.pads[dst].center) / 1e6,
        );
        if let Some(r) = &measured {
            label(&mut d, "trace_distance_status", "measured");
            metric(&mut d, "trace_distance_mm", nm_to_mm(r.length));
            d.metrics
                .insert("via_count".into(), MetricValue::Int(r.vias.into()));
        } else if !routes.connected(src, dst, false) {
            label(&mut d, "trace_distance_status", "disconnected");
        } else if matches!(
            routes.bounded(src, &BTreeSet::from([dst]), bound, u32::MAX),
            RouteResult::Unresolved(_)
        ) {
            label(&mut d, "trace_distance_status", "unresolved");
        } else {
            label(&mut d, "trace_distance_status", "exceeds_search_bound");
            metric(&mut d, "trace_distance_min_mm", nm_to_mm(bound));
        }
        overlay(ctx, &mut d, src, dst, measured.as_ref());
        Some(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn convex_plane_measures_each_exit_once_in_both_orders() {
        let base = boardproof_kicad::load_target(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/ee/ee002_solid_pour/main.kicad_sch"),
        )
        .unwrap();
        let terminal = base
            .pads
            .iter()
            .find(|p| p.net.as_deref() == Some("VDD"))
            .unwrap();
        for size in [8, 64, 256, 1024] {
            let mut g = base.clone();
            g.pads.clear();
            for i in 0..size {
                let mut p = terminal.clone();
                let at = PointNm::new(50_000 + (i % 64) * 75_000, 50_000 + (i / 64) * 90_000);
                for r in std::iter::once(&mut p.copper).chain(p.layer_copper.values_mut()) {
                    for v in r.iter_mut().flatten() {
                        v.x = at.x + (v.x - p.center.x) / 8;
                        v.y = at.y + (v.y - p.center.y) / 8;
                    }
                }
                p.center = at;
                g.pads.push(p);
            }
            for reverse in [false, true] {
                if reverse {
                    g.pads.reverse();
                }
                let spatial = boardproof_ir::SpatialIndex::build(&g).unwrap();
                let ctx = AnalysisContext {
                    graph: &g,
                    spatial: &spatial,
                    config: &boardproof_config::EffectiveConfig::default_v1(),
                    run: &RunMetadata::default(),
                };
                let routes = Routes::new(&ctx);
                let end = g.pads.len() - 1;
                let (src, dst) = if reverse { (end, 0) } else { (0, end) };
                let found = routes.find(src, |p| p == dst, i64::MAX, u32::MAX).unwrap();
                assert_eq!(
                    found.length,
                    libm::round(distance(g.pads[src].center, g.pads[dst].center)) as i64
                );
                assert_eq!((found.pad, found.vias), (dst, 0));
                assert_eq!(found.points, [g.pads[src].center, g.pads[dst].center]);
                assert!(routes.measured_pairs.get() <= g.pads.len());
            }
        }
    }
}
