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

pub(super) fn build(g: &DesignGraph, index: &SpatialIndex) -> BTreeMap<String, CopperGraph> {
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
            let point_for = |surface: &Surface| match surface.feature {
                Feature::Pad(p) => g.pads[p].center,
                Feature::Via(v) => g.vias[v].center,
                _ => surface.region[0][0],
            };
            let attach = |i: usize,
                          s: &Surface,
                          other: &Surface,
                          stations: &mut Stations,
                          net: &mut CopperGraph| {
                if let Feature::Track(t) = s.feature {
                    let path = &index.centerlines[t];
                    let mut contacts = Vec::new();
                    for w in path.windows(2) {
                        for (a, b) in other.intervals(w[0], w[1]) {
                            contacts
                                .extend([interpolate(w[0], w[1], a), interpolate(w[0], w[1], b)]);
                        }
                    }
                    if matches!(
                        other.feature,
                        Feature::Island | Feature::Floating | Feature::Graphic(_)
                    ) {
                        if contacts.is_empty() {
                            // Only the stroke edge meets the copper. Project actual
                            // contact locations onto this centerline.
                            contacts = s.copper_contacts(other);
                        }
                    } else {
                        // Shared endpoints and T taps retain their saved station even when
                        // the finite widths overlap on either side of the junction.
                        let junction = if let Feature::Track(other_id) = other.feature {
                            let t = &g.tracks[t];
                            let u = &g.tracks[other_id];
                            [t.start, t.end]
                                .into_iter()
                                .find(|&p| p == u.start || p == u.end)
                                .or_else(|| {
                                    [u.start, u.end]
                                        .into_iter()
                                        .find(|&p| closest(path, p).point == p)
                                })
                                .or_else(|| {
                                    [t.start, t.end].into_iter().find(|&p| {
                                        closest(&index.centerlines[other_id], p).point == p
                                    })
                                })
                        } else {
                            None
                        };
                        let contact = if let Some(p) = junction {
                            p
                        } else if matches!(other.feature, Feature::Track(_)) && !contacts.is_empty()
                        {
                            interpolate(contacts[0], *contacts.last().unwrap(), 0.5)
                        } else {
                            point_for(other)
                        };
                        contacts = vec![contact];
                    }
                    contacts
                        .into_iter()
                        .map(|p| station(t, closest(path, p), stations, net))
                        .collect()
                } else {
                    vec![nodes[&i]]
                }
            };
            let a = attach(i, s, other, &mut stations, net);
            let b = attach(j, other, s, &mut stations, net);
            for &x in &a {
                for &y in &b {
                    if x != y {
                        net.update_edge(x, y, CopperEdge::Contact);
                    }
                }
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
    nets
}
