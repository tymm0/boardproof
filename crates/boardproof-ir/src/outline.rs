use crate::{BoardOutline, geometry::*};
use rstar::{AABB, RTree, primitives::GeomWithData};

pub const ENDPOINT_SNAP_TOLERANCE_NM: i64 = 10_000;
impl BoardOutline {
    /// Preserve defects in the saved edges before stitching or even-odd normalization.
    pub fn inspect_edges(&mut self) {
        let segments = self
            .loops
            .iter()
            .flat_map(|r| edges(r))
            .chain(
                self.open_edges
                    .iter()
                    .flat_map(|r| r.windows(2).map(|w| (w[0], w[1]))),
            )
            .collect::<Vec<_>>();
        let envelopes = segments
            .iter()
            .enumerate()
            .map(|(i, &(a, b))| {
                GeomWithData::new(
                    rstar::primitives::Line::new(
                        [a.x as f64, a.y as f64],
                        [b.x as f64, b.y as f64],
                    ),
                    i,
                )
            })
            .collect();
        let tree = RTree::bulk_load(envelopes);
        for (i, &(a, b)) in segments.iter().enumerate() {
            let bounds = AABB::from_corners([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]);
            for item in tree
                .locate_in_envelope_intersecting(&bounds)
                .filter(|e| e.data < i)
            {
                let (c, d) = segments[item.data];
                let overlap_start = a.min(b).max(c.min(d));
                let overlap_end = a.max(b).min(c.max(d));
                if orient(a, b, c) == 0 && orient(a, b, d) == 0 && overlap_start < overlap_end {
                    self.duplicate_edges.push((overlap_start, overlap_end));
                } else if ![a, b].iter().any(|p| *p == c || *p == d) && segments_touch(a, b, c, d) {
                    self.intersections.push(((a, b), (c, d)));
                }
            }
        }
        self.duplicate_edges.sort_unstable();
        self.duplicate_edges.dedup();
        self.intersections.sort_unstable();
    }
}
