use super::geometry::Curve;
use super::shape::{Shape, bounds, copper, drill, land};
use super::*;
use boardproof_ir::{Surface, geometry::distance};
use std::collections::BTreeSet;

fn surface_site<'a>(site: Site<'a>, ctx: &AnalysisContext<'_>, s: &Surface, id: usize) -> Site<'a> {
    let mut site = site.feature(ctx.graph, s.feature);
    if matches!(s.feature, Feature::Island | Feature::Floating) {
        // Source zone IDs survive a rebuild of the spatial index. Distinguish
        // disconnected islands of the same zone even within one fingerprint bin.
        for &z in &ctx.spatial.island_zones[&id] {
            let zone = &ctx.graph.zones[z];
            site.keys.push(format!("zone:{}", zone.id));
            site.uuids.extend(zone.uuid.iter().cloned());
        }
        let [lo, hi] = s.search_box(0);
        site.keys
            .push(format!("island:{},{}-{},{}", lo.x, lo.y, hi.x, hi.y));
        site.nets.extend(s.net.iter().cloned());
    }
    site
}
pub(super) fn spacing(
    ctx: &AnalysisContext<'_>,
    out: &mut Vec<Diagnostic>,
    declared: &BTreeSet<(usize, usize)>,
) {
    if !ctx.config.is_rule_enabled("DFM-002", "dfm") {
        return;
    }
    let profiles: Vec<_> = ctx
        .config
        .resolved_fab_profiles
        .iter()
        .filter(|p| applies(ctx, p))
        .collect();
    let Some(radius) = profiles
        .iter()
        .map(|p| {
            p.recommended_copper_spacing_nm
                .unwrap_or(0)
                .max(p.min_copper_spacing_nm)
                .max(p.min_smd_pad_spacing_nm.unwrap_or(0))
        })
        .max()
    else {
        return;
    };
    let mut tied = BTreeSet::new();
    // Only footprint copper participates in the declared bridge exemption. Routes leaving it
    // must still pass the spacing check on the rest of the board.
    for group in &ctx.spatial.verified_ties {
        let local: Vec<_> = group
            .iter()
            .copied()
            .filter(|&i| {
                matches!(
                    ctx.spatial.surfaces[i].feature,
                    Feature::Pad(_) | Feature::Graphic(_)
                )
            })
            .collect();
        // The footprint graphic is the bridge. Exempt its contact with copper
        // landing on its own declared pad, never two board routes as a pair.
        for &route in group {
            let surface = &ctx.spatial.surfaces[route];
            if !matches!(surface.feature, Feature::Track(_) | Feature::Island) {
                continue;
            }
            for &landing in &local {
                let pad = &ctx.spatial.surfaces[landing];
                let Feature::Pad(k) = pad.feature else {
                    continue;
                };
                if pad.net != surface.net || !pad.touches(surface) {
                    continue;
                }
                for &i in &local {
                    let other = &ctx.spatial.surfaces[i];
                    let exempt = match (surface.feature, other.feature) {
                        (_, Feature::Graphic(_)) => true,
                        (Feature::Track(t), Feature::Pad(q)) if q != k && pad.touches(other) => {
                            // The nearest approach must occur at a landing endpoint.
                            // A trace crossing the opposite land remains a spacing violation.
                            let t = &ctx.graph.tracks[t];
                            let axis = t.mid.map_or_else(
                                || Curve::line(t.start, t.end),
                                |m| Curve::through(t.start, m, t.end),
                            );
                            let Some(target) = land(&ctx.graph.pads[q], &pad.layer) else {
                                continue;
                            };
                            let reach = radius.saturating_add(t.width_nm / 2 + 1);
                            let nearest = Shape::axis(axis, 0.0).gap(&target, reach);
                            [t.start, t.end].into_iter().any(|at| {
                                pad.contacts_track_endpoint(ctx.graph, surface, at)
                                    && Shape::axis(Curve::line(at, at), 0.0)
                                        .gap(&target, reach)
                                        .zip(nearest)
                                        .is_some_and(|(end, line)| end.nm <= line.nm + 1e-6)
                            })
                        }
                        _ => false,
                    };
                    if exempt {
                        tied.insert((i.min(route), i.max(route)));
                    }
                }
            }
        }
        for (k, &a) in local.iter().enumerate() {
            for &b in &local[..k] {
                tied.insert((a.min(b), a.max(b)));
            }
        }
    }
    for (i, a) in ctx.spatial.surfaces.iter().enumerate() {
        let Some(sa) = copper(ctx.graph, a) else {
            continue;
        };
        for j in ctx
            .spatial
            .query(
                &a.layer,
                a.search_box(radius.saturating_add(10_000)).into_iter(),
            )
            .into_iter()
            .filter(|&j| j > i)
        {
            let b = &ctx.spatial.surfaces[j];
            if (a.net.is_some() && a.net == b.net) || tied.contains(&(i, j)) {
                continue;
            }
            let smd_pair = if let (Feature::Pad(p), Feature::Pad(q)) = (a.feature, b.feature) {
                if declared.contains(&(p.min(q), p.max(q)))
                    || same_terminal(&ctx.graph.pads[p], &ctx.graph.pads[q])
                {
                    continue;
                }
                ctx.graph.pads[p].kind == "smd" && ctx.graph.pads[q].kind == "smd"
            } else {
                false
            };
            let Some(sb) = copper(ctx.graph, b) else {
                continue;
            };
            let Some(gap) = sa.gap(&sb, radius) else {
                continue;
            };
            // Touching unassigned drawing primitives within a footprint form
            // one piece of copper. A positive gap is still a fabrication risk.
            if let (Feature::Graphic(x), Feature::Graphic(y)) = (a.feature, b.feature) {
                let owner = ctx.graph.copper_graphics[x].footprint;
                if gap.nm == 0.0
                    && a.net.is_none()
                    && b.net.is_none()
                    && owner.is_some()
                    && owner == ctx.graph.copper_graphics[y].footprint
                {
                    continue;
                }
            }
            for &p in &profiles {
                let site = surface_site(
                    surface_site(Site::new(&a.layer, Some(gap.midpoint())), ctx, a, i),
                    ctx,
                    b,
                    j,
                );
                if let Some(d) = (Check { ctx, p, out }).measure(
                    "DFM-002",
                    "copper_spacing",
                    site,
                    gap.nm,
                    if smd_pair {
                        p.min_smd_pad_spacing_nm.unwrap_or(p.min_copper_spacing_nm)
                    } else {
                        p.min_copper_spacing_nm
                    },
                    p.recommended_copper_spacing_nm,
                ) {
                    overlay(d, gap)
                }
            }
        }
    }
}
pub(super) fn run(c: &mut Check<'_, '_>) {
    let g = c.ctx.graph;
    let p = c.p;
    for (i, t) in g.tracks.iter().enumerate() {
        c.measure(
            "DFM-001",
            "trace_width",
            Site::new(&t.layer, Some(t.start)).feature(g, Feature::Track(i)),
            t.width_nm as f64,
            p.min_trace_width_nm,
            p.recommended_trace_width_nm,
        );
    }
    for z in &g.zones {
        if let Some(w) = z.min_thickness_nm {
            let mut site = Site::new(&z.layer, z.outline.first().and_then(|r| r.first().copied()));
            site.keys.push(z.id.clone());
            site.line = z.source_line;
            site.nets.extend(z.net.iter().cloned());
            c.measure(
                "DFM-001",
                "zone_min_thickness",
                site,
                w as f64,
                p.min_trace_width_nm,
                p.recommended_trace_width_nm,
            );
        }
    }
    if ["DFM-003", "DFM-004", "DFM-006"]
        .iter()
        .any(|id| c.enabled(id))
    {
        holes(c)
    }
    if c.enabled("DFM-005") {
        edges_to_copper(c)
    }
}

