use super::*;
use boardproof_ir::{CopperEdge, CopperNode};
use petgraph::{algo::dijkstra, graph::NodeIndex};
use rstar::{
    RTree,
    primitives::{GeomWithData, Line},
};

pub(super) struct Pair {
    pub pos: String,
    pub neg: String,
    limit_mm: f64,
}

pub(super) fn pairs(ctx: &AnalysisContext<'_>) -> Vec<Pair> {
    let cfg = &ctx.config.return_path;
    let routed: BTreeSet<_> = ctx
        .graph
        .tracks
        .iter()
        .filter_map(|t| t.net.as_deref())
        .filter(|n| !excluded(n, ctx))
        .collect();
    let mut pairs = Vec::new();
    let mut claimed = BTreeSet::new();
    for p in &cfg.diff_pairs {
        if routed.contains(p.pos.as_str()) && routed.contains(p.neg.as_str()) && p.pos != p.neg {
            claimed.extend([p.pos.as_str(), p.neg.as_str()]);
            pairs.push(Pair {
                pos: p.pos.clone(),
                neg: p.neg.clone(),
                limit_mm: p.max_length_mismatch_mm,
            });
        }
    }
    // Fold the local label only. Ambiguous case variants require an explicit pair.
    let mut labels = BTreeMap::<_, Vec<&str>>::new();
    for &net in &routed {
        let (sheet, leaf) = net
            .rsplit_once('/')
            .map_or((None, net), |(s, n)| (Some(s), n));
        labels
            .entry((sheet, leaf.to_ascii_uppercase()))
            .or_default()
            .push(net);
    }
    for ((sheet, leaf), names) in &labels {
        let [pos] = names[..] else {
            continue;
        };
        if claimed.contains(pos) {
            continue;
        }
        for (p, n) in [("_P", "_N"), ("+", "-"), ("DP", "DM"), ("CANH", "CANL")] {
            let Some(prefix) = leaf.strip_suffix(p) else {
                continue;
            };
            let leaf = leaf.as_str();
            if p == "DP" && !matches!(leaf, "DP" | "USBDP") && !leaf.ends_with("_DP") {
                continue;
            }
            let Some(&[neg]) = labels
                .get(&(*sheet, format!("{prefix}{n}")))
                .map(Vec::as_slice)
            else {
                continue;
            };
            if !claimed.contains(neg)
                && (inferable(pos, ctx) || signal(pos, ctx))
                && (inferable(neg, ctx) || signal(neg, ctx))
                && (cfg.auto_detect_nets || signal(pos, ctx) || signal(neg, ctx))
            {
                pairs.push(Pair {
                    pos: pos.into(),
                    neg: neg.into(),
                    limit_mm: 2.5,
                });
                break;
            }
        }
    }
    pairs
}

