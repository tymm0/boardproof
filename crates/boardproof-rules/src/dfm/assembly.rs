use super::geometry::Curve;
use super::shape::{Shape, bounds, drill, land};
use super::*;
use boardproof_ir::{
    Surface,
    geometry::{Region, distance, edges, orient},
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use std::collections::BTreeSet;

type Entry = GeomWithData<Rectangle<[f64; 2]>, usize>;
pub(super) struct MaskIndex(BTreeMap<String, RTree<Entry>>);
fn xy(p: P) -> [f64; 2] {
    [p.x as f64, p.y as f64]
}
impl MaskIndex {
    pub fn new(g: &DesignGraph) -> Self {
        let mut layers = BTreeMap::<String, Vec<_>>::new();
        for (i, p) in g.pads.iter().enumerate() {
            for (side, r) in &p.mask_openings {
                if let Some([a, b]) = bounds(r.iter().flatten().copied(), 0) {
                    layers
                        .entry(side.clone())
                        .or_default()
                        .push(GeomWithData::new(Rectangle::from_corners(xy(a), xy(b)), i));
                }
            }
        }
        Self(
            layers
                .into_iter()
                .map(|(s, v)| (s, RTree::bulk_load(v)))
                .collect(),
        )
    }
    fn near(&self, side: &str, r: &Region, limit: i64) -> Vec<usize> {
        let Some(([a, b], tree)) = bounds(r.iter().flatten().copied(), limit).zip(self.0.get(side))
        else {
            return vec![];
        };
        let mut ids: Vec<_> = tree
            .locate_in_envelope_intersecting(&AABB::from_corners(xy(a), xy(b)))
            .map(|e| e.data)
            .collect();
        ids.sort_unstable();
        ids
    }
}
pub(super) fn run(
    c: &mut Check<'_, '_>,
    mask: &MaskIndex,
    fab: bool,
    tied_pads: &BTreeSet<(usize, usize)>,
) {
    if fab && c.enabled("DFM-007") {
        mask_dams(c, mask, tied_pads)
    }
    if fab && c.enabled("DFM-011") {
        via_in_pad(c)
    }
    if c.enabled("DFM-008") {
        silk(c, mask)
    }
}
fn mask_shape<'a>(pad: &'a boardproof_ir::Pad, side: &str) -> Shape<'a> {
    let layer = if side == "F.Mask" { "F.Cu" } else { "B.Cu" };
    if let Some(mut shape) = land(pad, layer) {
        let radius = shape.radius + pad.mask_margin_nm as f64;
        if radius >= 0.0 {
            shape.radius = radius;
            return shape;
        }
    }
    Shape::region(&pad.mask_openings[side])
}
fn mask_dams(c: &mut Check<'_, '_>, index: &MaskIndex, tied_pads: &BTreeSet<(usize, usize)>) {
    let g = c.ctx.graph;
    let limit = c.p.min_solder_mask_dam_nm;
    let flag = c
        .ctx
        .config
        .rules
        .get("DFM-007")
        .and_then(|r| r.flag_ganged_mask)
        .unwrap_or(false);
    for (i, p) in g.pads.iter().enumerate() {
        for (side, opening) in &p.mask_openings {
            for j in index
                .near(side, opening, limit.saturating_add(10_000))
                .into_iter()
                .filter(|&j| j > i)
            {
                let q = &g.pads[j];
                if (p.net.is_some() && p.net == q.net)
                    || same_terminal(p, q)
                    || tied_pads.contains(&(i, j))
                {
                    continue;
                }
                let Some(gap) = mask_shape(p, side).gap(&mask_shape(q, side), limit) else {
                    continue;
                };
                let ganged = gap.nm == 0.0
                    && p.footprint == q.footprint
                    && distance(p.center, q.center) <= 400_000.0;
                let site = Site::new(side, Some(gap.midpoint()))
                    .feature(g, Feature::Pad(i))
                    .feature(g, Feature::Pad(j));
                if let Some(d) = c.measure(
                    "DFM-007",
                    if ganged { "ganged_mask" } else { "mask_dam" },
                    site,
                    gap.nm,
                    limit,
                    None,
                ) {
                    if ganged && !flag {
                        d.severity = Severity::Info;
                        d.message.push_str(" Fine-pitch pads share a mask opening.")
                    }
                    overlay(d, gap)
                }
            }
        }
    }
}
fn silk(c: &mut Check<'_, '_>, index: &MaskIndex) {
    let g = c.ctx.graph;
    let p = c.p;
    for (i, s) in g.silkscreen.iter().enumerate() {
        if s.text.as_deref() == Some("") {
            continue;
        }
        let anchor = s.anchor.or_else(|| s.ink.first()?.first().copied());
        let site = |at| {
            let mut site = Site::new(&s.layer, at);
            site.line = s.source_line;
            site.keys.push(format!("silk-{i}"));
            if let Some(k) = s.footprint {
                site.refs.push(g.footprints[k].reference.clone())
            }
            site
        };
        if !s.filled && (s.stroke_width_nm > 0 || s.text.is_none()) {
            c.measure(
                "DFM-008",
                "stroke_width",
                site(anchor),
                s.stroke_width_nm as f64,
                p.min_silkscreen_stroke_nm,
                None,
            );
        }
        if let Some(h) = s.text_height_nm {
            c.measure(
                "DFM-008",
                "text_height",
                site(anchor),
                h as f64,
                p.min_silkscreen_text_height_nm,
                None,
            );
        }
        let side = if s.layer == "F.SilkS" {
            "F.Mask"
        } else {
            "B.Mask"
        };
        for j in index.near(
            side,
            &s.ink,
            p.min_silkscreen_to_pad_nm.saturating_add(5000),
        ) {
            let pad = &g.pads[j];
            if let Some(gap) =
                Shape::region(&s.ink).gap(&mask_shape(pad, side), p.min_silkscreen_to_pad_nm)
            {
                if let Some(d) = c.measure(
                    "DFM-008",
                    "silk_to_pad",
                    site(Some(gap.midpoint())).feature(g, Feature::Pad(j)),
                    gap.nm,
                    p.min_silkscreen_to_pad_nm,
                    None,
                ) {
                    if s.estimated_text_bounds {
                        d.confidence = Confidence::Medium
                    }
                    overlay(d, gap)
                }
            }
        }
    }
}
fn angle(a: P, at: P, b: P) -> f64 {
    let dot = (a.x - at.x) as f64 * (b.x - at.x) as f64 + (a.y - at.y) as f64 * (b.y - at.y) as f64;
    libm::atan2((orient(at, a, b) as f64).abs(), dot).to_degrees()
}
pub(super) fn junctions(ctx: &AnalysisContext<'_>, out: &mut Vec<Diagnostic>) {
    let g = ctx.graph;
    let limit = ctx
        .config
        .rules
        .get("DFM-009")
        .and_then(|r| r.min_angle_deg)
        .unwrap_or(60.0);
    let mut teardrops = BTreeMap::<&str, Vec<_>>::new();
    for (zone, state) in g.zones.iter().zip(&ctx.spatial.zone_states) {
        if zone.teardrop_type.is_none() || *state == boardproof_ir::FillState::StaleFillDetected {
            continue;
        }
        for contour in zone
            .polygons
            .iter()
            .map(|p| &p.boundary)
            .chain(zone.outline.iter().filter(|_| zone.polygons.is_empty()))
        {
            if let Some([a, b]) = bounds(contour.iter().copied(), 0) {
                teardrops
                    .entry(&zone.layer)
                    .or_default()
                    .push(GeomWithData::new(
                        Rectangle::from_corners(xy(a), xy(b)),
                        (zone.net.as_deref(), contour),
                    ));
            }
        }
    }
    let teardrops: BTreeMap<_, _> = teardrops
        .into_iter()
        .map(|(l, v)| (l, RTree::bulk_load(v)))
        .collect();
    let mut seen = BTreeSet::new();
    for (i, t) in g
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.mid.is_none() && t.net.is_some() && t.start != t.end)
    {
        for (at, away) in [(t.start, t.end), (t.end, t.start)] {
            if teardrops.get(t.layer.as_str()).is_some_and(|tree| {
                tree.locate_in_envelope_intersecting(&AABB::from_point(xy(at)))
                    .any(|e| {
                        e.data.0 == t.net.as_deref()
                            && boardproof_ir::geometry::contains(std::slice::from_ref(e.data.1), at)
                    })
            }) {
                continue;
            }
            let ids = ctx.spatial.query(&t.layer, std::iter::once(at));
            let Some(track_surface) = ids
                .iter()
                .map(|&j| &ctx.spatial.surfaces[j])
                .find(|s| s.feature == Feature::Track(i))
            else {
                continue;
            };
            if ids.iter().any(|&j| {
                let s = &ctx.spatial.surfaces[j];
                (match s.feature {
                    Feature::Pad(k) => g.pads[k].teardrops.as_ref().is_some_and(|v| v.enabled),
                    Feature::Via(k) => g.vias[k].teardrops.as_ref().is_some_and(|v| v.enabled),
                    _ => false,
                }) && s.contacts_track_endpoint(g, track_surface, at)
            }) {
                continue;
            }
            for j in ids {
                let s = &ctx.spatial.surfaces[j];
                if s.net != t.net {
                    continue;
                }
                let (sub, degrees) = match s.feature {
                    Feature::Track(k) if k != i => {
                        let u = &g.tracks[k];
                        if u.mid.is_some() || Curve::line(u.start, u.end).point_distance(at) > 1.0 {
                            continue;
                        }
                        // Collinear overlap has no wedge. In particular a tap within
                        // 1 nm of an endpoint must not create a spurious zero-degree ray.
                        if orient(at, away, u.start) == orient(at, away, u.end) {
                            continue;
                        }
                        let Some(theta) = [u.start, u.end]
                            .into_iter()
                            .filter(|q| *q != at)
                            .map(|q| angle(away, at, q))
                            .min_by(f64::total_cmp)
                        else {
                            continue;
                        };
                        ("acute_junction", theta)
                    }
                    Feature::Pad(k) => {
                        let pad = &g.pads[k];
                        if pad.geometry_on(&t.layer).is_none_or(|v| v.shape != "rect")
                            || !s.contacts_track_endpoint(g, track_surface, at)
                            || s.contacts_track_endpoint(g, track_surface, away)
                        {
                            continue;
                        }
                        let Some(poly) = pad.copper_on(&t.layer) else {
                            continue;
                        };
                        let theta = poly
                            .iter()
                            .flat_map(|r| edges(r))
                            .filter(|&(a, b)| {
                                boardproof_ir::geometry::segments_touch(at, away, a, b)
                            })
                            .flat_map(|(a, b)| [(a, b), (b, a)])
                            // At a corner only one ray of each incident edge exists.
                            // On the middle of an edge both directions remain available.
                            .filter(|&(_, end)| orient(at, away, end) != 0)
                            .map(|(start, end)| {
                                angle(
                                    away,
                                    at,
                                    P::new(at.x + end.x - start.x, at.y + end.y - start.y),
                                )
                            })
                            .min_by(f64::total_cmp);
                        let Some(theta) = theta else { continue };
                        ("acute_pad_entry", theta)
                    }
                    _ => continue,
                };
                let f = Feature::Track(i);
                // Two non-parallel straight tracks have at most one junction.
                // Both endpoints may witness it under the 1 nm contact tolerance.
                let site_key = (!matches!(s.feature, Feature::Track(_))).then_some(at);
                if degrees <= 1e-8
                    || degrees + 1e-8 >= limit
                    || !seen.insert((site_key, f.min(s.feature), f.max(s.feature)))
                {
                    continue;
                }
                let site = Site::new(&t.layer, Some(at))
                    .feature(g, f)
                    .feature(g, s.feature);
                let mut d = site.finding(
                    ctx,
                    None,
                    "DFM-009",
                    sub,
                    Severity::Warning,
                    format!("Copper meets at {degrees:.2} degrees, below {limit} degrees."),
                );
                d.metrics.insert(
                    "angle_deg".into(),
                    MetricValue::Float((degrees * 1000.0).round() / 1000.0),
                );
                out.push(d);
            }
        }
    }
}
/// Require a continuous swath of saved fill around at least half the perimeter.
fn broad_attachment(contour: &[P], pour: &Surface) -> bool {
    let mut length = 0.0;
    let mut runs: Vec<(f64, f64)> = Vec::new();
    for (a, b) in edges(contour) {
        let width = distance(a, b);
        for (lo, hi) in pour.intervals(a, b) {
            let start = length + lo * width;
            let end = length + hi * width;
            if let Some(last) = runs.last_mut().filter(|r| r.1 == start) {
                last.1 = end;
            } else {
                runs.push((start, end));
            }
        }
        length += width;
    }
    if length == 0.0 || runs.is_empty() {
        return false;
    }
    let first = runs[0];
    let last = runs[runs.len() - 1];
    runs.iter().any(|&(a, b)| (b - a) * 2.0 >= length)
        || (first.0 == 0.0 && last.1 == length && (first.1 + length - last.0) * 2.0 >= length)
}

