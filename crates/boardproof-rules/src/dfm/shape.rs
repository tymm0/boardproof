use super::geometry::{Curve, Gap};
use boardproof_ir::{
    DesignGraph, Feature, Pad, PointNm as P, Surface,
    geometry::{Ring, contains, edges, place},
};

pub(super) fn bounds(points: impl IntoIterator<Item = P>, margin: i64) -> Option<[P; 2]> {
    let mut pts = points.into_iter();
    let first = pts.next()?;
    let (mut lo, mut hi) = (first, first);
    for p in pts {
        lo = P::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = P::new(hi.x.max(p.x), hi.y.max(p.y))
    }
    Some([
        P::new(lo.x.saturating_sub(margin), lo.y.saturating_sub(margin)),
        P::new(hi.x.saturating_add(margin), hi.y.saturating_add(margin)),
    ])
}

enum Core<'a> {
    Axis(Curve),
    Rectangle([P; 4]),
    Region(&'a [Ring]),
    Surface(&'a Surface),
}
/// Minkowski sum of a centerline or filled region and a disk.
pub(super) struct Shape<'a> {
    core: Core<'a>,
    pub radius: f64,
}
impl<'a> Shape<'a> {
    pub fn axis(c: Curve, r: f64) -> Self {
        Self {
            core: Core::Axis(c),
            radius: r,
        }
    }
    pub fn region(r: &'a [Ring]) -> Self {
        Self {
            core: Core::Region(r),
            radius: 0.0,
        }
    }
    fn complexity(&self) -> usize {
        match &self.core {
            Core::Axis(_) => 1,
            Core::Rectangle(_) => 4,
            Core::Region(rs) => rs.iter().map(Vec::len).sum(),
            Core::Surface(s) => s.vertex_count(),
        }
    }
    fn contains(&self, p: P) -> bool {
        match &self.core {
            Core::Axis(_) => false,
            Core::Rectangle(r) => {
                let signs = r
                    .iter()
                    .zip(r.iter().cycle().skip(1))
                    .map(|(&a, &b)| boardproof_ir::geometry::orient(a, b, p));
                signs.clone().all(|s| s >= 0) || signs.clone().all(|s| s <= 0)
            }
            Core::Region(r) => contains(r, p),
            Core::Surface(s) => s.contains(p),
        }
    }
    fn contained_seed(&self, other: &Self) -> Option<P> {
        if matches!(other.core, Core::Axis(_)) {
            return None;
        }
        let rings = match &self.core {
            Core::Axis(c) => return other.contains(c.a).then_some(c.a),
            Core::Rectangle(r) => return other.contains(r[0]).then_some(r[0]),
            Core::Region(rs) => *rs,
            Core::Surface(s) => {
                let window = match &other.core {
                    Core::Axis(_) => unreachable!(),
                    Core::Rectangle(r) => bounds(r.iter().copied(), 0)?,
                    Core::Region(rs) => bounds(rs.iter().flatten().copied(), 0)?,
                    Core::Surface(target) => target.search_box(0),
                };
                return s.seed_in_box(window, |p| other.contains(p));
            }
        };
        rings
            .iter()
            .filter_map(|r| r.first().copied())
            .find(|&p| other.contains(p))
    }
    fn visit(&self, search: Option<[P; 2]>, mut f: impl FnMut(Curve)) {
        match &self.core {
            Core::Axis(c) => f(*c),
            Core::Rectangle(r) => {
                for (a, b) in edges(r) {
                    f(Curve::line(a, b))
                }
            }
            Core::Surface(s) if search.is_some() => {
                let [a, b] = search.unwrap();
                for (p, q) in s.edges_in_box(a, b) {
                    f(Curve::line(p, q))
                }
            }
            other => {
                let rs = match other {
                    Core::Region(r) => *r,
                    Core::Surface(s) => &s.region,
                    _ => unreachable!(),
                };
                for (a, b) in rs.iter().flat_map(|r| edges(r)) {
                    f(Curve::line(a, b))
                }
            }
        }
    }
    /// Convex distance-to-boundary for a capsule pad, or nearest boundary of an arbitrary land.
    pub fn ring(&self, axis: Curve, drill_radius: f64) -> f64 {
        if let Core::Axis(c) = self.core {
            return self.radius
                - drill_radius
                - c.point_distance(axis.a).max(c.point_distance(axis.b));
        }
        let mut gap = f64::INFINITY;
        self.visit(None, |edge| gap = gap.min(axis.gap(edge).nm));
        if self.radius > 0.0 {
            // Signed distance inside a convex rounded rectangle is concave along the drill axis.
            let signed = |p| {
                let mut d = f64::INFINITY;
                self.visit(None, |e| d = d.min(e.point_distance(p)));
                if self.contains(p) { d } else { -d }
            };
            return signed(axis.a).min(signed(axis.b)) + self.radius - drill_radius;
        }
        if self.contains(axis.a) && self.contains(axis.b) {
            gap - drill_radius
        } else {
            -drill_radius
        }
    }
    pub fn gap(&self, other: &Self, near: i64) -> Option<Gap> {
        if self.complexity() > other.complexity() {
            return other.gap(self, near).map(Gap::reversed);
        }
        if let Some(at) = self
            .contained_seed(other)
            .or_else(|| other.contained_seed(self))
        {
            return Some(Gap::zero(at));
        }
        let mut best = None::<Gap>;
        self.visit(None, |a| {
            if best.is_some_and(|g| g.nm == 0.0) {
                return;
            }
            let margin = near.saturating_add((self.radius + other.radius).ceil() as i64);
            let search = Some(a.search_box(margin));
            other.visit(search, |b| {
                let gap = a.gap(b).inflate(self.radius, other.radius);
                best = Some(best.map_or(gap, |v| v.smaller(gap)));
            });
        });
        best
    }
}
fn capsule(center: P, angle: f64, size: P) -> (Curve, f64) {
    let (x, y) = ((size.x - size.y).max(0) / 2, (size.y - size.x).max(0) / 2);
    (
        Curve::line(
            place(P::new(-x, -y), center, angle),
            place(P::new(x, y), center, angle),
        ),
        size.x.min(size.y) as f64 / 2.0,
    )
}
pub fn drill(g: &DesignGraph, f: Feature) -> Option<(Curve, f64)> {
    match f {
        Feature::Via(i) => {
            let v = &g.vias[i];
            Some((Curve::line(v.center, v.center), v.drill_nm as f64 / 2.0))
        }
        Feature::Pad(i) => {
            let p = &g.pads[i];
            (p.drill_size_nm.x > 0).then(|| capsule(p.center, p.angle_deg, p.drill_size_nm))
        }
        _ => None,
    }
}
pub(super) fn land<'a>(p: &'a Pad, layer: &str) -> Option<Shape<'a>> {
    let geo = p.geometry_on(layer)?;
    let center = place(geo.offset_nm, p.center, p.angle_deg);
    let size = geo.size_nm;
    match geo.shape.as_str() {
        "circle" => Some(Shape::axis(
            Curve::line(center, center),
            size.x as f64 / 2.0,
        )),
        "oval" => {
            let (c, r) = capsule(center, p.angle_deg, size);
            Some(Shape::axis(c, r))
        }
        "roundrect" if geo.chamfer_corners.is_empty() => {
            let r =
                libm::round(size.x.min(size.y) as f64 * geo.roundrect_ratio.unwrap_or(0.0)) as i64;
            let (x, y) = (size.x / 2 - r, size.y / 2 - r);
            if x <= 0 || y <= 0 {
                let (c, r) = capsule(center, p.angle_deg, size);
                return Some(Shape::axis(c, r));
            }
            Some(Shape {
                core: Core::Rectangle(
                    [P::new(-x, -y), P::new(-x, y), P::new(x, y), P::new(x, -y)]
                        .map(|q| place(q, center, p.angle_deg)),
                ),
                radius: r as f64,
            })
        }
        _ => Some(Shape::region(p.copper_on(layer)?)),
    }
}
pub(super) fn copper<'a>(g: &'a DesignGraph, s: &'a Surface) -> Option<Shape<'a>> {
    Some(match s.feature {
        Feature::Track(i) => {
            let t = &g.tracks[i];
            Shape::axis(
                t.mid.map_or_else(
                    || Curve::line(t.start, t.end),
                    |m| Curve::through(t.start, m, t.end),
                ),
                t.width_nm as f64 / 2.0,
            )
        }
        Feature::Via(i) => {
            let v = &g.vias[i];
            Shape::axis(
                Curve::line(v.center, v.center),
                *v.layer_diameters.get(&s.layer).unwrap_or(&v.diameter_nm) as f64 / 2.0,
            )
        }
        Feature::Pad(i) => return land(&g.pads[i], &s.layer),
        Feature::Graphic(_) | Feature::Island | Feature::Floating => Shape {
            core: Core::Surface(s),
            radius: 0.0,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_slot_spacing_and_ring_are_invariant_under_rigid_motion() {
        for angle in [0.0, 9.0, 36.0, 90.0, 177.0, 256.0] {
            let origin = P::new(-7_000_000, 11_000_000);
            let (axis, r) = capsule(origin, angle, P::new(1_200_000, 400_000));
            let slot = Shape::axis(axis, r);
            let center = place(P::new(900_000, 0), origin, angle);
            let other = Shape::axis(Curve::line(center, center), 200_000.0);
            let a = slot.gap(&other, 300_000).unwrap();
            let b = other.gap(&slot, 300_000).unwrap();
            assert!((a.nm - 100_000.0).abs() < 2.0);
            assert!((b.nm - a.nm).abs() < 1e-6);
            assert_eq!(a.midpoint(), b.midpoint());

            let offset = place(P::new(0, 100_000), origin, angle);
            let (c, radius) = capsule(offset, angle, P::new(1_600_000, 800_000));
            let ring = Shape::axis(c, radius).ring(axis, r);
            assert!((ring - 100_000.0).abs() < 2.0);
        }
    }

    #[test]
    fn arc_clearance_uses_the_swept_interval_and_round_end_caps() {
        let p = P::new;
        let arc = Curve::through(p(1_000_000, 0), p(0, 1_000_000), p(-1_000_000, 0));
        let inside = Shape::axis(arc, 50_000.0);
        for (y, expected) in [(1_200_000, 100_000.0), (-1_200_000, 1_462_049.935)] {
            let q = p(0, y);
            let gap = inside
                .gap(&Shape::axis(Curve::line(q, q), 50_000.0), 2_000_000)
                .unwrap();
            assert!((gap.nm - expected).abs() < 1.0);
        }
    }
}
