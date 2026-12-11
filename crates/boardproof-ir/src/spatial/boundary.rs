use super::{OutlineEdge, envelope};
use crate::{PointNm as P, geometry::*};
use rstar::{
    AABB, RTree, SelectionFunction,
    primitives::{GeomWithData, Line},
};

/// Index detailed pours once. Tiny primitives are cheaper to scan directly.
#[derive(Debug, Clone)]
pub(super) struct Boundary {
    edges: RTree<OutlineEdge>,
    seeds: RTree<GeomWithData<[f64; 2], P>>,
}

struct CrossLine(P, P);
impl SelectionFunction<OutlineEdge> for CrossLine {
    fn should_unpack_parent(&self, bounds: &AABB<[f64; 2]>) -> bool {
        let [x, y] = bounds.lower();
        let [xx, yy] = bounds.upper();
        let mut negative = false;
        let mut positive = false;
        for p in [
            P::new(x as i64, y as i64),
            P::new(x as i64, yy as i64),
            P::new(xx as i64, y as i64),
            P::new(xx as i64, yy as i64),
        ] {
            let d = orient(self.0, self.1, p);
            negative |= d <= 0;
            positive |= d >= 0;
        }
        negative && positive
    }
}
impl Boundary {
    pub fn build(region: &[Ring]) -> Option<Self> {
        if region.iter().map(Vec::len).sum::<usize>() < 64 {
            return None;
        }
        let edges_tree = RTree::bulk_load(
            region
                .iter()
                .flat_map(|r| edges(r))
                .map(|(a, b)| {
                    OutlineEdge::new(
                        Line::new([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]),
                        (a, b),
                    )
                })
                .collect(),
        );
        let seeds = RTree::bulk_load(
            region
                .iter()
                .filter_map(|r| r.first())
                .map(|&p| GeomWithData::new([p.x as f64, p.y as f64], p))
                .collect(),
        );
        Some(Self {
            edges: edges_tree,
            seeds,
        })
    }
    pub fn edges_in_box(&self, bounds: &AABB<[f64; 2]>) -> Vec<(P, P)> {
        self.edges
            .locate_in_envelope_intersecting(bounds)
            .map(|e| e.data)
            .collect()
    }
    pub fn seeds_in(&self, bounds: &AABB<[f64; 2]>) -> impl Iterator<Item = P> {
        self.seeds.locate_in_envelope(bounds).map(|seed| seed.data)
    }
    pub fn contains(&self, p: P) -> bool {
        let ray = AABB::from_corners([p.x as f64, p.y as f64], [f64::MAX, p.y as f64]);
        contains_edges(
            p,
            self.edges
                .locate_in_envelope_intersecting(&ray)
                .map(|e| e.data),
        )
    }
    pub fn intersects_box(&self, region: &[Ring]) -> bool {
        envelope(region.iter().flatten().copied()).is_some_and(|b| {
            self.edges
                .locate_in_envelope_intersecting(&b)
                .next()
                .is_some()
        })
    }
    /// Disjoint rings cannot overlap unless one encloses a vertex of the
    /// other. Check containment in both directions, then exact edge contact.
    pub fn touches_probe(&self, probe: &super::Surface) -> bool {
        probe
            .region
            .iter()
            .filter_map(|r| r.first())
            .any(|&p| self.contains(p))
            || self.seeds_in(&probe.bounds).any(|p| probe.contains(p))
            || probe
                .region
                .iter()
                .flat_map(|r| edges(r))
                .any(|(a, b)| self.touches_edge(a, b))
    }
    pub fn touches_edge(&self, a: P, b: P) -> bool {
        let search = AABB::from_corners([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]);
        self.edges
            .locate_in_envelope_intersecting(&search)
            .any(|e| segments_touch(a, b, e.data.0, e.data.1))
    }
    pub fn intervals(&self, a: P, b: P) -> Vec<(f64, f64)> {
        clip_edges(
            a,
            b,
            self.edges
                .locate_with_selection_function(CrossLine(a, b))
                .map(|e| e.data),
        )
    }
}
