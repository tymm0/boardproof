use crate::{MAX_ARC_CHORD_ERR_NM, PointNm as P};
use i_overlay::core::{
    fill_rule::FillRule,
    overlay::{Overlay, ShapeType},
    overlay_rule::OverlayRule,
};
use i_overlay::i_float::int::point::IntPoint;
use std::f64::consts::{PI, TAU};

pub type Ring = Vec<P>;
/// Chord tolerance used when reading saved copper boundaries.
pub const BOUNDARY_ERROR_NM: i64 = 50;
/// Rings of a filled area (exterior and hole rings have opposite winding).
pub type Region = Vec<Ring>;

#[derive(Clone, Copy)]
pub enum Boolean {
    Normalize,
    Union,
    Difference,
    Intersection,
}

/// Work on a translated 1 nm grid. Check the pinned backend's coordinate
/// range before narrowing; retain the original board origin in the result.
pub fn boolean(a: &[Ring], b: &[Ring], op: Boolean) -> Result<Vec<Region>, &'static str> {
    let points = a.iter().chain(b).flatten();
    let Some(origin) = points
        .clone()
        .copied()
        .reduce(|p, q| P::new(p.x.min(q.x), p.y.min(q.y)))
    else {
        return Ok(vec![]);
    };
    let mut overlay = Overlay::new(a.iter().chain(b).map(Vec::len).sum());
    for (rings, side) in [(a, ShapeType::Subject), (b, ShapeType::Clip)] {
        for ring in rings {
            let local = ring
                .iter()
                .map(|p| {
                    let x = i32::try_from(i128::from(p.x) - i128::from(origin.x)).ok()?;
                    let y = i32::try_from(i128::from(p.y) - i128::from(origin.y)).ok()?;
                    Some(IntPoint::new(x, y))
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("polygon extent exceeds integer clipping range")?;
            overlay.add_contour(&local, side);
        }
    }
    let (operation, fill) = match op {
        Boolean::Normalize => (OverlayRule::Subject, FillRule::EvenOdd),
        Boolean::Union => (OverlayRule::Union, FillRule::NonZero),
        Boolean::Difference => (OverlayRule::Difference, FillRule::NonZero),
        Boolean::Intersection => (OverlayRule::Intersect, FillRule::NonZero),
    };
    Ok(overlay
        .overlay(operation, fill)
        .into_iter()
        .map(|shape| {
            shape
                .into_iter()
                .map(|ring| {
                    ring.into_iter()
                        .map(|p| P::new(origin.x + i64::from(p.x), origin.y + i64::from(p.y)))
                        .collect()
                })
                .collect()
        })
        .collect())
}

pub fn union(rings: &[Ring]) -> Result<Region, &'static str> {
    Ok(boolean(rings, &[], Boolean::Union)?
        .into_iter()
        .flatten()
        .collect())
}

pub fn distance(a: P, b: P) -> f64 {
    libm::hypot(b.x as f64 - a.x as f64, b.y as f64 - a.y as f64)
}
/// The inscribed angle at B determines the length of the circular arc
/// A–B–C, including major arcs. Degenerate triples follow the saved polyline.
pub fn arc_length(a: P, b: P, c: P) -> f64 {
    if a == c {
        return PI
            * libm::hypot(
                (i128::from(b.x) - i128::from(a.x)) as f64,
                (i128::from(b.y) - i128::from(a.y)) as f64,
            );
    }
    let cross = (orient(a, b, c) as f64).abs();
    if cross == 0.0 {
        return distance(a, b) + distance(b, c);
    }
    let dot = (a.x - b.x) as f64 * (c.x - b.x) as f64 + (a.y - b.y) as f64 * (c.y - b.y) as f64;
    let diameter = distance(a, b) * distance(b, c) * distance(a, c) / cross;
    diameter * libm::atan2(cross, -dot)
}

pub fn interpolate(a: P, b: P, t: f64) -> P {
    P::new(
        libm::round(a.x as f64 + (b.x as f64 - a.x as f64) * t) as i64,
        libm::round(a.y as f64 + (b.y as f64 - a.y as f64) * t) as i64,
    )
}

