use super::*;
use boardproof_ir::Surface;
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Line},
};
use std::{cmp::Ordering, collections::BinaryHeap};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Node {
    at: P,
    surface: usize,
}

#[derive(Clone, Copy)]
struct Visit {
    /// Admissible A* lower bound `cost + distance(node.at, goal.at)`.
    estimate: f64,
    cost: f64,
    node: Node,
}
impl PartialEq for Visit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Visit {}
impl PartialOrd for Visit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Visit {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .estimate
            .total_cmp(&self.estimate)
            .then_with(|| other.cost.total_cmp(&self.cost))
            .then_with(|| other.node.cmp(&self.node))
    }
}

/// Deterministic visibility evaluation ceiling per crossing so dense real-world
/// pours with thousands of vertices inside the search ellipse degrade cleanly
/// to `Detour::Unresolved { lower_nm }` instead of quadratic stalls.
const MAX_VISIBILITY_EVALS: usize = 25_000;
const MAX_CANDIDATES_PER_LAYER: usize = 2_000;

enum Detour {
    Exact(f64, Ring),
    Disconnected,
    BeyondBound,
    Unresolved { lower_nm: f64 },
}

struct Search<'a> {
    index: &'a SpatialIndex,
    refs: &'a References,
    // Key by the starting surface as well as position. Two domains can
    // occupy the same XY coordinates without sharing a physical net tie.
    visible: BTreeMap<(Node, P), Vec<usize>>,
}
impl Search<'_> {
    fn contact(&self, a: usize, b: usize) -> bool {
        a == b
            || (self.index.surfaces[a].net.is_some()
                && self.index.surfaces[a].net == self.index.surfaces[b].net)
            || self
                .refs
                .ties
                .get(&a)
                .zip(self.refs.ties.get(&b))
                .is_some_and(|(x, y)| !x.is_disjoint(y))
    }
    fn reachable(&self, node: Node, to: P) -> Vec<usize> {
        let s = &self.index.surfaces[node.surface];
        let component = self.refs.component[node.surface];
        let mut spans = Vec::new();
        for i in self.index.query(&s.layer, [node.at, to].into_iter()) {
            if self.refs.component[i] != component {
                continue;
            }
            let surface = &self.index.surfaces[i];
            if node.at == to {
                if surface.contains(to) {
                    spans.push((0., 1., i));
                }
            } else {
                spans.extend(
                    surface
                        .intervals(node.at, to)
                        .into_iter()
                        .map(|(lo, hi)| (lo, hi, i)),
                );
                if surface.contains(to) {
                    spans.push((1., 1., i));
                }
                if surface.contains(node.at) {
                    spans.push((0., 0., i));
                }
            }
        }
        // Along one straight visibility edge, advance only through overlapping
        // intervals of the same net or an actual, verified net-tie contact.
        spans.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        let mut earliest = vec![f64::INFINITY; spans.len()];
        let mut pending = Vec::new();
        for (i, &(lo, _, id)) in spans.iter().enumerate() {
            if lo == 0.0 && id == node.surface {
                earliest[i] = 0.;
                pending.push(i);
            }
        }
        while let Some(i) = pending.pop() {
            let (_, end, surface) = spans[i];
            for (j, &(lo, hi, other)) in spans.iter().enumerate() {
                if lo > end {
                    break;
                }
                let at = earliest[i].max(lo);
                if at <= hi && at < earliest[j] && self.contact(surface, other) {
                    earliest[j] = at;
                    pending.push(j);
                }
            }
        }
        spans
            .iter()
            .zip(earliest)
            .filter_map(|(&(_, hi, id), lo)| (hi == 1.0 && lo <= hi).then_some(id))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn destinations(&mut self, node: Node, to: P) -> &[usize] {
        if !self.visible.contains_key(&(node, to)) {
            let ids = self.reachable(node, to);
            self.visible.insert((node, to), ids);
        }
        &self.visible[&(node, to)]
    }

    fn candidates(&self, start: Node, goal: Node, bound: i64) -> BTreeMap<String, BTreeSet<P>> {
        let lo = P::new(
            start.at.x.saturating_sub(bound),
            start.at.y.saturating_sub(bound),
        );
        let hi = P::new(
            start.at.x.saturating_add(bound),
            start.at.y.saturating_add(bound),
        );
        let mut layers = BTreeMap::new();
        for layer in ["F.Cu", "B.Cu"] {
            let mut points = BTreeSet::new();
            let mut edges = Vec::new();
            for id in self
                .index
                .query(layer, [lo, hi].into_iter())
                .into_iter()
                .filter(|&i| self.refs.component[i] == self.refs.component[start.surface])
            {
                for (a, b) in self.index.surfaces[id].edges_in_box(lo, hi) {
                    points.extend([a, b]);
                    edges.push(GeomWithData::new(
                        Line::new([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]),
                        (id, a, b),
                    ));
                }
            }
            // Corners of the union can also be intersections of two different
            // copper contours. Look up only neighboring edges in this window.
            let tree = RTree::bulk_load(edges);
            for e in &tree {
                let (id, a, b) = e.data;
                let bounds = AABB::from_corners(e.geom().from, e.geom().to);
                for hit in tree.locate_in_envelope_intersecting(&bounds) {
                    let (j, c, d) = hit.data;
                    if j < id && self.contact(id, j) {
                        if let Some(p) = intersection(a, b, c, d) {
                            if let Some(site) = self.index.surfaces[id]
                                .covered_anchor(p, Some(&self.index.surfaces[j]))
                            {
                                points.insert(site);
                            }
                        }
                    }
                }
            }
            points.extend([start.at, goal.at]);
            points.retain(|&p| distance(start.at, p) + distance(p, goal.at) <= bound as f64);
            layers.insert(layer.into(), points);
        }
        layers
    }

    // Every length-bounded path lies inside the circle of radius bound/2
    // about the midpoint. A cut separating its endpoints across that circle
    // must meet reference copper on at least one layer, including a barrel.
    fn empty_midpoint_cut(&self, start: Node, goal: Node, bound: i64) -> bool {
        let mid = interpolate(start.at, goal.at, 0.5);
        let r = bound / 2 + 2; // Round outward for half-nm midpoints.
        let (a, b) = if start.at.x.min(goal.at.x) < mid.x && mid.x < start.at.x.max(goal.at.x) {
            (
                P::new(mid.x, mid.y.saturating_sub(r)),
                P::new(mid.x, mid.y.saturating_add(r)),
            )
        } else if start.at.y.min(goal.at.y) < mid.y && mid.y < start.at.y.max(goal.at.y) {
            (
                P::new(mid.x.saturating_sub(r), mid.y),
                P::new(mid.x.saturating_add(r), mid.y),
            )
        } else {
            return false;
        };
        ["F.Cu", "B.Cu"].iter().all(|layer| {
            self.index
                .query(layer, [a, b].into_iter())
                .into_iter()
                .all(|id| {
                    if self.refs.component[id] != self.refs.component[start.surface] {
                        return true;
                    }
                    let s = &self.index.surfaces[id];
                    !s.contains(a) && s.edges_in_box(a, b).is_empty()
                })
        })
    }

    fn shortest(
        &mut self,
        ctx: &AnalysisContext<'_>,
        start: Node,
        goal: Node,
        bound: i64,
    ) -> Detour {
        if self.refs.component[start.surface] != self.refs.component[goal.surface] {
            return Detour::Disconnected;
        }
        let snap = |node: Node| {
            self.index.surfaces[node.surface]
                .covered_anchor(node.at, None)
                .map(|at| Node { at, ..node })
        };
        let (Some(start), Some(goal)) = (snap(start), snap(goal)) else {
            return Detour::Unresolved {
                lower_nm: (distance(start.at, goal.at) - 3.).max(0.),
            };
        };
        if distance(start.at, goal.at) > bound as f64 {
            return Detour::BeyondBound;
        }
        // Fast path: straight visibility between start and goal requires no
        // boundary graph construction.
        let direct = distance(start.at, goal.at);
        if self.index.surfaces[start.surface].layer == self.index.surfaces[goal.surface].layer
            && self.destinations(start, goal.at).contains(&goal.surface)
        {
            let mut path = vec![start.at, goal.at];
            path.dedup();
            return Detour::Exact(direct, path);
        }
        let candidates = self.candidates(start, goal, bound);
        if candidates
            .values()
            .any(|pts| pts.len() > MAX_CANDIDATES_PER_LAYER)
        {
            return Detour::Unresolved { lower_nm: direct };
        }
        let mut heap = BinaryHeap::from([Visit {
            estimate: direct,
            cost: 0.,
            node: start,
        }]);
        let mut costs = BTreeMap::from([(start, 0.)]);
        let mut previous = BTreeMap::new();
        let mut evals = 0usize;
        while let Some(Visit {
            estimate,
            cost,
            node,
        }) = heap.pop()
        {
            let limit = costs.get(&goal).copied().unwrap_or(bound as f64);
            if cost > costs[&node] || estimate > limit {
                continue;
            }
            if node == goal {
                let mut path = vec![node.at];
                let mut n = node;
                while n != start {
                    n = previous[&n];
                    path.push(n.at);
                }
                path.reverse();
                path.dedup();
                return Detour::Exact(cost, path);
            }
            if evals >= MAX_VISIBILITY_EVALS {
                return Detour::Unresolved {
                    lower_nm: estimate.max(direct),
                };
            }
            let mut visit = |next: Node, length: f64| {
                let total = cost + length;
                let est = total + distance(next.at, goal.at);
                if est <= limit && total < *costs.get(&next).unwrap_or(&f64::INFINITY) {
                    costs.insert(next, total);
                    previous.insert(next, node);
                    heap.push(Visit {
                        estimate: est,
                        cost: total,
                        node: next,
                    });
                }
            };
            let s = &self.index.surfaces[node.surface];
            if plated(ctx, s) {
                // The polygonal drill wall supplies physical layer-change sites.
                let opposite = if s.layer == "F.Cu" { "B.Cu" } else { "F.Cu" };
                if on_barrel(ctx, s, node.at) {
                    for i in self.index.query(opposite, [node.at].into_iter()) {
                        let other = &self.index.surfaces[i];
                        if s.feature == other.feature && other.contains(node.at) {
                            visit(Node { surface: i, ..node }, 0.);
                        }
                    }
                }
            }
            for &at in &candidates[&s.layer] {
                let len = distance(node.at, at);
                if cost + len + distance(at, goal.at) > limit {
                    continue;
                }
                if !self.visible.contains_key(&(node, at)) {
                    evals += 1;
                    if evals > MAX_VISIBILITY_EVALS {
                        return Detour::Unresolved {
                            lower_nm: estimate.max(direct),
                        };
                    }
                }
                for &surface in self.destinations(node, at) {
                    visit(Node { at, surface }, len);
                }
            }
        }
        if self.empty_midpoint_cut(start, goal, bound) {
            Detour::BeyondBound
        } else {
            Detour::Unresolved {
                lower_nm: distance(start.at, goal.at),
            }
        }
    }
}
fn plated(ctx: &AnalysisContext<'_>, s: &Surface) -> bool {
    match s.feature {
        Feature::Via(_) => true,
        Feature::Pad(i) => ctx.graph.pads[i].plated,
        _ => false,
    }
}
fn on_barrel(ctx: &AnalysisContext<'_>, s: &Surface, point: P) -> bool {
    match s.feature {
        Feature::Pad(id) => contains(&ctx.graph.pads[id].hole, point),
        Feature::Via(id) => {
            let via = &ctx.graph.vias[id];
            contains(&[circle(via.center, via.drill_nm as f64 / 2.)], point)
        }
        _ => false,
    }
}
fn intersection(a: P, b: P, c: P, d: P) -> Option<P> {
    let (u, v) = (orient(c, d, a), orient(c, d, b));
    let (w, z) = (orient(a, b, c), orient(a, b, d));
    if u.signum() * v.signum() >= 0 || w.signum() * z.signum() >= 0 {
        return None;
    }
    Some(interpolate(a, b, u as f64 / (u - v) as f64))
}
fn loop_area(path: &[P]) -> f64 {
    let origin = path[0];
    let twice: i128 = path.windows(2).map(|w| orient(origin, w[0], w[1])).sum();
    twice.unsigned_abs() as f64 / 2e12
}

