use super::*;
use boardproof_ir::{
    Feature,
    geometry::{Boolean, Region, arc_length, boolean, distance, interpolate},
};
use petgraph::unionfind::UnionFind;
use topology::{Mode, Network, Part};

#[derive(Clone, Copy)]
struct Interval {
    start: i64,
    end: i64,
    a: P,
    b: P,
}

/// Within each flat-ended chord strip, project every piece of uncovered
/// copper onto the routing axis. A sliver down either side remains exposed.
fn exposed(c: &Rail<'_, '_>, track: usize) -> Vec<Interval> {
    let t = &c.ctx.graph.tracks[track];
    let path = &c.ctx.spatial.centerlines[track];
    let chord: f64 = path.windows(2).map(|w| distance(w[0], w[1])).sum();
    if chord == 0.0 {
        return vec![];
    }
    let scale = t.mid.map_or(1.0, |m| arc_length(t.start, m, t.end) / chord);
    let mut offset = 0.0;
    let mut pieces = vec![];
    for w in path.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = distance(a, b);
        if len == 0.0 {
            continue;
        }
        let (dx, dy) = ((b.x - a.x) as f64 / len, (b.y - a.y) as f64 / len);
        let radius = t.width_nm as f64 / 2.0;
        let normal = |r| (libm::round(-dy * r) as i64, libm::round(dx * r) as i64);
        let (x, y) = normal(radius);
        let (mut ex, mut ey) = normal(radius + 1.0);
        if (ex, ey) == (x, y) {
            if dy.abs() > dx.abs() {
                ex -= dy.signum() as i64;
            } else {
                ey += dx.signum() as i64;
            }
        }
        // A wider plane may be flush on either side. At each station, require
        // coverage of the actual strip and one extra grid step on either side.
        let uncovered = |(left_x, left_y), (right_x, right_y)| {
            let strip = vec![
                P::new(a.x + left_x, a.y + left_y),
                P::new(b.x + left_x, b.y + left_y),
                P::new(b.x - right_x, b.y - right_y),
                P::new(a.x - right_x, a.y - right_y),
            ];
            let pours = c
                .ctx
                .spatial
                .query(&t.layer, strip.iter().copied())
                .into_iter()
                .map(|i| &c.ctx.spatial.surfaces[i])
                .filter(|s| {
                    matches!(s.feature, Feature::Island | Feature::Floating) && s.net == t.net
                });
            let lo = P::new(
                strip.iter().map(|p| p.x).min().unwrap(),
                strip.iter().map(|p| p.y).min().unwrap(),
            );
            let hi = P::new(
                strip.iter().map(|p| p.x).max().unwrap(),
                strip.iter().map(|p| p.y).max().unwrap(),
            );
            let mut regions = vec![vec![strip]];
            for s in pours {
                // Detailed pours have an indexed boundary. Interior strips can be
                // classified without clipping against every vertex of the whole plane.
                if s.edges_in_box(lo, hi).is_empty() {
                    if s.contains(a) {
                        regions.clear();
                        break;
                    }
                    continue;
                }
                let mut next = vec![];
                for r in regions {
                    let cut =
                        boolean(&r, &s.region, Boolean::Difference).unwrap_or_else(|_| vec![r]);
                    next.extend(cut);
                }
                regions = next;
                if regions.is_empty() {
                    break;
                }
            }
            let projected = |r: &Region| {
                let mut lo = 1.0_f64;
                let mut hi = 0.0_f64;
                for p in r.iter().flatten() {
                    let f =
                        (((p.x - a.x) as f64 * dx + (p.y - a.y) as f64 * dy) / len).clamp(0.0, 1.0);
                    lo = lo.min(f);
                    hi = hi.max(f);
                }
                (lo, hi)
            };
            let mut ranges: Vec<_> = regions.iter().map(projected).collect();
            ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut merged: Vec<(f64, f64)> = vec![];
            for (lo, hi) in ranges {
                if let Some(last) = merged.last_mut() {
                    if lo <= last.1 {
                        last.1 = last.1.max(hi);
                        continue;
                    }
                }
                merged.push((lo, hi));
            }
            merged
        };
        let left = uncovered((ex, ey), (x, y));
        let right = uncovered((x, y), (ex, ey));
        let mut j = 0;
        for (begin, end) in left {
            while j < right.len() && right[j].1 <= begin {
                j += 1;
            }
            for &(r0, r1) in right[j..].iter().take_while(|r| r.0 < end) {
                let (lo, hi) = (begin.max(r0), end.min(r1));
                let station = |f: f64| libm::round((offset + f * len) * scale) as i64;
                let (start, end) = (station(lo), station(hi));
                if end > start {
                    pieces.push(Interval {
                        start,
                        end,
                        a: interpolate(a, b, lo),
                        b: interpolate(a, b, hi),
                    });
                }
            }
        }
        offset += len;
    }
    pieces
}
struct Piece {
    a: P,
    b: P,
    length: i64,
    track: usize,
    mode: Mode,
    k: f64,
    thickness: i64,
}
// Canonical integer direction of an unoriented straight span.
pub(super) fn direction(a: P, b: P) -> (i64, i64) {
    let (lo, hi) = (a.min(b), a.max(b));
    let (dx, dy) = (hi.x - lo.x, hi.y - lo.y);
    let (mut x, mut y) = (dx, dy.abs());
    while y != 0 {
        (x, y) = (y, x % y);
    }
    (dx / x.max(1), dy / x.max(1))
}

