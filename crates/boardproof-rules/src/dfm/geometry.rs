//! Closest witnesses on closed segments and swept circular arcs, in board nanometers.
use boardproof_ir::{
    PointNm as P,
    geometry::{distance, orient},
};
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug)]
pub(super) struct V {
    x: f64,
    y: f64,
}
impl From<P> for V {
    fn from(p: P) -> Self {
        Self {
            x: p.x as f64,
            y: p.y as f64,
        }
    }
}
impl V {
    pub fn grid(self) -> P {
        P::new(libm::round(self.x) as i64, libm::round(self.y) as i64)
    }
    fn sub(self, b: Self) -> Self {
        Self {
            x: self.x - b.x,
            y: self.y - b.y,
        }
    }
    fn add(self, b: Self) -> Self {
        Self {
            x: self.x + b.x,
            y: self.y + b.y,
        }
    }
    fn scale(self, k: f64) -> Self {
        Self {
            x: self.x * k,
            y: self.y * k,
        }
    }
    fn dot(self, b: Self) -> f64 {
        self.x * b.x + self.y * b.y
    }
    fn cross(self, b: Self) -> f64 {
        self.x * b.y - self.y * b.x
    }
    fn len(self) -> f64 {
        libm::hypot(self.x, self.y)
    }
    fn normal(self) -> Self {
        Self {
            x: -self.y,
            y: self.x,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Gap {
    pub a: V,
    pub b: V,
    pub nm: f64,
}
impl Gap {
    fn new(a: V, b: V) -> Self {
        Self {
            a,
            b,
            nm: a.sub(b).len(),
        }
    }
    pub fn zero(p: P) -> Self {
        Self::new(p.into(), p.into())
    }
    pub fn midpoint(self) -> P {
        self.a.add(self.b.sub(self.a).scale(0.5)).grid()
    }
    pub fn reversed(self) -> Self {
        Self {
            a: self.b,
            b: self.a,
            ..self
        }
    }
    pub fn smaller(self, other: Self) -> Self {
        if other.nm < self.nm { other } else { self }
    }
    pub fn inflate(self, ra: f64, rb: f64) -> Self {
        if self.nm <= ra + rb {
            let at = self.a.add(self.b.sub(self.a).scale(if ra + rb > 0.0 {
                ra / (ra + rb)
            } else {
                0.0
            }));
            return Self::new(at, at);
        }
        let dir = self.b.sub(self.a).scale(1.0 / self.nm);
        Self {
            a: self.a.add(dir.scale(ra)),
            b: self.b.sub(dir.scale(rb)),
            nm: self.nm - ra - rb,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Curve {
    pub a: P,
    pub b: P,
    arc: Option<Arc>,
}
#[derive(Clone, Copy, Debug)]
struct Arc {
    center: V,
    r: f64,
    start: f64,
    sweep: f64,
    sign: f64,
}
impl Arc {
    fn includes(self, p: V) -> bool {
        let v = p.sub(self.center);
        ((libm::atan2(v.y, v.x) - self.start) * self.sign).rem_euclid(TAU) <= self.sweep + 1e-12
    }
}
impl Curve {
    pub fn search_box(self, margin: i64) -> [P; 2] {
        let mut points = [self.a, self.b, self.a, self.a, self.a, self.a];
        if let Some(arc) = self.arc {
            for (slot, (x, y)) in
                points[2..]
                    .iter_mut()
                    .zip([(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)])
            {
                let p = arc.center.add(V { x, y }.scale(arc.r));
                if arc.includes(p) {
                    *slot = p.grid()
                }
            }
        }
        super::shape::bounds(points, margin.saturating_add(1)).unwrap()
    }
    pub fn line(a: P, b: P) -> Self {
        Self { a, b, arc: None }
    }
    pub fn through(a: P, m: P, b: P) -> Self {
        let cross = orient(a, m, b) as f64;
        if cross == 0.0 {
            return Self::line(a, b);
        }
        let (u, v) = (V::from(m).sub(a.into()), V::from(b).sub(a.into()));
        let off = V {
            x: (u.dot(u) * v.y - v.dot(v) * u.y) / (2.0 * cross),
            y: (v.dot(v) * u.x - u.dot(u) * v.x) / (2.0 * cross),
        };
        let center = V::from(a).add(off);
        let start = libm::atan2(-off.y, -off.x);
        let end = V::from(b).sub(center);
        let sign = cross.signum();
        let sweep = ((libm::atan2(end.y, end.x) - start) * sign).rem_euclid(TAU);
        Self {
            a,
            b,
            arc: Some(Arc {
                center,
                r: off.len(),
                start,
                sign,
                sweep,
            }),
        }
    }
    fn nearest(self, p: V) -> Gap {
        let a = V::from(self.a);
        let b = V::from(self.b);
        if let Some(arc) = self.arc {
            let d = p.sub(arc.center);
            if d.len() > 0.0 && arc.includes(p) {
                return Gap::new(p, arc.center.add(d.scale(arc.r / d.len())));
            }
            return Gap::new(p, a).smaller(Gap::new(p, b));
        }
        let d = b.sub(a);
        let t = if self.a == self.b {
            0.0
        } else {
            (p.sub(a).dot(d) / d.dot(d)).clamp(0.0, 1.0)
        };
        Gap::new(p, a.add(d.scale(t)))
    }
    pub fn point_distance(self, p: P) -> f64 {
        self.nearest(p.into()).nm
    }
    /// A minimum occurs at an endpoint, an intersection, or a common normal.
    /// For two circles the common normals lie on their line of centers.
    /// Keep only candidates that lie on both finite, directed sweeps.
    pub fn gap(self, other: Self) -> Gap {
        let mut best = other
            .nearest(self.a.into())
            .smaller(other.nearest(self.b.into()))
            .smaller(self.nearest(other.a.into()).reversed())
            .smaller(self.nearest(other.b.into()).reversed());
        let a = V::from(self.a);
        let b = V::from(other.a);
        match (self.arc, other.arc) {
            (None, None) => {
                let u = V::from(self.b).sub(a);
                let v = V::from(other.b).sub(b);
                let cross = u.cross(v);
                if cross != 0.0 {
                    let d = b.sub(a);
                    let (t, s) = (d.cross(v) / cross, d.cross(u) / cross);
                    if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&s) {
                        let p = a.add(u.scale(t));
                        return Gap::new(p, p);
                    }
                }
            }
            (Some(_), None) => return other.gap(self).reversed(),
            (None, Some(arc)) => {
                let length = distance(self.a, self.b);
                if length > 0.0 {
                    let u = V::from(self.b).sub(a).scale(1.0 / length);
                    let t = arc.center.sub(a).dot(u);
                    let foot = a.add(u.scale(t));
                    let h = foot.sub(arc.center).len();
                    if h <= arc.r {
                        let dt = libm::sqrt((arc.r - h) * (arc.r + h));
                        for s in [t - dt, t + dt] {
                            let p = a.add(u.scale(s));
                            if (0.0..=length).contains(&s) && arc.includes(p) {
                                return Gap::new(p, p);
                            }
                        }
                    }
                    for sign in [-1.0, 1.0] {
                        let p = arc.center.add(u.normal().scale(sign * arc.r));
                        if arc.includes(p) {
                            best = best.smaller(self.nearest(p).reversed())
                        }
                    }
                }
            }
            (Some(c), Some(d)) => {
                let delta = d.center.sub(c.center);
                let len = delta.len();
                if len > 0.0 {
                    let u = delta.scale(1.0 / len);
                    if len <= c.r + d.r && len >= (c.r - d.r).abs() {
                        let t = (len + (c.r - d.r) * (c.r + d.r) / len) * 0.5;
                        let h = libm::sqrt(((c.r - t) * (c.r + t)).max(0.0));
                        for sign in [-1.0, 1.0] {
                            let p = c.center.add(u.scale(t)).add(u.normal().scale(sign * h));
                            if c.includes(p) && d.includes(p) {
                                return Gap::new(p, p);
                            }
                        }
                    }
                    for sign in [-1.0, 1.0] {
                        let p = c.center.add(u.scale(sign * c.r));
                        if c.includes(p) {
                            best = best.smaller(other.nearest(p))
                        }
                    }
                }
            }
        }
        best
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distances_are_symmetric_for_rotated_and_intersecting_primitives() {
        use boardproof_ir::geometry::place;
        let p = P::new;
        for turn in [0.0, 19.0, 60.0, 145.0, 277.0] {
            let point = |x, y| place(p(x, y), p(0, 0), turn);
            let a = Curve::through(point(1000000, 0), point(0, 1000000), point(-1000000, 0));
            for b in [
                Curve::line(p(0, 0), p(0, 0)),
                Curve::line(p(0, 1500000), p(1500000, 0)),
                Curve::through(p(0, 0), p(1000000, 1000000), p(2000000, 0)),
            ] {
                assert!((a.gap(b).nm - b.gap(a).nm).abs() < 0.001);
            }
            assert!((a.point_distance(p(0, 0)) - 1000000.0).abs() < 2.0);
        }
    }
}