fn holes(c: &mut Check<'_, '_>) {
    let g = c.ctx.graph;
    let p = c.p;
    let index = c.ctx.spatial;
    for &f in &index.drill_features {
        let Some((axis, r)) = drill(g, f) else {
            continue;
        };
        let center = boardproof_ir::geometry::interpolate(axis.a, axis.b, 0.5);
        let (plated, kind, layers) = match f {
            Feature::Pad(i) => {
                let pad = &g.pads[i];
                (
                    pad.plated,
                    if pad.plated { "pth_pad" } else { "npth_pad" },
                    &pad.layers,
                )
            }
            Feature::Via(i) => (true, "via", &g.vias[i].layers),
            _ => continue,
        };
        let slot = axis.a != axis.b;
        let (min, rec) = match (plated, slot) {
            (true, true) => (
                p.min_slot_width_nm.max(p.min_pth_drill_nm),
                p.recommended_pth_drill_nm,
            ),
            (true, false) => (p.min_pth_drill_nm, p.recommended_pth_drill_nm),
            (false, true) => (p.min_npth_slot_width_nm.max(p.min_npth_drill_nm), None),
            (false, false) => (p.min_npth_drill_nm, None),
        };
        let site = || Site::new("Drill", Some(center)).feature(g, f);
        c.measure(
            "DFM-003",
            if slot { "slot_width" } else { kind },
            site(),
            r * 2.0,
            min,
            rec,
        );
        if plated && c.enabled("DFM-004") {
            for layer in layers {
                if index.ring_was_stripped(f, layer) {
                    continue;
                }
                let (ring, min, rec) = match f {
                    Feature::Pad(i) => {
                        let Some(shape) = land(&g.pads[i], layer) else {
                            continue;
                        };
                        (
                            shape.ring(axis, r),
                            p.min_pth_annular_ring_nm,
                            p.recommended_pth_annular_ring_nm,
                        )
                    }
                    Feature::Via(i) => {
                        let v = &g.vias[i];
                        (
                            *v.layer_diameters.get(layer).unwrap_or(&v.diameter_nm) as f64 / 2.0
                                - r,
                            p.min_via_annular_ring_nm,
                            p.recommended_via_annular_ring_nm,
                        )
                    }
                    _ => unreachable!(),
                };
                if let Some(d) = c.measure(
                    "DFM-004",
                    kind,
                    Site::new(layer, Some(center)).feature(g, f),
                    ring - p.drill_toolsize_offset_nm as f64 / 2.0,
                    min,
                    rec,
                ) {
                    d.metrics
                        .insert("feature_type".into(), MetricValue::Text(kind.into()));
                    d.metrics.insert(
                        "drill_toolsize_offset_mm".into(),
                        MetricValue::Float(nm_to_mm(p.drill_toolsize_offset_nm)),
                    );
                }
            }
        }
        if !c.enabled("DFM-006") {
            continue;
        }
        let pad_gap = p.min_pad_hole_to_hole_nm.unwrap_or(p.min_hole_to_hole_nm);
        let [lo, hi] = bounds(
            [axis.a, axis.b],
            (r.ceil() as i64)
                .saturating_add(p.min_hole_to_hole_nm.max(pad_gap))
                .saturating_add(5000),
        )
        .unwrap();
        for other in index.drills_in_box(lo, hi).into_iter().filter(|&o| o > f) {
            let Some((b, rb)) = drill(g, other) else {
                continue;
            };
            let raw = axis.gap(b);
            let nm = raw.nm - r - rb;
            let gap = raw.inflate(r, rb);
            let site = Site::new("Drill", Some(gap.midpoint()))
                .feature(g, f)
                .feature(g, other);
            if let Some(d) = c.measure(
                "DFM-006",
                if nm <= 0.0 {
                    "overlapping_drills"
                } else {
                    "hole_spacing"
                },
                site,
                nm,
                if matches!((f, other), (Feature::Pad(_), Feature::Pad(_))) {
                    pad_gap
                } else {
                    p.min_hole_to_hole_nm
                },
                None,
            ) {
                if nm <= 0.0 {
                    d.message
                        .push_str(" Overlapping drill hits will break CNC drill bits.")
                }
                overlay(d, gap);
            }
        }
    }
}
/// Follow the local cut through a plated land across tessellation vertices.
fn castellation_edges(
    pad: &boardproof_ir::Pad,
    nearby: &[(Curve, Gap)],
    shape: &Shape<'_>,
    limit: i64,
) -> BTreeSet<usize> {
    let mut incident = BTreeMap::<P, Vec<usize>>::new();
    let seed = nearby
        .iter()
        .enumerate()
        .filter_map(|(i, (edge, gap))| {
            let distance = edge.point_distance(pad.center);
            (distance <= 100.0 || (pad.castellated && gap.nm <= 100.0)).then_some((i, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let Some((seed, _)) = seed else {
        return BTreeSet::new();
    };
    let mut pending = vec![seed];
    for (i, &(edge, _)) in nearby.iter().enumerate() {
        for end in [edge.a, edge.b] {
            if shape
                .gap(&Shape::axis(Curve::line(end, end), 0.0), limit)
                .is_some_and(|g| g.nm < limit as f64)
            {
                incident.entry(end).or_default().push(i);
            }
        }
    }
    let mut found = BTreeSet::new();
    while let Some(i) = pending.pop() {
        if found.insert(i) {
            for end in [nearby[i].0.a, nearby[i].0.b] {
                pending.extend(incident.remove(&end).into_iter().flatten());
            }
        }
    }
    found
}
fn edges_to_copper(c: &mut Check<'_, '_>) {
    let g = c.ctx.graph;
    let limit = c.p.min_copper_to_edge_nm;
    for (i, s) in c.ctx.spatial.surfaces.iter().enumerate() {
        let Some(shape) = copper(g, s) else { continue };
        let pad = if let Feature::Pad(i) = s.feature {
            Some(&g.pads[i])
        } else {
            None
        };
        if pad.is_some_and(|p| {
            c.ctx
                .config
                .components
                .get(&g.footprints[p.footprint].reference)
                .and_then(|cfg| cfg.edge_grounding_exempt)
                == Some(true)
        }) {
            continue;
        }
        let [a, b] = s.search_box(limit.saturating_add(10_000));
        let nearby: Vec<_> = c
            .ctx
            .spatial
            .outline_edges(a, b)
            .into_iter()
            .filter_map(|(x, y)| {
                let edge = Curve::line(x, y);
                let gap = shape.gap(&Shape::axis(edge, 0.0), limit)?;
                (gap.nm < limit as f64).then_some((edge, gap))
            })
            .collect();
        let exempt = pad
            .filter(|p| p.plated)
            .map(|p| castellation_edges(p, &nearby, &shape, limit))
            .unwrap_or_default();
        let finger =
            pad.is_some_and(|p| p.kind == "smd" && g.footprints[p.footprint].edge_connector);
        let best = nearby
            .into_iter()
            .enumerate()
            .filter_map(|(i, (_, gap))| {
                (!(exempt.contains(&i) || (finger && gap.nm <= 100.0))).then_some(gap)
            })
            .reduce(Gap::smaller);
        if let Some(gap) = best {
            if let Some(d) = c.measure(
                "DFM-005",
                "board_edge_clearance",
                surface_site(Site::new(&s.layer, Some(gap.midpoint())), c.ctx, s, i),
                gap.nm,
                limit,
                None,
            ) {
                overlay(d, gap)
            }
        }
    }
}

pub(super) fn outline(ctx: &AnalysisContext<'_>, out: &mut Vec<Diagnostic>) {
    let o = &ctx.graph.board_outline;
    let mut emit = |sub: &str, a: Option<P>, b: Option<P>, message: String| {
        let mut site = Site::new("Edge.Cuts", a);
        if let Some(end) = b {
            site.keys.push(format!("{},{}", end.x, end.y))
        }
        let mut d = site.finding(ctx, None, "DFM-012", sub, Severity::Error, message);
        if let (Some(a), Some(b)) = (a, b) {
            d.metrics
                .insert("end_x_mm".into(), MetricValue::Float(nm_to_mm(b.x)));
            d.metrics
                .insert("end_y_mm".into(), MetricValue::Float(nm_to_mm(b.y)));
            d.metrics
                .insert("span_mm".into(), MetricValue::Float(distance(a, b) / 1e6));
        }
        out.push(d);
    };
    if o.loops.is_empty() && o.open_edges.is_empty() {
        emit(
            "missing_outline",
            None,
            None,
            "The board has no Edge.Cuts outline.".into(),
        )
    }
    for chain in &o.open_edges {
        if let (Some(&a), Some(&b)) = (chain.first(), chain.last()) {
            emit(
                "open_outline",
                Some(a),
                Some(b),
                format!(
                    "Open outline ends at ({}, {}) and ({}, {}) mm.",
                    nm_to_mm(a.x),
                    nm_to_mm(a.y),
                    nm_to_mm(b.x),
                    nm_to_mm(b.y)
                ),
            );
        }
    }
    for &(a, b) in &o.duplicate_edges {
        emit(
            "duplicate_edge",
            Some(a),
            Some(b),
            "Overlapping Edge.Cuts segments describe the same cut.".into(),
        )
    }
    for &((a, b), (x, y)) in &o.intersections {
        let at = Curve::line(a, b).gap(Curve::line(x, y)).midpoint();
        emit(
            "self_intersection",
            Some(at),
            None,
            "Board outline segments intersect.".into(),
        );
    }
}