pub(super) fn coverage(ctx: &AnalysisContext<'_>, projected: &[Projected<'_>]) -> Vec<Diagnostic> {
    if !ctx.config.is_rule_enabled("RP-003", "rp") {
        return vec![];
    }
    let cfg = &ctx.config.return_path;
    let min_length = ctx
        .config
        .rules
        .get("RP-003")
        .and_then(|r| r.min_net_length_mm)
        .unwrap_or(10.0);
    let mut by_net = BTreeMap::<_, Vec<_>>::new();
    for route in projected {
        by_net.entry(route.route.net).or_default().push(route);
    }
    let mut out = vec![];
    for (net, routes) in by_net {
        let mut total = 0.;
        let mut unknown = 0.;
        let mut covered = BTreeMap::<&str, f64>::new();
        for route in &routes {
            for p in &route.parts {
                total += p.length;
                if route.skipped {
                    unknown += p.length;
                } else if let Some(net) = p
                    .reference
                    .and_then(|i| ctx.spatial.surfaces[i].net.as_deref())
                {
                    *covered.entry(net).or_default() += p.length;
                }
            }
        }
        if total == 0.0 || total < min_length * 1e6 {
            continue;
        }
        let primary = ctx
            .config
            .nets
            .get(net)
            .and_then(|n| n.primary_ref_net.as_deref())
            .or_else(|| {
                covered
                    .iter()
                    .max_by(|(a, x), (b, y)| {
                        x.total_cmp(y)
                            .then_with(|| (**a == "GND").cmp(&(**b == "GND")))
                            .then_with(|| b.cmp(a))
                    })
                    .map(|(&n, _)| n)
            });
        let length = primary.and_then(|n| covered.get(n)).copied().unwrap_or(0.);
        let pct = 100.0 * (length + unknown) / total;
        if pct >= cfg.min_coverage_pct {
            continue;
        }
        let Some(sample) = routes
            .iter()
            .filter(|r| !r.skipped)
            .flat_map(|r| &r.parts)
            .find(|p| {
                p.reference
                    .is_none_or(|i| ctx.spatial.surfaces[i].net.as_deref() != primary)
            })
        else {
            continue;
        };
        let track = &ctx.graph.tracks[sample.track];
        let mut d = diagnostic(
            ctx,
            &RULES[2],
            "insufficient_coverage",
            &track.layer,
            net,
            Some(sample.a),
            &Items::tracks(ctx, [sample.track]),
        );
        d.location.line = track.source_line;
        d.message = format!(
            "{net} has {pct:.1}% coverage by its primary reference (minimum {:.1}%).",
            cfg.min_coverage_pct
        );
        d.remediation="Restore continuous ground beneath the signal or reroute it over its primary reference.".into();
        d.metrics = BTreeMap::from([
            ("net".into(), MetricValue::Text(net.into())),
            (
                "primary_ref_net".into(),
                primary.map_or(MetricValue::Null, |n| MetricValue::Text(n.into())),
            ),
            ("total_length_mm".into(), MetricValue::Float(total / 1e6)),
            ("covered_length_mm".into(), MetricValue::Float(length / 1e6)),
            ("coverage_pct".into(), MetricValue::Float(pct)),
            (
                "min_coverage_pct".into(),
                MetricValue::Float(cfg.min_coverage_pct),
            ),
        ]);
        if unknown > 0. {
            d.message = format!(
                "{net} has at most {pct:.1}% primary reference coverage, including all unresolved copper (minimum {:.1}%).",
                cfg.min_coverage_pct
            );
            d.metrics.remove("coverage_pct");
            d.metrics.remove("covered_length_mm");
            if ctx
                .config
                .nets
                .get(net)
                .and_then(|n| n.primary_ref_net.as_ref())
                .is_none()
            {
                d.metrics.remove("primary_ref_net");
            }
            d.metrics
                .insert("coverage_upper_bound_pct".into(), MetricValue::Float(pct));
            d.metrics.insert(
                "unknown_length_mm".into(),
                MetricValue::Float(unknown / 1e6),
            );
        }
        out.push(d);
    }
    out
}

// The two points must be in one continuous region lacking reference copper.
// An intervening strip of grounded fill distinguishes even very close gaps.
fn same_void(ctx: &AnalysisContext<'_>, refs: &References, layer: &str, a: P, b: P) -> bool {
    let reference_layer = if layer == "F.Cu" { "B.Cu" } else { "F.Cu" };
    ctx.spatial
        .query(reference_layer, [a, b].into_iter())
        .into_iter()
        .all(|i| {
            let s = &ctx.spatial.surfaces[i];
            s.feature != Feature::Island
                || !refs.grounded.contains(&refs.component[i])
                || s.intervals(a, b).is_empty()
        })
}