/// Saved footprint coordinates use KiCad's clockwise screen-space rotation.
pub fn place(p: P, origin: P, degrees: f64) -> P {
    let (s, c) = libm::sincos(degrees.to_radians());
    P::new(
        origin
            .x
            .saturating_add(libm::round(c * p.x as f64 + s * p.y as f64) as i64),
        origin
            .y
            .saturating_add(libm::round(c * p.y as f64 - s * p.x as f64) as i64),
    )
}

fn circular_points_with_error(
    cx: f64,
    cy: f64,
    r: f64,
    start: f64,
    sweep: f64,
    error_nm: i64,
) -> Ring {
    // Leave one nm for rounding both coordinates. atan/sqrt is stable for
    // shallow arcs where subtracting the sagitta from the radius loses bits.
    let h = (error_nm.clamp(2, MAX_ARC_CHORD_ERR_NM) - 1) as f64;
    let step = (4.0 * libm::asin(libm::sqrt((h / (2.0 * r)).min(1.0)))).min(PI / 4.0);
    let count = (libm::ceil(sweep.abs() / step) as usize).max(1);
    (0..=count)
        .map(|i| {
            let (s, c) = libm::sincos(start + sweep * (i as f64 / count as f64));
            P::new(
                libm::round(cx + r * c) as i64,
                libm::round(cy + r * s) as i64,
            )
        })
        .collect()
}

pub fn circle(center: P, r: f64) -> Ring {
    circle_with_error(center, r, MAX_ARC_CHORD_ERR_NM)
}

pub fn circle_with_error(center: P, r: f64, error_nm: i64) -> Ring {
    if r <= 0.0 {
        return vec![];
    }
    let mut ring =
        circular_points_with_error(center.x as f64, center.y as f64, r, 0.0, -TAU, error_nm);
    ring.pop();
    ring
}

/// Circumcircle of the three ordered points, split at the exact saved midpoint.
pub fn arc(start: P, mid: P, end: P) -> Result<Ring, &'static str> {
    arc_with_error(start, mid, end, MAX_ARC_CHORD_ERR_NM)
}

pub fn arc_with_error(start: P, mid: P, end: P, error_nm: i64) -> Result<Ring, &'static str> {
    if !(2..=MAX_ARC_CHORD_ERR_NM).contains(&error_nm) {
        return Err("arc tolerance outside supported range");
    }
    for (a, b) in [(start, mid), (start, end), (mid, end)] {
        if a.x.abs_diff(b.x) > i32::MAX as u64 || a.y.abs_diff(b.y) > i32::MAX as u64 {
            return Err("arc extent exceeds integer clipping range");
        }
    }
    let (ax, ay) = ((mid.x - start.x) as f64, (mid.y - start.y) as f64);
    if start == end && start != mid {
        let diameter = libm::hypot(ax, ay);
        if diameter > i32::MAX as f64 {
            return Err("arc extent exceeds integer clipping range");
        }
        let angle = libm::atan2(-ay, -ax);
        let mut out = vec![start];
        for (from, endpoint) in [(angle, mid), (angle + PI, end)] {
            let half =
                circular_points_with_error(ax / 2., ay / 2., diameter / 2., from, PI, error_nm);
            for p in &half[1..half.len() - 1] {
                out.push(P::new(
                    start.x.checked_add(p.x).ok_or("arc coordinate overflow")?,
                    start.y.checked_add(p.y).ok_or("arc coordinate overflow")?,
                ));
            }
            out.push(endpoint);
        }
        out.dedup();
        return Ok(out);
    }
    let (bx, by) = (end.x as f64 - start.x as f64, end.y as f64 - start.y as f64);
    let cross = orient(start, mid, end) as f64;
    if cross == 0.0 {
        let mut line = vec![start, mid, end];
        line.dedup();
        return Ok(line);
    }
    let (aa, bb) = (ax * ax + ay * ay, bx * bx + by * by);
    let (x, y) = (
        (aa * by - bb * ay) / (2.0 * cross),
        (ax * bb - bx * aa) / (2.0 * cross),
    );
    let radius = libm::hypot(x, y);
    let angles = [
        libm::atan2(-y, -x),
        libm::atan2(ay - y, ax - x),
        libm::atan2(by - y, bx - x),
    ];
    let mut out = vec![start];
    for (pair, endpoint) in angles.windows(2).zip([mid, end]) {
        let sweep = if cross > 0.0 {
            (pair[1] - pair[0]).rem_euclid(TAU)
        } else {
            -(pair[0] - pair[1]).rem_euclid(TAU)
        };
        let height = 2.0 * radius * libm::sin(sweep * 0.25).powi(2);
        if height > i32::MAX as f64 {
            return Err("arc extent exceeds integer clipping range");
        }
        if height <= (error_nm - 1) as f64 {
            out.push(endpoint);
            continue;
        }
        let curve = circular_points_with_error(
            start.x as f64 + x,
            start.y as f64 + y,
            radius,
            pair[0],
            sweep,
            error_nm,
        );
        out.extend(curve.into_iter().skip(1));
        *out.last_mut().unwrap() = endpoint;
    }
    out.dedup();
    Ok(out)
}