fn chains(c: &Rail<'_, '_>, pieces: &[Piece], ids: &[usize], same_width: bool) -> Vec<Vec<usize>> {
    let mut joints = BTreeMap::<(&str, P), Vec<usize>>::new();
    for &i in ids {
        let p = &pieces[i];
        let t = &c.ctx.graph.tracks[p.track];
        for at in [p.a, p.b] {
            joints.entry((&t.layer, at)).or_default().push(i)
        }
    }
    let mut degree = BTreeMap::new();
    for p in pieces {
        for at in [p.a, p.b] {
            *degree
                .entry((c.ctx.graph.tracks[p.track].layer.as_str(), at))
                .or_insert(0) += 1;
        }
    }
    let mut sets = UnionFind::new(pieces.len());
    for (joint @ (_, at), ends) in &joints {
        let mut join = |i: usize, j: usize| {
            let (a, b) = (&pieces[i], &pieces[j]);
            if a.mode == b.mode
                && (!same_width
                    || c.ctx.graph.tracks[a.track].width_nm == c.ctx.graph.tracks[b.track].width_nm)
            {
                sets.union(i, j);
            }
        };
        if let (2, &[i, j]) = (degree[joint], ends.as_slice()) {
            join(i, j);
            continue;
        }
        let mut axes = BTreeMap::<_, Vec<_>>::new();
        for &i in ends {
            let p = &pieces[i];
            let other = if p.a == *at { p.b } else { p.a };
            axes.entry(direction(*at, other))
                .or_default()
                .push((i, other));
        }
        for pairs in axes.values() {
            let &[(i, a), (j, b)] = pairs.as_slice() else {
                continue;
            };
            if (a < *at) != (b < *at) {
                join(i, j);
            }
        }
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for &i in ids {
        groups.entry(sets.find(i)).or_default().push(i);
    }
    groups.into_values().collect()
}
fn emit_chain(
    c: &Rail<'_, '_>,
    pieces: &[Piece],
    ids: &[usize],
    rule: &str,
    nominal: i64,
) -> Option<Diagnostic> {
    let g = c.ctx.graph;
    let worst = &pieces[*ids
        .iter()
        .min_by_key(|&&i| {
            (
                g.tracks[pieces[i].track].width_nm,
                pieces[i].a.min(pieces[i].b),
            )
        })
        .unwrap()];
    let t = &g.tracks[worst.track];
    let width = t.width_nm;
    let mut lines = BTreeMap::<_, Vec<_>>::new();
    let mut geometry = Vec::new();
    let mut length = 0;
    for &i in ids {
        let p = &pieces[i];
        let t = &g.tracks[p.track];
        let (a, b) = (p.a.min(p.b), p.a.max(p.b));
        if t.mid.is_some() {
            length += p.length;
            geometry.push((a, b, t.width_nm));
        } else {
            let (dx, dy) = direction(a, b);
            let offset = i128::from(dx) * i128::from(a.y) - i128::from(dy) * i128::from(a.x);
            lines
                .entry((dx, dy, offset, t.width_nm))
                .or_default()
                .push((a, b));
        }
    }
    for ((_, _, _, w), mut spans) in lines {
        spans.sort_unstable();
        let mut run = spans[0];
        for (a, b) in spans.into_iter().skip(1) {
            if a <= run.1 {
                run.1 = run.1.max(b);
            } else {
                geometry.push((run.0, run.1, w));
                length += libm::round(distance(run.0, run.1)) as i64;
                run = (a, b);
            }
        }
        geometry.push((run.0, run.1, w));
        length += libm::round(distance(run.0, run.1)) as i64;
    }
    geometry.sort_unstable();
    let is_neck = rule == "THM-003";
    let min = if is_neck {
        c.setting(rule)
            .and_then(|r| r.min_neckdown_length_mm)
            .unwrap_or(1.0)
    } else {
        c.setting(rule)
            .and_then(|r| r.min_exposed_length_mm)
            .unwrap_or(0.50)
    };
    let mut refs = BTreeSet::new();
    let mut pad_uuids = BTreeSet::new();
    let mut endpoints = BTreeMap::<P, usize>::new();
    for &i in ids {
        for at in [pieces[i].a, pieces[i].b] {
            *endpoints.entry(at).or_default() += 1
        }
    }
    let mut end_tracks = BTreeMap::new();
    for &i in ids {
        for at in [pieces[i].a, pieces[i].b] {
            if endpoints[&at] == 1 {
                end_tracks.insert(at, pieces[i].track);
            }
        }
    }
    let mut enters_pad = false;
    for (at, track) in end_tracks {
        let nearby = c.ctx.spatial.query(&t.layer, [at].into_iter());
        let track = nearby
            .iter()
            .map(|&j| &c.ctx.spatial.surfaces[j])
            .find(|s| s.feature == Feature::Track(track));
        for j in nearby {
            let s = &c.ctx.spatial.surfaces[j];
            if s.net != t.net {
                continue;
            }
            match s.feature {
                Feature::Pad(i)
                    if s.contains(at)
                        || track.is_some_and(|route| s.contacts_track_endpoint(g, route, at)) =>
                {
                    enters_pad = true;
                    pad_uuids.extend(g.pads[i].uuid.iter().cloned());
                    refs.insert(g.footprints[g.pads[i].footprint].reference.clone());
                }
                _ => {}
            }
        }
    }
    let min = physics::quant(min, 1e6);
    if (is_neck && length <= min) || (!is_neck && enters_pad && length < min) {
        return None;
    }
    if is_neck
        && c.current.is_some_and(|amps| {
            width >= physics::required_width(amps, worst.k, c.budget, worst.thickness)
        })
    {
        return None;
    }
    let mode = worst.mode;
    let unknown = c.current.is_none();
    let subtype = if unknown {
        "geometry_only_neckdown"
    } else {
        mode.label()
    };
    let at = *endpoints.keys().next().unwrap();
    let mut d = c.finding(
        rule,
        subtype,
        &t.layer,
        Some(at),
        refs.into_iter().collect(),
        if unknown {
            Severity::Warning
        } else {
            mode.severity()
        },
        if unknown {
            Confidence::Medium
        } else {
            mode.confidence()
        },
    );
    d.location.line = t.source_line;
    let length_mm = boardproof_ir::nm_to_mm(length);
    let width_mm = boardproof_ir::nm_to_mm(width);
    number(&mut d, "trace_width_mm", width_mm);
    number(&mut d, "exposed_length_mm", length_mm);
    number(
        &mut d,
        "copper_thickness_um",
        worst.thickness as f64 / 1000.0,
    );
    d.metrics
        .insert("layer".into(), MetricValue::Text(t.layer.clone()));
    if is_neck {
        number(&mut d, "nominal_width_mm", boardproof_ir::nm_to_mm(nominal))
    }
    if let Some(amps) = c.current {
        let rise = physics::rise(physics::trace_area(width, worst.thickness), worst.k, amps);
        let required = physics::required_width(amps, worst.k, c.budget, worst.thickness);
        number(&mut d, "current_a", amps);
        number(
            &mut d,
            "delta_t_c",
            physics::quant(rise, 100.0) as f64 / 100.0,
        );
        number(&mut d, "max_delta_t_c", c.budget);
        number(
            &mut d,
            "required_width_mm",
            boardproof_ir::nm_to_mm(required),
        );
        let ohms = physics::resistance(
            length,
            physics::trace_area(width, worst.thickness),
            c.ctx.config.ambient_temp_c + rise,
        );
        // Only an equal-section chain has a single cross section for Joule loss.
        if !is_neck {
            number(&mut d, "power_loss_w", amps * amps * ohms)
        }
        d.metrics.insert(
            "branch_current_mode".into(),
            MetricValue::Text(mode.label().into()),
        );
        let assumption = if mode == Mode::Series {
            "on the series supply path"
        } else {
            "as an upper bound on branch current"
        };
        d.message = format!(
            "{} has {length_mm:.3} mm of exposed copper. At {amps} A {assumption}, its {width_mm:.3} mm section screens at a {rise:.2} °C rise against a {:.2} °C budget.",
            c.name, c.budget
        );
    } else {
        d.message = format!(
            "{} narrows from a nominal {:.3} mm to {width_mm:.3} mm across {length_mm:.3} mm of exposed copper.",
            c.name,
            boardproof_ir::nm_to_mm(nominal)
        )
    }
    for (a, b, w) in geometry {
        d.overlay_geometry.push(OverlayPrimitive::Polyline {
            points_mm: [a, b]
                .map(|p| (boardproof_ir::nm_to_mm(p.x), boardproof_ir::nm_to_mm(p.y)))
                .to_vec(),
            width_mm: boardproof_ir::nm_to_mm(w),
            dashed: false,
            style: if d.severity == Severity::Error {
                OverlayStyle::Error
            } else {
                OverlayStyle::Warning
            },
        })
    }
    d.kicad_uuids = pad_uuids.into_iter().collect();
    let keys = endpoints
        .iter()
        .filter(|(_, degree)| **degree != 2)
        .map(|(p, _)| format!("{},{}", p.x, p.y))
        .chain([width.to_string()])
        .collect::<Vec<_>>();
    identify(&mut d, &keys);
    Some(d)
}
pub(super) fn check(c: &Rail<'_, '_>, net: &Network, modes: &[Mode]) -> Vec<Diagnostic> {
    let mut tracks = BTreeMap::<usize, Vec<_>>::new();
    let mut widths = BTreeMap::<i64, i64>::new();
    for (id, e) in net.links.iter().enumerate() {
        if modes[id] == Mode::Tap {
            continue;
        }
        if let Part::Trace { track, start } = e.part {
            tracks.entry(track).or_default().push((start, id));
            *widths
                .entry(c.ctx.graph.tracks[track].width_nm)
                .or_default() += e.length;
        }
    }
    let half = widths.values().sum::<i64>();
    let mut sum = 0;
    let nominal = widths
        .into_iter()
        .find_map(|(w, l)| {
            sum += l;
            (sum >= half - sum).then_some(w)
        })
        .unwrap_or(0);
    let mut pieces = vec![];
    for (track, mut spans) in tracks {
        spans.sort_unstable();
        let exposed = exposed(c, track);
        for (start, id) in spans {
            let e = &net.links[id];
            let end = start + e.length;
            let mode = modes[id];
            for s in &exposed[exposed.partition_point(|s| s.end <= start)..] {
                if s.start >= end {
                    break;
                }
                let lo = s.start.max(start);
                let hi = s.end.min(end);
                if hi <= lo {
                    continue;
                }
                let pt = |k| interpolate(s.a, s.b, (k - s.start) as f64 / (s.end - s.start) as f64);
                let t = &c.ctx.graph.tracks[track];
                pieces.push(Piece {
                    a: pt(lo),
                    b: pt(hi),
                    length: hi - lo,
                    track,
                    mode,
                    k: e.k,
                    thickness: c.ctx.graph.stackup.copper[&t.layer].thickness_nm,
                });
            }
        }
    }
    let mut out = vec![];
    for (rule, same_width) in [("THM-001", true), ("THM-003", false)] {
        if !c.enabled(rule) {
            continue;
        }
        let ids = pieces
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                let w = c.ctx.graph.tracks[p.track].width_nm;
                let hot = c.current.is_some_and(|i| {
                    physics::exceeds(
                        physics::rise(physics::trace_area(w, p.thickness), p.k, i),
                        c.budget,
                        100.0,
                    )
                });
                if same_width {
                    hot
                } else {
                    (c.wide_class || c.current.is_some_and(|i| i >= 0.5)) && w < nominal - w
                }
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        for group in chains(c, &pieces, &ids, same_width) {
            out.extend(emit_chain(c, &pieces, &group, rule, nominal));
        }
    }
    out
}
