use crate::{DesignGraph, FillState, PointNm, geometry::*};
use rstar::primitives::{GeomWithData, Line};
use rstar::{AABB, RTree, RTreeObject};
use std::collections::BTreeMap;
mod physical;
pub use physical::{CopperEdge, CopperGraph, CopperNode};
mod boundary;
mod ties;
use boundary::Boundary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    Pad(usize),
    Via(usize),
    Track(usize),
    Graphic(usize),
    Island,
    Floating,
    Slot,
    Hole,
}
#[derive(Debug, Clone)]
pub struct Surface {
    pub feature: Feature,
    pub layer: String,
    pub net: Option<String>,
    pub region: Region,
    boundary: Option<Boundary>,
}
impl Surface {
    fn contains(&self, p: PointNm) -> bool {
        self.boundary
            .as_ref()
            .map_or_else(|| contains(&self.region, p), |b| b.contains(p))
    }
    pub fn intervals(&self, a: PointNm, b: PointNm) -> Vec<(f64, f64)> {
        self.boundary.as_ref().map_or_else(
            || intervals(a, b, &self.region),
            |index| index.intervals(a, b),
        )
    }
    pub fn touches(&self, other: &Self) -> bool {
        if self
            .region
            .iter()
            .filter_map(|r| r.first())
            .any(|&p| other.contains(p))
            || other
                .region
                .iter()
                .filter_map(|r| r.first())
                .any(|&p| self.contains(p))
        {
            return true;
        }
        let (probe, target) = if other.boundary.is_some() {
            (self, other)
        } else {
            (other, self)
        };
        probe.region.iter().flat_map(|r| edges(r)).any(|(a, b)| {
            target.boundary.as_ref().map_or_else(
                || {
                    target
                        .region
                        .iter()
                        .flat_map(|r| edges(r))
                        .any(|(c, d)| segments_touch(a, b, c, d))
                },
                |index| index.touches_edge(a, b),
            )
        })
    }
}

#[derive(Debug, Clone)]
struct Entry {
    bounds: AABB<[f64; 2]>,
    index: usize,
}
impl RTreeObject for Entry {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        self.bounds
    }
}
fn envelope(mut points: impl Iterator<Item = PointNm>) -> Option<AABB<[f64; 2]>> {
    let p = points.next()?;
    let (mut min, mut max) = (p, p);
    for q in points {
        min = PointNm::new(min.x.min(q.x), min.y.min(q.y));
        max = PointNm::new(max.x.max(q.x), max.y.max(q.y));
    }
    Some(AABB::from_corners(
        [min.x as f64, min.y as f64],
        [max.x as f64, max.y as f64],
    ))
}

type OutlineEdge = GeomWithData<Line<[f64; 2]>, (PointNm, PointNm)>;
#[derive(Debug, Clone, Default)]
pub struct SpatialIndex {
    pub surfaces: Vec<Surface>,
    layers: BTreeMap<String, RTree<Entry>>,
    pub centerlines: Vec<Ring>,
    pub zone_states: Vec<FillState>,
    pub verified_ties: Vec<Vec<usize>>,
    outline: RTree<OutlineEdge>,
    drills: RTree<Entry>,
    pub drill_features: Vec<Feature>,
    pub physical_nets: BTreeMap<String, CopperGraph>,
}