type Segment = GeomWithData<Line<[f64; 2]>, (usize, usize)>;
struct Leg<'a> {
    routes: Vec<&'a Projected<'a>>,
    covered: BTreeMap<&'a str, RTree<Segment>>,
    terminals: BTreeMap<usize, Vec<NodeIndex>>,
    drivers: BTreeSet<usize>,
    length_nm: i64,
}
impl<'a> Leg<'a> {
    fn new(
        ctx: &AnalysisContext<'_>,
        net: &str,
        routes: Vec<&'a Projected<'a>>,
        outputs: &BTreeSet<(usize, &str)>,
    ) -> Self {
        let mut layers = BTreeMap::<_, Vec<_>>::new();
        for (r, route) in routes.iter().enumerate() {
            let segments = layers.entry(route.route.layer).or_default();
            for (i, p) in route.parts.iter().enumerate() {
                segments.push(Segment::new(
                    Line::new([p.a.x as f64, p.a.y as f64], [p.b.x as f64, p.b.y as f64]),
                    (r, i),
                ));
            }
        }
        let covered = layers
            .into_iter()
            .map(|(l, s)| (l, RTree::bulk_load(s)))
            .collect();
        let mut terminals = BTreeMap::<_, Vec<_>>::new();
        let mut length_nm = 0;
        let mut drivers = BTreeSet::new();
        if let Some(graph) = ctx.spatial.physical_nets.get(net) {
            for id in graph.node_indices() {
                if let CopperNode::Pad(p) = graph[id] {
                    let pad = &ctx.graph.pads[p];
                    if outputs.contains(&(pad.footprint, pad.number.as_str())) {
                        drivers.insert(pad.footprint);
                    }
                    terminals
                        .entry(ctx.graph.pads[p].footprint)
                        .or_default()
                        .push(id);
                }
            }
            length_nm = graph
                .edge_weights()
                .map(|e| match e {
                    CopperEdge::Track { length_nm, .. } => *length_nm,
                    _ => 0,
                })
                .sum();
        }
        Self {
            covered,
            routes,
            terminals,
            drivers,
            length_nm,
        }
    }
    fn lengths_from(
        &self,
        graph: &boardproof_ir::CopperGraph,
        source: usize,
    ) -> BTreeMap<usize, i64> {
        let mut lengths = BTreeMap::<usize, i64>::new();
        for &start in &self.terminals[&source] {
            let paths = dijkstra(graph, start, None, |e| match e.weight() {
                CopperEdge::Track { length_nm, .. } => *length_nm,
                CopperEdge::Contact | CopperEdge::Barrel { .. } => 0,
            });
            for (&fp, ends) in &self.terminals {
                if let Some(&length) = ends.iter().filter_map(|i| paths.get(i)).min() {
                    lengths
                        .entry(fp)
                        .and_modify(|len| *len = (*len).min(length))
                        .or_insert(length);
                }
            }
        }
        lengths
    }
    fn asymmetric(
        &self,
        other: &Self,
        ctx: &AnalysisContext<'_>,
        refs: &References,
    ) -> Option<&Piece> {
        for route in &self.routes {
            let Some(partner) = other.covered.get(route.route.layer) else {
                continue;
            };
            for crossing in &route.crossings {
                let mid = crossing.midpoint;
                let point = [mid.x as f64, mid.y as f64];
                let mut nearest = partner
                    .nearest_neighbor_iter_with_distance_2(&point)
                    .peekable();
                let Some(&(_, distance)) = nearest.peek() else {
                    continue;
                };
                let has_counterpart =
                    nearest
                        .take_while(|(_, d)| *d == distance)
                        .any(|(segment, _)| {
                            let (r, i) = segment.data;
                            let other_route = other.routes[r];
                            let piece = &other_route.parts[i];
                            if piece.reference.is_none()
                                && same_void(
                                    ctx,
                                    refs,
                                    route.route.layer,
                                    mid,
                                    interpolate(piece.a, piece.b, 0.5),
                                )
                            {
                                return true;
                            }
                            // Check the neighboring crossings along this route. A diagonal
                            // slot can cross the partner several trace widths downstream.
                            let k = other_route.crossings.partition_point(|c| c.range.end <= i);
                            [k.checked_sub(1), Some(k)]
                                .into_iter()
                                .flatten()
                                .filter_map(|j| other_route.crossings.get(j))
                                .any(|c| same_void(ctx, refs, route.route.layer, mid, c.midpoint))
                        });
                if !has_counterpart {
                    return Some(&route.parts[crossing.range.start]);
                }
            }
        }
        None
    }
}
struct Measurement {
    endpoints: Vec<usize>,
    lengths: (i64, i64),
}
/// Contract physical junctions and barrels, then require one connected open chain of tracks.
fn track_degrees(
    graph: &boardproof_ir::CopperGraph,
) -> Option<(
    petgraph::unionfind::UnionFind<usize>,
    BTreeMap<usize, usize>,
)> {
    use petgraph::{unionfind::UnionFind, visit::EdgeRef};
    let mut joints = UnionFind::new(graph.node_count());
    for edge in graph.edge_references() {
        if !matches!(edge.weight(), CopperEdge::Track { .. }) {
            joints.union(edge.source().index(), edge.target().index());
        }
    }
    let mut degrees = BTreeMap::new();
    let mut components = joints.clone();
    for edge in graph
        .edge_references()
        .filter(|e| matches!(e.weight(), CopperEdge::Track { .. }))
    {
        let (a, b) = (
            joints.find(edge.source().index()),
            joints.find(edge.target().index()),
        );
        if !components.union(a, b) {
            return None;
        }
        *degrees.entry(a).or_insert(0) += 1;
        *degrees.entry(b).or_insert(0) += 1;
    }
    Some((joints, degrees))
}
fn standalone_path(graph: &boardproof_ir::CopperGraph) -> bool {
    track_degrees(graph).is_some_and(|(_, degrees)| {
        degrees.values().all(|&d| d <= 2) && degrees.values().filter(|&&d| d == 1).count() == 2
    })
}

