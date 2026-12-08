use super::*;
use petgraph::graph::{NodeIndex, UnGraph};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopperNode {
    Pad(usize),
    Via(usize),
    Surface(usize),
    TrackPoint { track: usize, at: PointNm },
}
#[derive(Debug, Clone)]
pub enum CopperEdge {
    Contact,
    Barrel {
        feature: Feature,
        from: String,
        to: String,
        length_nm: i64,
    },
    Track {
        track: usize,
        start_nm: i64,
        length_nm: i64,
        width_nm: i64,
        layer: String,
        thickness_nm: i64,
    },
}
pub type CopperGraph = UnGraph<CopperNode, CopperEdge>;

/// One attachment along a discretized track. Distance is measured along the
/// centerline, so adding pad, via, or branch taps preserves total routed length.
#[derive(Clone, Copy)]
struct Attachment {
    station: i64,
    point: PointNm,
}
fn closest(path: &Ring, p: PointNm) -> Attachment {
    let mut best = f64::INFINITY;
    let mut result = Attachment {
        station: 0,
        point: path[0],
    };
    let mut before = 0.;
    for line in path.windows(2) {
        let (a, b) = (line[0], line[1]);
        let len = distance(a, b);
        if len == 0. {
            continue;
        }
        let (dx, dy) = (b.x as f64 - a.x as f64, b.y as f64 - a.y as f64);
        let t = (((p.x as f64 - a.x as f64) * dx + (p.y as f64 - a.y as f64) * dy) / (len * len))
            .clamp(0., 1.);
        let point = interpolate(a, b, t);
        let error = distance(point, p);
        if error < best {
            best = error;
            result = Attachment {
                station: libm::round(before + t * len) as i64,
                point,
            };
        }
        before += len;
    }
    result
}
type Stations = BTreeMap<usize, BTreeMap<i64, NodeIndex>>;
fn station(
    track: usize,
    pos: Attachment,
    stations: &mut Stations,
    net: &mut CopperGraph,
) -> NodeIndex {
    *stations
        .entry(track)
        .or_default()
        .entry(pos.station)
        .or_insert_with(|| {
            net.add_node(CopperNode::TrackPoint {
                track,
                at: pos.point,
            })
        })
}

fn track_junctions(
    a: &[PointNm],
    b: &[PointNm],
    edges: Option<&RTree<OutlineEdge>>,
    sa: &Surface,
    sb: &Surface,
) -> Result<Vec<PointNm>, &'static str> {
    let mut sites = Vec::new();
    for w in a.windows(2) {
        if let Some(tree) = edges {
            let bounds = AABB::from_corners(
                [w[0].x as f64, w[0].y as f64],
                [w[1].x as f64, w[1].y as f64],
            );
            for e in tree.locate_in_envelope_intersecting(&bounds) {
                segment_contacts(w[0], w[1], e.data.0, e.data.1, &mut sites);
            }
        } else {
            for v in b.windows(2) {
                segment_contacts(w[0], w[1], v[0], v[1], &mut sites);
            }
        }
    }
    sites.sort_unstable();
    sites.dedup();
    // Two straight strokes are convex. Curves may meet again by width alone.
    if a.len() == 2 && b.len() == 2 && !sites.is_empty() {
        return Ok(sites);
    }
    let overlaps = boolean(&sa.region, &sb.region, Boolean::Intersection)?;
    if overlaps.is_empty() && sites.is_empty() {
        return Ok(sa.copper_contacts(sb));
    }
    for overlap in overlaps {
        if !sites.iter().any(|&p| contains(&overlap, p)) {
            if let Some(&point) = overlap.iter().flatten().min() {
                sites.push(point);
            }
        }
    }
    Ok(sites)
}