impl SpatialIndex {
    pub fn drills_in_box(&self, a: PointNm, b: PointNm) -> Vec<Feature> {
        let bounds = AABB::from_corners([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]);
        let mut found = self
            .drills
            .locate_in_envelope_intersecting(&bounds)
            .map(|e| self.drill_features[e.index])
            .collect::<Vec<_>>();
        found.sort_unstable();
        found
    }
    fn drill(&mut self, feature: Feature, shape: &Region) {
        if let Some(bounds) = envelope(shape.iter().flatten().copied()) {
            self.drills.insert(Entry {
                bounds,
                index: self.drill_features.len(),
            });
            self.drill_features.push(feature);
        }
    }
    /// Board perimeter and cutout edges intersecting a search envelope.
    pub fn outline_edges(&self, a: PointNm, b: PointNm) -> Vec<(PointNm, PointNm)> {
        let bounds = AABB::from_corners([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]);
        let mut found = self
            .outline
            .locate_in_envelope_intersecting(&bounds)
            .map(|e| e.data)
            .collect::<Vec<_>>();
        found.sort_unstable();
        found
    }
    pub fn update_zone_metadata(&self, g: &mut DesignGraph) {
        g.metadata.unfilled_zones.clear();
        g.metadata.stale_zones.clear();
        g.metadata.zone_fill_states.clear();
        g.metadata.zone_fills_cached_unverified = false;
        for (zone, &state) in g.zones.iter_mut().zip(&self.zone_states) {
            zone.state = state;
            g.metadata
                .zone_fill_states
                .entry(zone.id.clone())
                .or_default()
                .insert(zone.layer.clone(), state);
            let id = format!("{} ({})", zone.id, zone.layer);
            match state {
                FillState::Unfilled => g.metadata.unfilled_zones.push(id),
                FillState::StaleFillDetected => g.metadata.stale_zones.push(id),
                _ => {}
            }
            g.metadata.zone_fills_cached_unverified |= !zone.polygons.is_empty();
        }
        g.metadata.unfilled_zones.sort();
        g.metadata.stale_zones.sort();
    }
    fn insert(&mut self, feature: Feature, layer: &str, net: Option<&str>, region: Region) {
        if let Some(bounds) = envelope(region.iter().flatten().copied()) {
            let index = self.surfaces.len();
            self.layers
                .entry(layer.into())
                .or_default()
                .insert(Entry { bounds, index });
            self.surfaces.push(Surface {
                boundary: Boundary::build(&region),
                feature,
                layer: layer.into(),
                net: net.map(str::to_owned),
                region,
            });
        }
    }

    pub fn query(&self, layer: &str, points: impl Iterator<Item = PointNm>) -> Vec<usize> {
        let Some(tree) = self.layers.get(layer) else {
            return vec![];
        };
        let Some(bounds) = envelope(points) else {
            return vec![];
        };
        let mut ids: Vec<_> = tree
            .locate_in_envelope_intersecting(&bounds)
            .map(|e| e.index)
            .collect();
        ids.sort_unstable();
        ids
    }