pub(super) fn findings(
    ctx: &AnalysisContext<'_>,
    refs: &References,
    projected: &[Projected<'_>],
) -> Vec<Diagnostic> {
    if !ctx.config.is_rule_enabled("RP-002", "rp") {
        return vec![];
    }
    let cfg = &ctx.config.return_path;
    let mut search = Search {
        index: ctx.spatial,
        refs,
        visible: BTreeMap::new(),
    };
    let mut out = vec![];
    for route in projected {
        for crossing in &route.crossings {
            let Some((entry, exit)) = crossing.anchors else {
                continue;
            };
            let pieces = &route.parts[crossing.range.clone()];
            let start = Node {
                at: pieces[0].a,
                surface: entry,
            };
            let goal = Node {
                at: pieces.last().unwrap().b,
                surface: exit,
            };
            let outcome = search.shortest(ctx, start, goal, cfg.max_detour_search_nm);
            let status = match outcome {
                Detour::Disconnected => "disconnected",
                Detour::Exact(..) => "exact",
                Detour::BeyondBound => "exceeds_search_bound",
                Detour::Unresolved { .. } => "unresolved",
            };
            let mut d = diagnostic(
                ctx,
                &RULES[1],
                status,
                route.route.layer,
                route.route.net,
                Some(start.at),
                &Items::tracks(ctx, pieces.iter().map(|p| p.track)),
            );
            d.location.line = crossing.finding.location.line;
            let gap_mm = pieces.iter().map(|p| p.length).sum::<f64>() / 1e6;
            d.metrics
                .insert("gap_length_mm".into(), MetricValue::Float(gap_mm));
            d.metrics
                .insert("detour_status".into(), MetricValue::Text(status.into()));
            d.metrics.insert(
                "islands_disconnected".into(),
                MetricValue::Bool(matches!(outcome, Detour::Disconnected)),
            );
            if let Detour::Exact(length, points) = outcome {
                let mut ring = points.clone();
                ring.extend(pieces.iter().rev().map(|p| p.a));
                let area = loop_area(&ring);
                if length <= cfg.max_detour_length_nm as f64
                    && area <= cfg.max_loop_area_mm2
                    && area <= cfg.error_loop_area_mm2
                {
                    continue;
                }
                d.metrics
                    .insert("return_detour_mm".into(), MetricValue::Float(length / 1e6));
                d.metrics.insert(
                    "excess_detour_mm".into(),
                    MetricValue::Float(length / 1e6 - gap_mm),
                );
                d.metrics
                    .insert("loop_area_mm2".into(), MetricValue::Float(area));
                let mm = |p: &P| (nm_to_mm(p.x), nm_to_mm(p.y));
                d.overlay_geometry.push(OverlayPrimitive::Polyline {
                    points_mm: points.iter().map(mm).collect(),
                    width_mm: 0.1,
                    dashed: false,
                    style: OverlayStyle::Detour,
                });
                d.overlay_geometry.push(OverlayPrimitive::Polygon {
                    ring_mm: ring.iter().map(mm).collect(),
                    style: OverlayStyle::Detour,
                });
                if area > cfg.error_loop_area_mm2 {
                    d.severity = Severity::Error;
                }
                d.message = format!(
                    "The shortest ground return for {} is {:.3} mm and encloses {area:.3} mm².",
                    route.route.net,
                    length / 1e6
                );
            } else if matches!(outcome, Detour::Disconnected) {
                d.severity = Severity::Error;
                d.message = format!(
                    "The reference regions on either side of {} have no physical connection.",
                    route.route.net
                );
            } else if let Detour::Unresolved { lower_nm } = outcome {
                if lower_nm <= cfg.max_detour_length_nm as f64 {
                    d.severity = Severity::Info;
                }
                d.confidence = Confidence::Medium;
                let lower = lower_nm / 1e6;
                d.metrics
                    .insert("return_detour_min_mm".into(), MetricValue::Float(lower));
                d.message = format!(
                    "The ground return for {} is at least {lower:.3} mm. Its full length is unresolved.",
                    route.route.net
                );
            } else {
                let bound = nm_to_mm(cfg.max_detour_search_nm);
                d.metrics
                    .insert("return_detour_min_mm".into(), MetricValue::Float(bound));
                d.message = format!(
                    "The reference regions are connected, but the return for {} exceeds {bound:.3} mm.",
                    route.route.net
                );
            }
            d.remediation="Move the signal over continuous return copper or add a nearby physical ground bridge.".into();
            out.push(d);
        }
    }
    out
}