fn nearby_mass(ctx: &AnalysisContext<'_>, s: &Surface) -> (bool, i64) {
    let mut wide = 0;
    let mut solid = false;
    let g = ctx.graph;
    let Feature::Pad(k) = s.feature else {
        return (false, 0);
    };
    let pad = &g.pads[k];
    let center = pad.center;
    let [lo, hi] = bounds([center], 1_500_000).unwrap();
    for j in ctx.spatial.query(&s.layer, [lo, hi].into_iter()) {
        let b = &ctx.spatial.surfaces[j];
        if b.net != s.net || s.net.is_none() {
            continue;
        }
        match b.feature {
            Feature::Track(i) if s.touches(b) => wide = wide.max(g.tracks[i].width_nm),
            Feature::Island | Feature::Floating
                if !matches!(pad.zone_connect, Some(0 | 1)) && s.touches(b) =>
            {
                solid |= matches!(pad.zone_connect, Some(2 | 3))
                    || s.region.iter().any(|land| {
                        if !broad_attachment(land, b) {
                            return false;
                        }
                        // Check just beyond the land as well. A filled pad body with
                        // narrow spokes cannot establish a broad path into the plane.
                        let [lo, hi] = s.search_box(0);
                        let origin = boardproof_ir::geometry::interpolate(lo, hi, 0.5);
                        let outside: Vec<_> = land
                            .iter()
                            .map(|&p| boardproof_ir::geometry::interpolate(origin, p, 1.1))
                            .collect();
                        broad_attachment(&outside, b)
                    });
            }
            _ => {}
        }
    }
    (solid, wide)
}
pub(super) fn passives(ctx: &AnalysisContext<'_>, out: &mut Vec<Diagnostic>) {
    let g = ctx.graph;
    let cfg = ctx.config.rules.get("DFM-010");
    let span = cfg.and_then(|r| r.max_package_span_mm).unwrap_or(2.4) * 1e6;
    let ratio = cfg.and_then(|r| r.max_copper_width_ratio).unwrap_or(3.0);
    let mut pads = BTreeMap::<usize, Vec<usize>>::new();
    for (i, p) in g
        .pads
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.layers.is_empty())
    {
        pads.entry(p.footprint).or_default().push(i)
    }
    let surfaces: BTreeMap<_, _> = ctx
        .spatial
        .surfaces
        .iter()
        .filter_map(|s| {
            if let Feature::Pad(i) = s.feature {
                Some(((i, s.layer.as_str()), s))
            } else {
                None
            }
        })
        .collect();
    let fitted: BTreeMap<_, _> = g
        .components
        .iter()
        .filter_map(|part| Some((part.footprint?, part.fitted)))
        .collect();
    for (owner, ids) in pads {
        if !fitted
            .get(&owner)
            .copied()
            .unwrap_or(!g.footprints[owner].dnp)
        {
            continue;
        }
        let fp = &g.footprints[owner];
        let prefix = fp.reference.trim_end_matches(|c: char| c.is_ascii_digit());
        let &[a, b] = ids.as_slice() else { continue };
        if !matches!(prefix, "R" | "C" | "L" | "FB")
            || [a, b].iter().any(|&i| g.pads[i].kind != "smd")
        {
            continue;
        }
        for layer in ["F.Cu", "B.Cu"] {
            let Some((&s, &t)) = surfaces.get(&(a, layer)).zip(surfaces.get(&(b, layer))) else {
                continue;
            };
            let (p, q) = (g.pads[a].center, g.pads[b].center);
            let len = distance(p, q);
            if len == 0.0 {
                continue;
            }
            let mut range = (f64::INFINITY, f64::NEG_INFINITY);
            for v in s.region.iter().chain(&t.region).flatten() {
                let d = ((v.x - p.x) as f64 * (q.x - p.x) as f64
                    + (v.y - p.y) as f64 * (q.y - p.y) as f64)
                    / len;
                range = (range.0.min(d), range.1.max(d))
            }
            if range.1 - range.0 > span {
                continue;
            }
            let masses = [nearby_mass(ctx, s), nearby_mass(ctx, t)];
            for (heavy, light) in [(masses[0], masses[1]), (masses[1], masses[0])] {
                if !light.0
                    && (1..=300_000).contains(&light.1)
                    && (heavy.0 || (heavy.1 >= 800_000 && heavy.1 as f64 > ratio * light.1 as f64))
                {
                    let site = Site::new(layer, Some(p))
                        .feature(g, Feature::Pad(a))
                        .feature(g, Feature::Pad(b));
                    let mut d = site.finding(
                        ctx,
                        None,
                        "DFM-010",
                        "thermal_asymmetry",
                        Severity::Warning,
                        format!(
                            "{} has a copper heat sink opposite a {} mm trace.",
                            fp.reference,
                            nm_to_mm(light.1)
                        ),
                    );
                    d.metrics
                        .insert("solid_pour".into(), MetricValue::Bool(heavy.0));
                    d.metrics.insert(
                        "thin_trace_mm".into(),
                        MetricValue::Float(nm_to_mm(light.1)),
                    );
                    out.push(d);
                }
            }
        }
    }
}
fn via_in_pad(c: &mut Check<'_, '_>) {
    if c.p.allow_via_in_pad {
        return;
    }
    let g = c.ctx.graph;
    let threshold = c
        .ctx
        .config
        .rules
        .get("DFM-011")
        .and_then(|r| r.exempt_thermal_pad_min_area_mm2)
        .unwrap_or(4.0);
    let mut pin_field = BTreeMap::<usize, (P, P, usize)>::new();
    for pad in g
        .pads
        .iter()
        .filter(|p| p.kind == "smd" && g.footprints[p.footprint].reference.starts_with('U'))
    {
        let (lo, hi, count) = pin_field
            .entry(pad.footprint)
            .or_insert((pad.center, pad.center, 0));
        lo.x = lo.x.min(pad.center.x);
        lo.y = lo.y.min(pad.center.y);
        hi.x = hi.x.max(pad.center.x);
        hi.y = hi.y.max(pad.center.y);
        *count += 1;
    }
    for (k, v) in g.vias.iter().enumerate() {
        let (axis, r) = drill(g, Feature::Via(k)).unwrap();
        let search = bounds([v.center], r.ceil() as i64 + 5000).unwrap();
        for l in &v.layers {
            for j in c.ctx.spatial.query(l, search.into_iter()) {
                let s = &c.ctx.spatial.surfaces[j];
                let Feature::Pad(i) = s.feature else { continue };
                let pad = &g.pads[i];
                if pad.kind != "smd" {
                    continue;
                }
                let named = matches!(
                    pad.number.to_ascii_uppercase().as_str(),
                    "EP" | "EPAD" | "THERMAL" | "DAP"
                );
                let central = pin_field
                    .get(&pad.footprint)
                    .is_some_and(|&(lo, hi, count)| {
                        count >= 5
                            && lo.x < pad.center.x
                            && pad.center.x < hi.x
                            && lo.y < pad.center.y
                            && pad.center.y < hi.y
                            && s.contains(boardproof_ir::geometry::interpolate(lo, hi, 0.5))
                    });
                if named || pad.thermal_pad || central {
                    let area: i128 = s
                        .region
                        .iter()
                        .flat_map(|r| edges(r))
                        .map(|(p, q)| {
                            i128::from(p.x) * i128::from(q.y) - i128::from(p.y) * i128::from(q.x)
                        })
                        .sum();
                    if area.abs() as f64 >= threshold * 2e12 {
                        continue;
                    }
                }
                let Some(shape) = land(pad, l) else { continue };
                if shape
                    .gap(&Shape::axis(axis, r), 0)
                    .is_some_and(|gap| gap.nm == 0.0)
                {
                    let site = Site::new(l, Some(v.center))
                        .feature(g, Feature::Via(k))
                        .feature(g, Feature::Pad(i));
                    let message = "A via drill overlaps an SMD land. Use a dog-bone breakout or specify filled and capped vias.";
                    c.emit(
                        "DFM-011",
                        "via_in_pad",
                        site,
                        Severity::Warning,
                        message.into(),
                    );
                }
            }
        }
    }
}
