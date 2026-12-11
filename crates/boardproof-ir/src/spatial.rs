use crate::{DesignGraph, FillState, PointNm, geometry::*};
use rstar::primitives::{GeomWithData, Line};
use rstar::{AABB, RTree, RTreeObject};
use std::collections::{BTreeMap, BTreeSet};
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
    bounds: AABB<[f64; 2]>,
    vertices: usize,
}
impl Surface {
    fn new(feature: Feature, layer: &str, net: Option<&str>, region: Region) -> Option<Self> {
        Some(Self {
            bounds: envelope(region.iter().flatten().copied())?,
            vertices: region.iter().map(Vec::len).sum(),
            boundary: Boundary::build(&region),
            feature,
            layer: layer.into(),
            net: net.map(str::to_owned),
            region,
        })
    }
    pub fn vertex_count(&self) -> usize {
        self.vertices
    }
    pub fn search_box(&self, radius: i64) -> [PointNm; 2] {
        let lo = self.bounds.lower();
        let hi = self.bounds.upper();
        [
            PointNm::new(
                (lo[0] as i64).saturating_sub(radius),
                (lo[1] as i64).saturating_sub(radius),
            ),
            PointNm::new(
                (hi[0] as i64).saturating_add(radius),
                (hi[1] as i64).saturating_add(radius),
            ),
        ]
    }
    /// Boundary segments meeting a local search box. Detailed pours reuse their edge index.
    pub fn edges_in_box(&self, a: PointNm, b: PointNm) -> Vec<(PointNm, PointNm)> {
        let bounds = AABB::from_corners([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]);
        if let Some(index) = &self.boundary {
            return index.edges_in_box(&bounds);
        }
        self.region
            .iter()
            .flat_map(|r| edges(r))
            .filter(|&(p, q)| {
                p.x.min(q.x) <= b.x
                    && p.x.max(q.x) >= a.x
                    && p.y.min(q.y) <= b.y
                    && p.y.max(q.y) >= a.y
            })
            .collect()
    }
    pub fn contains(&self, p: PointNm) -> bool {
        self.boundary
            .as_ref()
            .map_or_else(|| contains(&self.region, p), |b| b.contains(p))
    }
    /// Snap an already established continuous intersection to the nearest local
    /// grid point on all participating copper. A near miss is not a contact.
    pub fn covered_anchor(&self, rounded: PointNm, other: Option<&Self>) -> Option<PointNm> {
        let covered = |p| self.contains(p) && other.is_none_or(|s| s.contains(p));
        if covered(rounded) {
            return Some(rounded);
        }
        (-1_i64..=1)
            .flat_map(|dx| (-1_i64..=1).map(move |dy| (dx, dy)))
            .filter_map(|(dx, dy)| {
                Some((
                    dx * dx + dy * dy,
                    PointNm::new(rounded.x.checked_add(dx)?, rounded.y.checked_add(dy)?),
                ))
            })
            .filter(|(_, p)| covered(*p))
            .min()
            .map(|(_, p)| p)
    }
    pub fn intervals(&self, a: PointNm, b: PointNm) -> Vec<(f64, f64)> {
        self.boundary.as_ref().map_or_else(
            || intervals(a, b, &self.region),
            |index| index.intervals(a, b),
        )
    }
    /// Find a ring seed in a local window, reusing the index on detailed planes.
    pub fn seed_in_box(
        &self,
        [a, b]: [PointNm; 2],
        mut accept: impl FnMut(PointNm) -> bool,
    ) -> Option<PointNm> {
        let bounds = AABB::from_corners([a.x as f64, a.y as f64], [b.x as f64, b.y as f64]);
        match &self.boundary {
            Some(index) => index.seeds_in(&bounds).find(|&p| accept(p)),
            None => self
                .region
                .iter()
                .filter_map(|r| r.first().copied())
                .find(|&p| a.x <= p.x && p.x <= b.x && a.y <= p.y && p.y <= b.y && accept(p)),
        }
    }
    pub fn touches(&self, other: &Self) -> bool {
        let (probe, target) = if self.vertices <= other.vertices {
            (self, other)
        } else {
            (other, self)
        };
        if let Some(index) = &target.boundary {
            return index.touches_probe(probe);
        }
        if probe
            .region
            .iter()
            .filter_map(|r| r.first())
            .any(|&p| target.contains(p))
        {
            return true;
        }
        if target
            .seed_in_box(probe.search_box(0), |p| probe.contains(p))
            .is_some()
        {
            return true;
        }
        probe.region.iter().flat_map(|r| edges(r)).any(|(a, b)| {
            target
                .region
                .iter()
                .flat_map(|r| edges(r))
                .any(|(c, d)| segments_touch(a, b, c, d))
        })
    }