    pub fn build(graph: &DesignGraph) -> Result<Self, &'static str> {
        let mut index = Self::default();
        let boundaries = graph
            .board_outline
            .loops
            .iter()
            .flat_map(|r| edges(r))
            .chain(
                graph
                    .board_outline
                    .open_edges
                    .iter()
                    .flat_map(|r| r.windows(2).map(|pair| (pair[0], pair[1]))),
            );
        index.outline = RTree::bulk_load(
            boundaries
                .map(|(a, b)| {
                    rstar::primitives::GeomWithData::new(
                        rstar::primitives::Line::new(
                            [a.x as f64, a.y as f64],
                            [b.x as f64, b.y as f64],
                        ),
                        (a, b),
                    )
                })
                .collect(),
        );
        for (i, t) in graph.tracks.iter().enumerate() {
            let path = match t.mid {
                Some(m) => arc(t.start, m, t.end)?,
                None => vec![t.start, t.end],
            };
            index.insert(
                Feature::Track(i),
                &t.layer,
                t.net.as_deref(),
                stroke(&path, t.width_nm)?,
            );
            index.centerlines.push(path);
        }
        for (i, p) in graph.pads.iter().enumerate() {
            index.drill(Feature::Pad(i), &p.hole);
            for layer in &p.layers {
                let rings = p.layer_copper.get(layer).unwrap_or(&p.copper);
                let copper = boolean(rings, &p.hole, Boolean::Difference)?
                    .into_iter()
                    .flatten()
                    .collect();
                index.insert(Feature::Pad(i), layer, p.net.as_deref(), copper);
            }
            for layer in graph.stackup.copper.keys() {
                index.insert(Feature::Hole, layer, None, p.hole.clone());
            }
        }
        for (i, g) in graph.copper_graphics.iter().enumerate() {
            index.insert(
                Feature::Graphic(i),
                &g.layer,
                g.net.as_deref(),
                g.copper.clone(),
            );
        }
        for (i, v) in graph.vias.iter().enumerate() {
            let hole = vec![circle(v.center, v.drill_nm as f64 / 2.0)];
            index.drill(Feature::Via(i), &hole);
            for layer in &v.layers {
                let dia = v
                    .layer_diameters
                    .get(layer)
                    .copied()
                    .unwrap_or(v.diameter_nm);
                let annulus: Region = if dia <= v.drill_nm {
                    vec![]
                } else {
                    boolean(
                        &[circle(v.center, dia as f64 / 2.)],
                        &hole,
                        Boolean::Difference,
                    )?
                    .into_iter()
                    .flatten()
                    .collect()
                };
                let mut keep = !v.remove_unused_layers
                    || (v.keep_end_layers
                        && (Some(layer) == v.layers.first() || Some(layer) == v.layers.last()))
                    || v.zone_connections.contains(layer);
                if !keep && v.net.is_some() && !annulus.is_empty() {
                    for id in index.query(layer, annulus.iter().flatten().copied()) {
                        let s = &index.surfaces[id];
                        if s.net == v.net
                            && matches!(
                                s.feature,
                                Feature::Pad(_) | Feature::Track(_) | Feature::Graphic(_)
                            )
                            && !boolean(&annulus, &s.region, Boolean::Intersection)?.is_empty()
                        {
                            keep = true;
                            break;
                        }
                    }
                }
                if keep {
                    index.insert(Feature::Via(i), layer, v.net.as_deref(), annulus);
                }
                index.insert(Feature::Hole, layer, None, hole.clone());
            }
        }
        for outer in boolean(&graph.board_outline.loops, &[], Boolean::Normalize)? {
            for hole in outer.into_iter().skip(1) {
                for layer in graph.stackup.copper.keys() {
                    index.insert(Feature::Slot, layer, None, vec![hole.clone()]);
                }
            }
        }
        let conflicts = index.add_zones(graph)?;
        index.verified_ties = ties::verified(&index, graph);
        let mut exempt = std::collections::BTreeSet::new();
        for group in &index.verified_ties {
            let nets: std::collections::BTreeSet<_> = group
                .iter()
                .filter_map(|&i| {
                    let s = &index.surfaces[i];
                    matches!(s.feature, Feature::Pad(_))
                        .then_some(s.net.as_ref())
                        .flatten()
                })
                .collect();
            for &i in group {
                for net in &nets {
                    exempt.insert((i, net.as_str()));
                }
            }
        }
        for (zone, id) in conflicts {
            if !graph.zones[zone]
                .net
                .as_deref()
                .is_some_and(|net| exempt.contains(&(id, net)))
            {
                index.zone_states[zone] = FillState::StaleFillDetected;
            }
        }
        index.physical_nets = physical::build(graph, &index);
        Ok(index)
    }

    fn add_zones(&mut self, graph: &DesignGraph) -> Result<Vec<(usize, usize)>, &'static str> {
        let mut conflicts = vec![];
        let mut groups = BTreeMap::<(String, Option<String>, bool), Region>::new();
        for (zone_id, zone) in graph.zones.iter().enumerate() {
            let mut state = zone.state;
            let allowed = match graph.external_fillets {
                Some(external) if !zone.outline.is_empty() && !zone.polygons.is_empty() => {
                    Some(allowed_outline(
                        zone,
                        external,
                        graph
                            .zone_arc_error_nm
                            .unwrap_or(crate::MAX_ARC_CHORD_ERR_NM),
                    )?)
                }
                _ => None,
            };
            for fill in &zone.polygons {
                // A cached KiCad contour can contain a slit joining hole rings.
                let regions = boolean(
                    std::slice::from_ref(&fill.boundary),
                    &[],
                    Boolean::Normalize,
                )?;
                for region in regions {
                    let boundary = Boundary::build(&region);
                    let mut subtract = Region::new();
                    for id in self.query(&zone.layer, region.iter().flatten().copied()) {
                        let s = &self.surfaces[id];
                        if matches!(s.feature, Feature::Slot | Feature::Hole) {
                            // Normalize individual holes to common winding before union.
                            subtract.extend(
                                boolean(&s.region, &[], Boolean::Normalize)?
                                    .into_iter()
                                    .flatten(),
                            );
                        } else if s.net != zone.net {
                            let overlap = match &boundary {
                                Some(index) if !index.intersects_box(&s.region) => s
                                    .region
                                    .iter()
                                    .filter_map(|r| r.first())
                                    .any(|&p| index.contains(p)),
                                _ => {
                                    !boolean(&region, &s.region, Boolean::Intersection)?.is_empty()
                                }
                            };
                            if overlap {
                                conflicts.push((zone_id, id));
                            }
                        }
                    }
                    if let Some(allowed) = &allowed {
                        if !boolean(&region, allowed, Boolean::Difference)?.is_empty() {
                            state = FillState::StaleFillDetected;
                        }
                    }
                    let pieces = boolean(&region, &subtract, Boolean::Difference)?;
                    groups
                        .entry((zone.layer.clone(), zone.net.clone(), fill.is_island))
                        .or_default()
                        .extend(pieces.into_iter().flatten());
                }
            }
            self.zone_states.push(state);
        }
        for ((layer, net, floating), rings) in groups {
            for region in boolean(&rings, &[], Boolean::Union)? {
                self.insert(
                    if floating {
                        Feature::Floating
                    } else {
                        Feature::Island
                    },
                    &layer,
                    net.as_deref(),
                    region,
                );
            }
        }
        Ok(conflicts)
    }
}

