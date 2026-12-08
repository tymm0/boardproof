use super::*;
use boardproof_ir::Feature;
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
    let mut groups = BTreeMap::<_, BTreeSet<usize>>::new();
    let mut transitions = vec![];
    for link in &net.links {
        let mut pair = link.ends.map(|i| regions.find(i));
        pair.sort_unstable();
        match link.part {
            Part::Barrel { via, from, to } => {
                let layers = &g.vias[via].layers;
                groups
                    .entry((pair, layers[from].as_str(), layers[to].as_str()))
                    .or_default()
                    .insert(via);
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
    transitions.extend(groups.keys().map(|k| k.0));
    let demand = topology::modes(&counts, &transitions);
    let mut measured = vec![];
    let key = |i: usize| {
        let v = &g.vias[i];
        (
            v.center,
            v.drill_nm,
            v.diameter_nm,
            &v.layer_diameters,
            &v.layers,
            &v.uuid,
            v.source_line,
        )
    };
    let near = |a: P, b: P| {
        let dx = i128::from(a.x) - i128::from(b.x);
        let dy = i128::from(a.y) - i128::from(b.y);
        let r = i128::from(radius);
        dx.abs() <= r && dy.abs() <= r && dx * dx + dy * dy <= r * r
    };
    for (((pair, from, to), mut remaining), &mode) in groups.into_iter().zip(&demand[plated..]) {
        if pair[0] == pair[1] || mode == Mode::Tap {
            continue;
        }
        let mut clusters = vec![];
        let mut seeds = remaining.iter().copied().collect::<Vec<_>>();
        seeds.sort_unstable_by_key(|&i| key(i));
        for seed in seeds {
            if !remaining.remove(&seed) {
                continue;
            }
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
            let mut neighbors = c
                .ctx
                .spatial
                .drills_in_box(lo, hi)
                .into_iter()
                .filter_map(|f| match f {
                    Feature::Via(i) if remaining.contains(&i) => Some(i),
                    _ => None,
                })
                .collect::<Vec<_>>();
            neighbors.sort_unstable_by_key(|&i| key(i));
            for i in neighbors {
                if cluster
                    .iter()
                    .all(|&j| near(g.vias[i].center, g.vias[j].center))
                {
                    remaining.remove(&i);
                    cluster.push(i);
                }
            }
            clusters.push(cluster);
        }
        let mode = if clusters.len() == 1 {
            mode
        } else {
            Mode::Bound
        };
        measured.extend(
            clusters
                .into_iter()
                .map(|cluster| (cluster, mode, from, to)),
        );
    }
    let mut out = vec![];
    for (cluster, mode, from, to) in measured {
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
        let span = format!("{from}–{to}");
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