pub fn capsule(a: P, b: P, r: f64) -> Ring {
    capsule_with_error(a, b, r, MAX_ARC_CHORD_ERR_NM)
}
fn capsule_with_error(a: P, b: P, r: f64, error_nm: i64) -> Ring {
    if a == b {
        return circle_with_error(a, r, error_nm);
    }
    let angle = libm::atan2(b.y as f64 - a.y as f64, b.x as f64 - a.x as f64);
    let mut ring =
        circular_points_with_error(a.x as f64, a.y as f64, r, angle - PI / 2.0, -PI, error_nm);
    ring.extend(circular_points_with_error(
        b.x as f64,
        b.y as f64,
        r,
        angle + PI / 2.0,
        -PI,
        error_nm,
    ));
    ring
}

pub fn stroke(path: &[P], width: i64) -> Result<Region, &'static str> {
    stroke_with_error(path, width, MAX_ARC_CHORD_ERR_NM)
}
pub fn stroke_with_error(path: &[P], width: i64, error_nm: i64) -> Result<Region, &'static str> {
    if !(0..=i64::from(i32::MAX)).contains(&width) {
        return Err("stroke width exceeds integer clipping range");
    }
    let parts: Region = path
        .windows(2)
        .map(|p| capsule_with_error(p[0], p[1], width as f64 / 2.0, error_nm))
        .collect();
    union(&parts)
}

pub fn edges(ring: &[P]) -> impl Iterator<Item = (P, P)> + '_ {
    ring.iter()
        .copied()
        .zip(ring.iter().copied().cycle().skip(1))
}

pub fn orient(a: P, b: P, c: P) -> i128 {
    (i128::from(b.x) - i128::from(a.x)) * (i128::from(c.y) - i128::from(a.y))
        - (i128::from(b.y) - i128::from(a.y)) * (i128::from(c.x) - i128::from(a.x))
}
fn on_segment(a: P, b: P, p: P) -> bool {
    orient(a, b, p) == 0
        && (a.x.min(b.x)..=a.x.max(b.x)).contains(&p.x)
        && (a.y.min(b.y)..=a.y.max(b.y)).contains(&p.y)
}

pub fn contains(region: &[Ring], p: P) -> bool {
    contains_edges(p, region.iter().flat_map(|r| edges(r)))
}
pub(crate) fn contains_edges(p: P, edges: impl Iterator<Item = (P, P)>) -> bool {
    let mut inside = false;
    for (a, b) in edges {
        if on_segment(a, b, p) {
            return true;
        }
        if (a.y > p.y) != (b.y > p.y) && (orient(a, b, p) > 0) == (b.y > a.y) {
            inside = !inside;
        }
    }
    inside
}

/// Closed segments intersect, including a shared endpoint or collinear overlap.
pub fn segments_touch(p: P, q: P, s: P, t: P) -> bool {
    let [a, b, c, d] = [
        orient(p, q, s),
        orient(p, q, t),
        orient(s, t, p),
        orient(s, t, q),
    ];
    (a.signum() * b.signum() < 0 && c.signum() * d.signum() < 0)
        || (a == 0 && on_segment(p, q, s))
        || (b == 0 && on_segment(p, q, t))
        || (c == 0 && on_segment(s, t, p))
        || (d == 0 && on_segment(s, t, q))
}