/// A concave corner can grow only in the wedge between its two tangency
/// points. Keep the chord envelope conservative for saved, tessellated fillets.
fn allowed_outline(
    zone: &crate::CopperZone,
    external: bool,
    arc_error_nm: i64,
) -> Result<Region, &'static str> {
    let base = boolean(&zone.outline, &[], Boolean::Normalize)?
        .into_iter()
        .flatten()
        .collect::<Region>();
    if !external || zone.smoothing_radius_nm <= 0 {
        return Ok(base);
    }
    let mut allowed = base.clone();
    for ring in &base {
        for i in 0..ring.len() {
            let (a, b, c) = (
                ring[(i + ring.len() - 1) % ring.len()],
                ring[i],
                ring[(i + 1) % ring.len()],
            );
            if orient(a, b, c) <= 0 {
                continue;
            }
            let (ab, cb) = (distance(a, b), distance(c, b));
            let dot = (a.x as f64 - b.x as f64) * (c.x as f64 - b.x as f64)
                + (a.y as f64 - b.y as f64) * (c.y as f64 - b.y as f64);
            let cos = (dot / (ab * cb)).clamp(-1.0, 1.0);
            let tangent = if zone.chamfer {
                1.0
            } else {
                libm::sqrt((1.0 + cos) / (1.0 - cos))
            };
            let extent = zone.smoothing_radius_nm as f64 * tangent;
            let extent_a = extent.min(ab * 0.5);
            let extent_c = extent.min(cb * 0.5);
            let t = extent_a.min(extent_c);
            let p = interpolate(b, a, if zone.chamfer { extent_a } else { t } / ab);
            let q = interpolate(b, c, if zone.chamfer { extent_c } else { t } / cb);
            let wedge = vec![vec![q, b, p]];
            if zone.chamfer {
                allowed.extend(wedge);
            } else {
                let radius = t / tangent;
                let center = PointNm::new(
                    libm::round(p.x as f64 + (a.y as f64 - b.y as f64) * radius / ab) as i64,
                    libm::round(p.y as f64 - (a.x as f64 - b.x as f64) * radius / ab) as i64,
                );
                let disk = vec![circle(center, (radius - arc_error_nm as f64).max(0.0))];
                allowed.extend(
                    boolean(&wedge, &disk, Boolean::Difference)?
                        .into_iter()
                        .flatten(),
                );
            }
        }
    }
    union(&allowed)
}