// On a bidirectional bus, identify the same two physical endpoints on both
// legs. A protection tap is interior and dangling copper has no terminal.
fn terminal_ends(graph: &boardproof_ir::CopperGraph, leg: &Leg<'_>) -> Option<[usize; 2]> {
    let (joints, degrees) = track_degrees(graph)?;
    let mut ends = Vec::new();
    for (&fp, pads) in &leg.terminals {
        let roots: BTreeSet<_> = pads
            .iter()
            .map(|p| joints.find(p.index()))
            .filter(|root| degrees.contains_key(root))
            .collect();
        if roots.len() > 1 {
            return None;
        }
        if roots.first().is_some_and(|r| degrees[r] == 1) {
            ends.push(fp);
        }
    }
    ends.try_into().ok()
}

fn measurements(
    ctx: &AnalysisContext<'_>,
    pair: &Pair,
    pos: &Leg<'_>,
    neg: &Leg<'_>,
    shared: &[usize],
) -> Vec<Measurement> {
    // A standalone point-to-point route can still be measured before the
    // footprints are placed. Never sum arbitrary branches or unrelated stubs.
    if shared.len() < 2
        && pos.terminals.len() < 2
        && neg.terminals.len() < 2
        && ctx
            .spatial
            .physical_nets
            .get(&pair.pos)
            .is_some_and(standalone_path)
        && ctx
            .spatial
            .physical_nets
            .get(&pair.neg)
            .is_some_and(standalone_path)
    {
        return vec![Measurement {
            endpoints: shared.to_vec(),
            lengths: (pos.length_nm, neg.length_nm),
        }];
    }
    let common_drivers: Vec<_> = pos.drivers.intersection(&neg.drivers).copied().collect();
    let inferred;
    let shared = if shared.len() > 2 && common_drivers.is_empty() {
        let (Some(p), Some(n)) = (
            terminal_ends(&ctx.spatial.physical_nets[&pair.pos], pos),
            terminal_ends(&ctx.spatial.physical_nets[&pair.neg], neg),
        ) else {
            return vec![];
        };
        if p != n {
            return vec![];
        }
        inferred = p;
        &inferred[..]
    } else {
        shared
    };
    let sources: Vec<_> = if let [first, _] = shared {
        vec![*first]
    } else {
        common_drivers
    };
    let mut result = vec![];
    for source in sources {
        let left = pos.lengths_from(&ctx.spatial.physical_nets[&pair.pos], source);
        let right = neg.lengths_from(&ctx.spatial.physical_nets[&pair.neg], source);
        for &receiver in shared {
            if receiver == source
                || (shared.len() > 2
                    && (pos.drivers.contains(&receiver) || neg.drivers.contains(&receiver)))
            {
                continue;
            }
            if let Some((&p, &n)) = left.get(&receiver).zip(right.get(&receiver)) {
                result.push(Measurement {
                    endpoints: vec![source, receiver],
                    lengths: (p, n),
                });
            }
        }
    }
    result
}
pub(super) fn symmetry(
    ctx: &AnalysisContext<'_>,
    refs: &References,
    pairs: &[Pair],
    projected: &[Projected<'_>],
) -> Vec<Diagnostic> {
    if !ctx.config.is_rule_enabled("RP-004", "rp") {
        return vec![];
    }
    let mut outputs = BTreeSet::new();
    for c in &ctx.graph.components {
        if let Some(fp) = c.footprint {
            outputs.extend(
                c.pins
                    .iter()
                    .filter(|p| {
                        matches!(
                            p.electrical_type.as_str(),
                            "output" | "tri_state" | "open_collector" | "open_emitter"
                        )
                    })
                    .map(|p| (fp, p.number.as_str())),
            );
        }
    }
    let mut by_net = BTreeMap::<_, Vec<_>>::new();
    for route in projected {
        by_net.entry(route.route.net).or_default().push(route);
    }
    let mut out = vec![];
    for pair in pairs {
        let (Some(pos), Some(neg)) = (by_net.get(pair.pos.as_str()), by_net.get(pair.neg.as_str()))
        else {
            continue;
        };
        let pos = Leg::new(ctx, &pair.pos, pos.clone(), &outputs);
        let neg = Leg::new(ctx, &pair.neg, neg.clone(), &outputs);
        let shared: Vec<_> = pos
            .terminals
            .keys()
            .filter(|id| neg.terminals.contains_key(id))
            .copied()
            .collect();
        let measurements = measurements(ctx, pair, &pos, &neg, &shared);
        let asymmetric = if pos.routes.iter().chain(&neg.routes).any(|r| r.skipped) {
            None
        } else {
            pos.asymmetric(&neg, ctx, refs)
                .or_else(|| neg.asymmetric(&pos, ctx, refs))
        };
        let mut findings = Vec::new();
        for m in &measurements {
            let delta = nm_to_mm((m.lengths.0 - m.lengths.1).abs());
            if delta > pair.limit_mm {
                let t = pos.routes[0].route.tracks[0].0;
                findings.push((
                    "length_mismatch",
                    t,
                    ctx.graph.tracks[t].start,
                    Some(m.lengths),
                    &m.endpoints,
                    format!(
                        "{} and {} differ by {delta:.3} mm (limit {:.3} mm).",
                        pair.pos, pair.neg, pair.limit_mm
                    ),
                ));
            }
        }
        if let Some(p) = asymmetric {
            let lengths = match measurements.as_slice() {
                [m] => Some(m.lengths),
                _ => None,
            };
            findings.push((
                "asymmetric_split",
                p.track,
                p.a,
                lengths,
                &shared,
                format!(
                    "The two legs of {}/{} cross different local reference geometry at this gap.",
                    pair.pos, pair.neg
                ),
            ));
        }
        for (subtype, id, point, lengths, endpoints, message) in findings {
            let t = &ctx.graph.tracks[id];
            let items = Items::tracks(ctx, [id]);
            let mut d = diagnostic(
                ctx,
                &RULES[3],
                subtype,
                &t.layer,
                &pair.pos,
                Some(point),
                &items,
            );
            d.location.line = t.source_line;
            d.nets = vec![pair.pos.clone(), pair.neg.clone()];
            d.nets.sort();
            d.refs = endpoints
                .iter()
                .map(|&i| ctx.graph.footprints[i].reference.clone())
                .filter(|s| !s.is_empty())
                .collect();
            d.refs.sort();
            d.refs.dedup();
            d.fingerprint = compute_fingerprint(&FingerprintInput {
                rule_id: "RP-004",
                subtype,
                refs: &d.refs,
                nets: &d.nets,
                item_keys: &items.keys,
                scope: &t.layer,
                x_nm: Some(point.x),
                y_nm: Some(point.y),
            });
            d.message = message;
            d.remediation =
                "Route the legs over the same continuous reference and match their copper lengths."
                    .into();
            let metric =
                |v: Option<i64>| v.map_or(MetricValue::Null, |n| MetricValue::Float(nm_to_mm(n)));
            d.metrics = BTreeMap::from([
                ("pos_net".into(), MetricValue::Text(pair.pos.clone())),
                ("neg_net".into(), MetricValue::Text(pair.neg.clone())),
                ("pos_length_mm".into(), metric(lengths.map(|v| v.0))),
                ("neg_length_mm".into(), metric(lengths.map(|v| v.1))),
                (
                    "delta_length_mm".into(),
                    metric(lengths.map(|(p, n)| (p - n).abs())),
                ),
                ("max_delta_mm".into(), MetricValue::Float(pair.limit_mm)),
                (
                    "asymmetric_split".into(),
                    MetricValue::Bool(asymmetric.is_some()),
                ),
            ]);
            out.push(d);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use boardproof_ir::{CopperGraph, DesignGraph};

    #[test]
    fn multi_drop_lengths_follow_matching_receivers_and_exclude_stubs() {
        let mut spatial = SpatialIndex::default();
        let mut make_leg = |name: &str, last: i64| {
            let mut g = CopperGraph::default();
            let nodes: Vec<_> = (0..4).map(|i| g.add_node(CopperNode::Pad(i))).collect();
            for (a, b, length_nm) in [(0, 1, 5), (1, 2, last), (1, 3, 1000)] {
                g.add_edge(
                    nodes[a],
                    nodes[b],
                    CopperEdge::Track {
                        start_nm: 0,
                        track: 0,
                        length_nm,
                        width_nm: 100,
                        layer: "F.Cu".into(),
                        thickness_nm: 35000,
                    },
                );
            }
            spatial.physical_nets.insert(name.into(), g);
            Leg {
                routes: vec![],
                covered: BTreeMap::new(),
                terminals: BTreeMap::from([
                    (0, vec![nodes[0]]),
                    (1, vec![nodes[1]]),
                    (2, vec![nodes[2]]),
                ]),
                drivers: BTreeSet::from([0]),
                length_nm: 1005 + last,
            }
        };
        let pos = make_leg("D+", 15);
        let neg = make_leg("D-", 25);
        let pair = Pair {
            pos: "D+".into(),
            neg: "D-".into(),
            limit_mm: 2.5,
        };
        let config = boardproof_config::EffectiveConfig::default();
        let ctx = AnalysisContext {
            graph: &DesignGraph::default(),
            spatial: &spatial,
            config: &config,
            run: &RunMetadata::default(),
        };
        let paths = measurements(&ctx, &pair, &pos, &neg, &[0, 1, 2]);
        assert_eq!(
            paths
                .iter()
                .map(|p| (&p.endpoints[..], p.lengths))
                .collect::<Vec<_>>(),
            [(&[0, 1][..], (5, 5)), (&[0, 2][..], (20, 30))]
        );
    }
}