pub(super) fn build(
    g: &DesignGraph,
    index: &SpatialIndex,
) -> Result<BTreeMap<String, CopperGraph>, &'static str> {
    let center_edges: Vec<_> = index
        .centerlines
        .iter()
        .map(|path| {
            (path.len() > 8).then(|| {
                RTree::bulk_load(
                    path.windows(2)
                        .map(|w| {
                            GeomWithData::new(
                                Line::new(
                                    [w[0].x as f64, w[0].y as f64],
                                    [w[1].x as f64, w[1].y as f64],
                                ),
                                (w[0], w[1]),
                            )
                        })
                        .collect(),
                )
            })
        })
        .collect();
    let mut nets = BTreeMap::<String, CopperGraph>::new();
    let mut stations = Stations::new();
    let mut barrels = BTreeMap::<Feature, Vec<(String, NodeIndex)>>::new();
    let mut nodes = BTreeMap::new();
    for (i, s) in index.surfaces.iter().enumerate() {
        let Some(name) = s.net.as_deref() else {
            continue;
        };
        let net = nets.entry(name.to_owned()).or_default();
        if let Feature::Track(t) = s.feature {
            let path = &index.centerlines[t];
            let first = station(t, closest(path, path[0]), &mut stations, net);
            if path.len() > 1 && path.first() == path.last() {
                let length: f64 = path.windows(2).map(|w| distance(w[0], w[1])).sum();
                stations
                    .entry(t)
                    .or_default()
                    .insert(libm::round(length) as i64, first);
            } else {
                station(t, closest(path, *path.last().unwrap()), &mut stations, net);
            }
        } else {
            let node = match s.feature {
                Feature::Pad(p) => net.add_node(CopperNode::Pad(p)),
                Feature::Via(v) => net.add_node(CopperNode::Via(v)),
                _ => net.add_node(CopperNode::Surface(i)),
            };
            if matches!(s.feature, Feature::Via(_))
                || matches!(s.feature,Feature::Pad(p) if g.pads[p].plated)
            {
                barrels
                    .entry(s.feature)
                    .or_default()
                    .push((s.layer.clone(), node));
            }
            nodes.insert(i, node);
        }
        for j in index
            .query(&s.layer, s.region.iter().flatten().copied())
            .into_iter()
            .take_while(|&j| j < i)
        {
            let other = &index.surfaces[j];
            if other.net != s.net || !s.touches(other) {
                continue;
            }
            if let (Feature::Track(t), Feature::Track(u)) = (s.feature, other.feature) {
                let a = &index.centerlines[t];
                let b = &index.centerlines[u];
                for p in track_junctions(a, b, center_edges[u].as_ref(), s, other)? {
                    let x = station(t, closest(a, p), &mut stations, net);
                    let y = station(u, closest(b, p), &mut stations, net);
                    net.update_edge(x, y, CopperEdge::Contact);
                }
                continue;
            }
            let (track, copper, node) = match (s.feature, other.feature) {
                (Feature::Track(t), _) => (t, other, nodes[&j]),
                (_, Feature::Track(t)) => (t, s, nodes[&i]),
                _ => {
                    net.update_edge(nodes[&i], nodes[&j], CopperEdge::Contact);
                    continue;
                }
            };
            let path = &index.centerlines[track];
            let contacts = match copper.feature {
                Feature::Pad(p) => vec![g.pads[p].center],
                Feature::Via(v) => vec![g.vias[v].center],
                _ => {
                    let mut contacts = Vec::new();
                    for w in path.windows(2) {
                        for (a, b) in copper.intervals(w[0], w[1]) {
                            contacts
                                .extend([interpolate(w[0], w[1], a), interpolate(w[0], w[1], b)]);
                        }
                    }
                    if contacts.is_empty() {
                        contacts = s.copper_contacts(other);
                    }
                    contacts
                }
            };
            for p in contacts {
                let x = station(track, closest(path, p), &mut stations, net);
                net.update_edge(x, node, CopperEdge::Contact);
            }
        }
    }
    let order = |l: &str| match l {
        "F.Cu" => 0,
        "B.Cu" => 32,
        _ => l
            .trim_start_matches("In")
            .trim_end_matches(".Cu")
            .parse::<usize>()
            .unwrap_or(31),
    };
    let mut layers: Vec<_> = g.stackup.copper.keys().collect();
    layers.sort_by_key(|l| order(l));
    let height = g.board_thickness_nm.filter(|&v| v > 0).unwrap_or(1_600_000);
    for (feature, mut rings) in barrels {
        let name = match feature {
            Feature::Pad(i) => &g.pads[i].net,
            Feature::Via(i) => &g.vias[i].net,
            _ => unreachable!(),
        };
        let net = nets.get_mut(name.as_ref().unwrap()).unwrap();
        rings.sort_by_key(|(l, _)| order(l));
        // Unconnected intermediate annuli do not create electrical transitions.
        rings.retain(|(_, n)| net.neighbors(*n).next().is_some());
        for pair in rings.windows(2) {
            let [(l, a), (r, b)] = pair else {
                unreachable!()
            };
            let depth = |name: &String| {
                let z = &g.stackup.layer_depth_nm;
                if let (Some(&first), Some(&last), Some(&at)) =
                    (z.get("F.Cu"), z.get("B.Cu"), z.get(name))
                {
                    if last > first {
                        return (i128::from(at - first) * i128::from(height)
                            / i128::from(last - first)) as i64;
                    }
                }
                (layers.iter().position(|v| *v == name).unwrap() as i128 * i128::from(height)
                    / (layers.len() - 1) as i128) as i64
            };
            net.add_edge(
                *a,
                *b,
                CopperEdge::Barrel {
                    feature,
                    from: l.clone(),
                    to: r.clone(),
                    length_nm: depth(r) - depth(l),
                },
            );
        }
    }
    for (t, taps) in stations {
        let track = &g.tracks[t];
        let net = nets.get_mut(track.net.as_ref().unwrap()).unwrap();
        let chord_length = *taps.last_key_value().unwrap().0;
        let scale = track.mid.filter(|_| chord_length > 0).map_or(1.0, |mid| {
            arc_length(track.start, mid, track.end) / chord_length as f64
        });
        let mut prev = None;
        for (s, node) in taps {
            let s = libm::round(s as f64 * scale) as i64;
            if let Some((start, last)) = prev {
                net.add_edge(
                    last,
                    node,
                    CopperEdge::Track {
                        track: t,
                        start_nm: start,
                        length_nm: s - start,
                        width_nm: track.width_nm,
                        layer: track.layer.clone(),
                        thickness_nm: g
                            .stackup
                            .copper
                            .get(&track.layer)
                            .map_or(0, |c| c.thickness_nm),
                    },
                );
            }
            prev = Some((s, node));
        }
    }
    Ok(nets)
}