    /// A track can terminate inside a bore only if its copper actually reaches
    /// the same-net land on this layer. The drill center itself is never copper.
    pub fn contacts_track_endpoint(&self, graph: &DesignGraph, track: &Self, at: PointNm) -> bool {
        let Feature::Track(i) = track.feature else {
            return false;
        };
        let t = &graph.tracks[i];
        if self.net.is_none()
            || self.net != track.net
            || self.layer != track.layer
            || (at != t.start && at != t.end)
        {
            return false;
        }
        let on_land = match self.feature {
            Feature::Pad(k) => graph.pads[k]
                .copper_on(&self.layer)
                .is_some_and(|rings| contains(rings, at)),
            Feature::Via(k) => {
                let via = &graph.vias[k];
                let diameter = via
                    .layer_diameters
                    .get(&self.layer)
                    .unwrap_or(&via.diameter_nm);
                distance(at, via.center) <= *diameter as f64 / 2.0
            }
            _ => false,
        };
        on_land && self.touches(track)
    }

    /// Contact locations between same-net copper on this layer. Intersections
    /// are rounded to the nearest nm. A drill center is never an assumed contact.
    pub fn copper_contacts(&self, other: &Self) -> Vec<PointNm> {
        if self.net.is_none() || self.net != other.net || self.layer != other.layer {
            return vec![];
        }
        let [lo, hi] = self.search_box(0);
        let [a, b] = other.search_box(0);
        let lo = PointNm::new(lo.x.max(a.x), lo.y.max(a.y));
        let hi = PointNm::new(hi.x.min(b.x), hi.y.min(b.y));
        if lo.x > hi.x || lo.y > hi.y {
            return vec![];
        }
        let mut out = Vec::new();
        for (a, b) in self.edges_in_box(lo, hi) {
            if other.contains(a) {
                out.push(a);
            }
            if other.contains(b) {
                out.push(b);
            }
            let min = PointNm::new(a.x.min(b.x).max(lo.x), a.y.min(b.y).max(lo.y));
            let max = PointNm::new(a.x.max(b.x).min(hi.x), a.y.max(b.y).min(hi.y));
            for (c, d) in other.edges_in_box(min, max) {
                segment_contacts(a, b, c, d, &mut out);
            }
        }
        for (a, b) in other.edges_in_box(lo, hi) {
            if self.contains(a) {
                out.push(a);
            }
            if self.contains(b) {
                out.push(b);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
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
struct ZonePiece {
    zone: usize,
    floating: bool,
    region: Region,
}
#[derive(Default)]
struct ZoneCandidates {
    pieces: Vec<ZonePiece>,
    conflicts: Vec<(usize, usize, Region)>,
    ring_support: BTreeMap<usize, BTreeSet<usize>>,
}
#[derive(Debug, Clone, Default)]
pub struct SpatialIndex {
    pub surfaces: Vec<Surface>,
    layers: BTreeMap<String, RTree<Entry>>,
    pub centerlines: Vec<Ring>,
    pub zone_states: Vec<FillState>,
    /// Source zones contributing saved copper to each merged island.
    pub island_zones: BTreeMap<usize, BTreeSet<usize>>,
    /// Actual annuli removed after both routed and saved-zone connectivity were resolved.
    stripped_rings: BTreeMap<Feature, BTreeSet<String>>,
    pub verified_ties: Vec<Vec<usize>>,
    outline: RTree<OutlineEdge>,
    drills: RTree<Entry>,
    pub drill_features: Vec<Feature>,
    pub physical_nets: BTreeMap<String, CopperGraph>,
}

impl SpatialIndex {
    pub fn ring_was_stripped(&self, feature: Feature, layer: &str) -> bool {
        self.stripped_rings
            .get(&feature)
            .is_some_and(|layers| layers.contains(layer))
    }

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
        if let Some(surface) = Surface::new(feature, layer, net, region) {
            let index = self.surfaces.len();
            self.layers.entry(layer.into()).or_default().insert(Entry {
                bounds: surface.bounds,
                index,
            });
            self.surfaces.push(surface);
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

    /// Decide connectivity against all candidate annuli before removing any,
    /// so the decision is independent of pad/via serialization order.
    fn rings_requiring_zone_contact(&self, graph: &DesignGraph) -> BTreeSet<usize> {
        let mut remove = BTreeSet::new();
        for (i, surface) in self.surfaces.iter().enumerate() {
            let layer = &surface.layer;
            let (keep_end, at_end, zones) = match surface.feature {
                Feature::Pad(p) if graph.pads[p].plated && graph.pads[p].remove_unused_layers => {
                    let p = &graph.pads[p];
                    (
                        p.keep_end_layers,
                        matches!(layer.as_str(), "F.Cu" | "B.Cu"),
                        &p.zone_connections,
                    )
                }
                Feature::Via(v) if graph.vias[v].remove_unused_layers => {
                    let v = &graph.vias[v];
                    (
                        v.keep_end_layers,
                        Some(layer) == v.layers.first() || Some(layer) == v.layers.last(),
                        &v.zone_connections,
                    )
                }
                _ => continue,
            };
            if (keep_end && at_end) || zones.contains(layer) {
                continue;
            }
            let connected = surface.net.is_some()
                && self.layers[layer]
                    .locate_in_envelope_intersecting(&surface.bounds)
                    .any(|entry| {
                        let other = &self.surfaces[entry.index];
                        entry.index != i && other.net == surface.net && surface.touches(other)
                    });
            if !connected {
                remove.insert(i);
            }
        }
        remove
    }

    fn remove_rings(&mut self, remove: &BTreeSet<usize>) {
        if remove.is_empty() {
            return;
        }
        for &i in remove {
            let s = &self.surfaces[i];
            self.stripped_rings
                .entry(s.feature)
                .or_default()
                .insert(s.layer.clone());
        }
        self.layers.clear();
        let mut next = 0;
        self.surfaces.retain(|_| {
            let keep = !remove.contains(&next);
            next += 1;
            keep
        });
        for (index, s) in self.surfaces.iter().enumerate() {
            self.layers
                .entry(s.layer.clone())
                .or_default()
                .insert(Entry {
                    bounds: s.bounds,
                    index,
                });
        }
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
                index.insert(Feature::Via(i), layer, v.net.as_deref(), annulus);
                index.insert(Feature::Hole, layer, None, hole.clone());
            }
        }
        let optional = index.rings_requiring_zone_contact(graph);
        for outer in boolean(&graph.board_outline.loops, &[], Boolean::Normalize)? {
            for hole in outer.into_iter().skip(1) {
                for layer in graph.stackup.copper.keys() {
                    index.insert(Feature::Slot, layer, None, vec![hole.clone()]);
                }
            }
        }
        // A fill under validation cannot provide the copper that exempts itself.
        index.verified_ties = ties::verified(&index, graph, &optional);
        let candidates = index.collect_zones(graph, &optional)?;
        index.check_zone_pairs(graph, &candidates.pieces)?;
        let mut bridges = Vec::new();
        let mut exemptions = BTreeMap::new();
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
            // Only copper belonging to the verified pad group defines the
            // bridge area. A connected route may extend well beyond it.
            let bridge: Region = group
                .iter()
                .map(|&i| &index.surfaces[i])
                .filter(|s| matches!(s.feature, Feature::Pad(_) | Feature::Graphic(_)))
                .flat_map(|s| s.region.iter().cloned())
                .collect();
            let bridge_id = bridges.len();
            bridges.push(union(&bridge)?);
            for &i in group {
                for net in &nets {
                    exemptions
                        .entry((i, net.as_str()))
                        .or_insert_with(Vec::new)
                        .push(bridge_id);
                }
            }
        }
        let mut pending = Vec::new();
        for (zone, id, mut overlap) in candidates.conflicts {
            if let Some(ids) = graph.zones[zone]
                .net
                .as_deref()
                .and_then(|net| exemptions.get(&(id, net)))
            {
                for &bridge in ids {
                    overlap = boolean(&overlap, &bridges[bridge], Boolean::Difference)?
                        .into_iter()
                        .flatten()
                        .collect();
                    if overlap.is_empty() {
                        break;
                    }
                }
            }
            if !overlap.is_empty() {
                if optional.contains(&id) {
                    pending.push((zone, id));
                } else {
                    index.zone_states[zone] = FillState::StaleFillDetected;
                }
            }
        }
        if !optional.is_empty() {
            let supported = |id: &usize, states: &[FillState]| {
                candidates.ring_support.get(id).is_some_and(|zones| {
                    zones
                        .iter()
                        .any(|&z| states[z] == FillState::UnverifiedCachedFill)
                })
            };
            // Resolve foreign-copper conflicts against the same snapshot for every ring.
            let stale: BTreeSet<_> = pending
                .into_iter()
                .filter(|(_, id)| supported(id, &index.zone_states))
                .map(|(z, _)| z)
                .collect();
            for zone in stale {
                index.zone_states[zone] = FillState::StaleFillDetected;
            }
            let remove = optional
                .into_iter()
                .filter(|id| !supported(id, &index.zone_states))
                .collect();
            index.remove_rings(&remove);
            index.verified_ties = ties::verified(&index, graph, &BTreeSet::new());
        }
        index.insert_zone_surfaces(graph, candidates.pieces)?;
        // A pour may land on an independently verified tie. Record that contact
        // for consumers without allowing it to join two unverified pad groups.
        for mut group in std::mem::take(&mut index.verified_ties) {
            let mut pours = Vec::new();
            for &i in &group {
                let pad = &index.surfaces[i];
                if !matches!(pad.feature, Feature::Pad(_)) {
                    continue;
                }
                for j in index.query(&pad.layer, pad.region.iter().flatten().copied()) {
                    let s = &index.surfaces[j];
                    if s.feature == Feature::Island && s.net == pad.net && s.touches(pad) {
                        pours.push(j);
                    }
                }
            }
            group.extend(pours);
            group.sort_unstable();
            group.dedup();
            index.verified_ties.push(group);
        }
        index.physical_nets = physical::build(graph, &index)?;
        Ok(index)
    }

    fn collect_zones(
        &mut self,
        graph: &DesignGraph,
        optional: &BTreeSet<usize>,
    ) -> Result<ZoneCandidates, &'static str> {
        let mut result = ZoneCandidates::default();
        for (zone_id, zone) in graph.zones.iter().enumerate() {
            let mut state = if zone.polygons.is_empty() {
                zone.state
            } else {
                FillState::UnverifiedCachedFill
            };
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
                    let mut possible = Vec::new();
                    for id in self.query(&zone.layer, region.iter().flatten().copied()) {
                        let s = &self.surfaces[id];
                        if matches!(s.feature, Feature::Slot | Feature::Hole) {
                            // Normalize individual holes to common winding before union.
                            subtract.extend(
                                boolean(&s.region, &[], Boolean::Normalize)?
                                    .into_iter()
                                    .flatten(),
                            );
                        } else if zone.net.is_none() || s.net != zone.net {
                            let overlap: Region = match &boundary {
                                Some(index)
                                    if s.region.iter().all(|ring| {
                                        !index.intersects_box(std::slice::from_ref(ring))
                                    }) =>
                                {
                                    s.region
                                        .iter()
                                        .filter(|ring| {
                                            ring.len() >= 3
                                                && ring.first().is_some_and(|&p| index.contains(p))
                                        })
                                        .cloned()
                                        .collect()
                                }
                                // A diagonal track can span thousands of pour edges in
                                // its bounding box while remaining entirely in a clearance.
                                Some(index) if s.vertices < 64 && !index.touches_probe(s) => {
                                    continue;
                                }
                                _ => boolean(&region, &s.region, Boolean::Intersection)?
                                    .into_iter()
                                    .flatten()
                                    .collect(),
                            };
                            if !overlap.is_empty() {
                                if graph.net_ties.is_empty() && !optional.contains(&id) {
                                    state = FillState::StaleFillDetected;
                                } else {
                                    result.conflicts.push((zone_id, id, overlap));
                                }
                            }
                        } else if optional.contains(&id) && !fill.is_island {
                            possible.push(id);
                        }
                    }
                    if let Some(allowed) = &allowed {
                        if !boolean(&region, allowed, Boolean::Difference)?.is_empty() {
                            state = FillState::StaleFillDetected;
                        }
                    }
                    let pieces = boolean(&region, &subtract, Boolean::Difference)?;
                    for mut region in pieces {
                        if !possible.is_empty() {
                            let Some(piece) = Surface::new(
                                Feature::Island,
                                &zone.layer,
                                zone.net.as_deref(),
                                region,
                            ) else {
                                continue;
                            };
                            for &id in &possible {
                                if self.surfaces[id].touches(&piece) {
                                    result.ring_support.entry(id).or_default().insert(zone_id);
                                }
                            }
                            region = piece.region;
                        }
                        result.pieces.push(ZonePiece {
                            zone: zone_id,
                            floating: fill.is_island,
                            region,
                        });
                    }
                }
            }
            self.zone_states.push(state);
        }
        Ok(result)
    }

    fn check_zone_pairs(
        &mut self,
        graph: &DesignGraph,
        pieces: &[ZonePiece],
    ) -> Result<(), &'static str> {
        let mut layers = BTreeMap::<&str, RTree<Entry>>::new();
        for (i, piece) in pieces.iter().enumerate() {
            let z = &graph.zones[piece.zone];
            let Some(bounds) = envelope(piece.region.iter().flatten().copied()) else {
                continue;
            };
            let tree = layers.entry(&z.layer).or_default();
            for entry in tree.locate_in_envelope_intersecting(&bounds) {
                let other = &pieces[entry.index];
                if piece.zone == other.zone
                    || z.net.is_some() && z.net == graph.zones[other.zone].net
                {
                    continue;
                }
                if !boolean(&piece.region, &other.region, Boolean::Intersection)?.is_empty() {
                    self.zone_states[piece.zone] = FillState::StaleFillDetected;
                    self.zone_states[other.zone] = FillState::StaleFillDetected;
                }
            }
            tree.insert(Entry { bounds, index: i });
        }
        Ok(())
    }

    fn insert_zone_surfaces(
        &mut self,
        graph: &DesignGraph,
        pieces: Vec<ZonePiece>,
    ) -> Result<(), &'static str> {
        let mut groups = BTreeMap::<_, (Region, Vec<_>)>::new();
        for p in pieces {
            let z = &graph.zones[p.zone];
            let (rings, seeds) = groups
                .entry((z.layer.as_str(), z.net.as_deref(), p.floating))
                .or_default();
            // Boolean subtraction returned one connected polygon per piece. One
            // seed locates its component after same-net fills have been unioned.
            if let Some(seed) = p.region.first().and_then(|r| r.first()) {
                seeds.push(GeomWithData::new(
                    [seed.x as f64, seed.y as f64],
                    (p.zone, *seed),
                ));
            }
            rings.extend(p.region);
        }
        for ((layer, net, floating), (rings, seeds)) in groups {
            let seeds = RTree::bulk_load(seeds);
            for region in boolean(&rings, &[], Boolean::Union)? {
                let id = self.surfaces.len();
                self.insert(
                    if floating {
                        Feature::Floating
                    } else {
                        Feature::Island
                    },
                    layer,
                    net,
                    region,
                );
                if let Some(surface) = self.surfaces.get(id) {
                    let zones = seeds
                        .locate_in_envelope_intersecting(&surface.bounds)
                        .filter(|seed| surface.contains(seed.data.1))
                        .map(|seed| seed.data.0)
                        .collect();
                    self.island_zones.insert(id, zones);
                }
            }
        }
        Ok(())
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
    let mut allowed = base.clone();
    // Both KiCad's cached fill and the IR outline tessellate the saved arc.
    // Limit the envelope to circular spans; straight edges keep their exact boundary.
    for &[a, b, c] in &zone.outline_arcs {
        if a != c && orient(a, b, c) == 0 {
            continue;
        }
        let curve = arc_with_error(a, b, c, BOUNDARY_ERROR_NM)?;
        if curve.len() < 2 {
            continue;
        }
        let tolerance = arc_error_nm
            .checked_add(BOUNDARY_ERROR_NM)
            .filter(|&v| v <= i64::from(i32::MAX))
            .ok_or("arc tolerance overflow")? as f64;
        // Butt ends avoid extending the tolerance along adjoining straight edges.
        let mut left = Vec::new();
        let mut right = Vec::new();
        for (i, &p) in curve.iter().enumerate() {
            let prev = curve[i.saturating_sub(1)];
            let next = curve[(i + 1).min(curve.len() - 1)];
            let len = distance(prev, next);
            if len == 0. {
                continue;
            }
            let dx = libm::round((prev.y - next.y) as f64 * tolerance / len) as i64;
            let dy = libm::round((next.x - prev.x) as f64 * tolerance / len) as i64;
            left.push(PointNm::new(
                p.x.checked_add(dx).ok_or("arc offset overflow")?,
                p.y.checked_add(dy).ok_or("arc offset overflow")?,
            ));
            right.push(PointNm::new(
                p.x.checked_sub(dx).ok_or("arc offset overflow")?,
                p.y.checked_sub(dy).ok_or("arc offset overflow")?,
            ));
        }
        left.extend(right.into_iter().rev());
        allowed.extend(
            boolean(&[left], &[], Boolean::Normalize)?
                .into_iter()
                .flatten(),
        );
    }
    if !external || zone.smoothing_radius_nm <= 0 {
        return if zone.outline_arcs.is_empty() {
            Ok(base)
        } else {
            union(&allowed)
        };
    }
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

