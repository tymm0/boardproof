use super::*;
use boardproof_ir::{Feature, geometry::distance};
use petgraph::unionfind::UnionFind;
use topology::{Counts, Mode, Network, Part};

pub(super) fn check(c: &Rail<'_, '_>, net: &Network) -> Vec<Diagnostic> {
    let Some(amps) = c.current else { return vec![] };
    let g = c.ctx.graph;
    let radius = physics::quant(
        c.setting("THM-004")
            .and_then(|r| r.via_cluster_radius_mm)
            .unwrap_or(3.0),
        1e6,
    );
    let mut regions = UnionFind::new(net.nodes);
    for link in &net.links {
        if matches!(link.part, Part::Trace { .. }) {
            regions.union(link.ends[0], link.ends[1]);
        }
    }
    let mut counts = vec![Counts::default(); net.nodes];
    for (i, count) in net.counts().into_iter().enumerate() {
        counts[regions.find(i)].add(count)
    }
    let mut spans = BTreeMap::new();
    let mut groups = BTreeMap::<[usize; 2], BTreeSet<usize>>::new();
    let mut transitions = vec![];
    for link in &net.links {
        let mut pair = link.ends.map(|i| regions.find(i));
        pair.sort_unstable();
        match link.part {
            Part::Barrel { via, from, to } => {
                spans.insert((pair, via), (from, to));
                groups.entry(pair).or_default().insert(via);
            }
            Part::PlatedPad => {
                transitions.push(pair);
            }
            _ => {}
        }
    }
    // Identify cuts in the electrical region graph before measuring any barrels.
    // A terminal-free auxiliary plane demands no transition, even if multiple
    // geographically separate stitches join it to the rail.
    let plated = transitions.len();
    transitions.extend(groups.keys().copied());
    let demand = topology::modes(&counts, &transitions);
    let mut measured = vec![];
    for ((pair, mut remaining), &mode) in groups.into_iter().zip(&demand[plated..]) {
        if pair[0] == pair[1] || mode == Mode::Tap {
            continue;
        }
        let mut clusters = vec![];
        while let Some(seed) = remaining.pop_first() {
            let mut cluster = vec![seed];
            let center = g.vias[seed].center;
            let lo = P::new(
                center.x.saturating_sub(radius),
                center.y.saturating_sub(radius),
            );
            let hi = P::new(
                center.x.saturating_add(radius),
                center.y.saturating_add(radius),
            );
            for f in c.ctx.spatial.drills_in_box(lo, hi) {
                if let Feature::Via(i) = f {
                    if remaining.contains(&i)
                        && cluster
                            .iter()
                            .all(|&j| distance(g.vias[i].center, g.vias[j].center) <= radius as f64)
                    {
                        remaining.remove(&i);
                        cluster.push(i)
                    }
                }
            }
            clusters.push(cluster);
        }
        let mode = if clusters.len() == 1 {
            mode
        } else {
            Mode::Bound
        };
        measured.extend(clusters.into_iter().map(|cluster| (cluster, mode, pair)));
    }
    let mut out = vec![];
    for (cluster, mode, pair) in measured {
        let plating = c.ctx.config.default_via_plating_um;
        let capacities = cluster.iter().map(|&i| {
            physics::capacity(
                physics::barrel_area(g.vias[i].drill_nm, plating),
                physics::K_VIA,
                c.budget,
            )
        });
        let single = capacities.clone().fold(f64::INFINITY, f64::min);
        let capacity = capacities.sum::<f64>() * physics::derating(cluster.len());
        if !physics::exceeds(amps, capacity, 1e6) {
            continue;
        }
        let v = &g.vias[cluster[0]];
        let required = libm::ceil(amps / (0.85 * single)) as i64;
        let (from, to) = spans[&(pair, cluster[0])];
        let span = format!("{}–{}", v.layers[from], v.layers[to]);
        let mut d = c.finding(
            "THM-004",
            mode.label(),
            &span,
            Some(v.center),
            vec![],
            mode.severity(),
            mode.confidence(),
        );
        let qualifier = if mode == Mode::Series {
            "series cut-set"
        } else {
            "branch upper bound"
        };
        d.message = format!(
            "{} carries a declared {amps} A ({qualifier}). The {}-via transition screens at {capacity:.3} A. Allow at least {required} parallel vias of the smallest drill size.",
            c.name,
            cluster.len()
        );
        d.location.line = v.source_line;
        d.kicad_uuids = cluster
            .iter()
            .filter_map(|&i| g.vias[i].uuid.clone())
            .collect();
        d.metrics.insert(
            "branch_current_mode".into(),
            MetricValue::Text(mode.label().into()),
        );
        d.metrics
            .insert("via_count".into(), MetricValue::Int(cluster.len() as i64));
        d.metrics
            .insert("recommended_via_count".into(), MetricValue::Int(required));
        number(&mut d, "current_a", amps);
        number(&mut d, "cluster_capacity_a", capacity);
        number(&mut d, "plating_um", plating);
        number(
            &mut d,
            "via_drill_mm",
            boardproof_ir::nm_to_mm(cluster.iter().map(|&i| g.vias[i].drill_nm).min().unwrap()),
        );
        let keys = cluster
            .iter()
            .map(|&i| {
                let v = &g.vias[i];
                format!("{},{}", v.center.x, v.center.y)
            })
            .collect::<Vec<_>>();
        identify(&mut d, &keys);
        for i in cluster {
            let p = g.vias[i].center;
            d.overlay_geometry.push(OverlayPrimitive::PointMarker {
                x_mm: boardproof_ir::nm_to_mm(p.x),
                y_mm: boardproof_ir::nm_to_mm(p.y),
                radius_mm: boardproof_ir::nm_to_mm(g.vias[i].diameter_nm) / 2.0,
                label: None,
            })
        }
        out.push(d);
    }
    out
}