/// Intersections on the nanometer grid. Collinear overlap contributes both ends.
pub(crate) fn segment_contacts(a: P, b: P, c: P, d: P, out: &mut Vec<P>) {
    if !segments_touch(a, b, c, d) {
        return;
    }
    let before = out.len();
    for p in [a, b, c, d] {
        if on_segment(a, b, p) && on_segment(c, d, p) {
            out.push(p);
        }
    }
    if out.len() != before {
        return;
    }
    let u = orient(c, d, a);
    let divisor = u - orient(c, d, b);
    let coordinate = |start: i64, end: i64| {
        let n = (i128::from(end) - i128::from(start)) * u * divisor.signum();
        let denominator = divisor.abs();
        (i128::from(start) + (n + denominator / 2).div_euclid(denominator)) as i64
    };
    out.push(P::new(coordinate(a.x, b.x), coordinate(a.y, b.y)));
}

/// Clip an infinite directed line by even-odd parity, then intersect the
/// result with the finite chord. The half-open vertex rule counts a tangent
/// twice and a crossing once. Boundary runs count as covered.
pub fn intervals(a: P, b: P, region: &[Ring]) -> Vec<(f64, f64)> {
    clip_edges(a, b, region.iter().flat_map(|r| edges(r)))
}
pub(crate) fn clip_edges(a: P, b: P, edges: impl Iterator<Item = (P, P)>) -> Vec<(f64, f64)> {
    if a == b {
        return vec![];
    }
    let mut crossings = vec![];
    let mut ranges = vec![];
    let along = |p: P| {
        if a.x != b.x {
            (p.x as f64 - a.x as f64) / (b.x as f64 - a.x as f64)
        } else {
            (p.y as f64 - a.y as f64) / (b.y as f64 - a.y as f64)
        }
    };
    for (c, d) in edges {
        let w = orient(a, b, c);
        let z = orient(a, b, d);
        if w == 0 && z == 0 {
            let (lo, hi) = (along(c), along(d));
            ranges.push((lo.min(hi), lo.max(hi)));
        } else if (w > 0) != (z > 0) {
            let u = orient(c, d, a);
            let v = orient(c, d, b);
            crossings.push(u as f64 / (u - v) as f64);
        }
    }
    crossings.sort_by(f64::total_cmp);
    ranges.extend(crossings.chunks_exact(2).map(|p| (p[0], p[1])));
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged = Vec::<(f64, f64)>::new();
    for (lo, hi) in ranges {
        let (lo, hi) = (lo.max(0.), hi.min(1.));
        if lo >= hi {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if last.1 >= lo {
                last.1 = last.1.max(hi);
                continue;
            }
        }
        merged.push((lo, hi));
    }
    merged
}

/// Cubic Bézier subdivision with a second-derivative bound and integer endpoints.
pub fn bezier_with_error(points: &[P; 4], error_nm: i64) -> Result<Ring, &'static str> {
    if !(4..=MAX_ARC_CHORD_ERR_NM).contains(&error_nm) {
        return Err("Bezier tolerance outside supported range");
    }
    if points.iter().any(|p| {
        p.x.abs_diff(points[0].x) > i32::MAX as u64 || p.y.abs_diff(points[0].y) > i32::MAX as u64
    }) {
        return Err("curve exceeds integer clipping range");
    }
    // The second derivative bound controls the chord interpolation error,
    // including curves whose control points straddle the chord.
    let curvature = points
        .windows(3)
        .map(|p| {
            libm::hypot(
                p[0].x as f64 - 2.0 * p[1].x as f64 + p[2].x as f64,
                p[0].y as f64 - 2.0 * p[1].y as f64 + p[2].y as f64,
            )
        })
        .fold(0.0, f64::max)
        * 6.0;
    let count = (libm::ceil(libm::sqrt(curvature / (8.0 * (error_nm - 3) as f64))) as usize).max(1);
    Ok((0..=count)
        .map(|i| {
            let t = i as f64 / count as f64;
            let a = interpolate(points[0], points[1], t);
            let b = interpolate(points[1], points[2], t);
            let c = interpolate(points[2], points[3], t);
            interpolate(interpolate(a, b, t), interpolate(b, c, t), t)
        })
        .collect())
}