#[cfg(test)]
mod contact_tests {
    use super::*;
    fn square(x: i64, y: i64, size: i64) -> Ring {
        [(x, y), (x + size, y), (x + size, y + size), (x, y + size)]
            .map(|(x, y)| PointNm::new(x, y))
            .to_vec()
    }

    #[test]
    fn indexed_clearance_filter_preserves_containment_crossings_and_holes() {
        let mut plane = vec![square(0, 0, 1000), square(200, 200, 600)];
        plane.extend((0..16).map(|i| square(10 + i * 10, 10, 5)));
        let boundary = Boundary::build(&plane).unwrap();
        for (ring, expected) in [
            (square(250, 250, 100), false),
            (square(25, 100, 50), true),
            (square(-50, -50, 1100), true),
            (square(190, 300, 100), true),
            (square(200, 300, 100), true),
            (square(1001, 500, 10), false),
        ] {
            let probe = Surface::new(Feature::Track(0), "F.Cu", None, vec![ring]).unwrap();
            assert_eq!(boundary.touches_probe(&probe), expected);
        }
    }

    #[test]
    fn detailed_pour_checks_only_local_ring_seeds() {
        let mut index = SpatialIndex::default();
        let mut rings = vec![square(0, 0, 6000)];
        for i in 0..500 {
            rings.push(square(10 * i + 10, 10 * i + 10, 6));
        }
        index.insert(Feature::Island, "F.Cu", None, rings);
        for i in 0..500 {
            let x = 10 * i as i64 + 12;
            index.insert(Feature::Pad(i), "F.Cu", None, vec![square(x, x, 2)]);
        }
        let pour = &index.surfaces[0];
        for cutout_pad in &index.surfaces[1..] {
            assert_eq!(
                pour.boundary
                    .as_ref()
                    .unwrap()
                    .seeds_in(&cutout_pad.bounds)
                    .count(),
                0
            );
            assert_eq!(
                pour.seed_in_box(cutout_pad.search_box(0), |_| panic!("seed outside pad box")),
                None
            );
            assert!(!pour.touches(cutout_pad) && !cutout_pad.touches(pour));
        }
        for (ring, expected) in [
            (square(3, 3, 2), true),
            (square(6000, 0, 2), true),
            (square(6001, 0, 2), false),
            (square(-1, -1, 6002), true),
        ] {
            index.insert(Feature::Graphic(0), "F.Cu", None, vec![ring]);
            let probe = index.surfaces.last().unwrap();
            assert_eq!(index.surfaces[0].touches(probe), expected);
            assert_eq!(probe.touches(&index.surfaces[0]), expected);
        }
    }
}
