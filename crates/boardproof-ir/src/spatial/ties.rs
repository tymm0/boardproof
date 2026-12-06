use super::*;
use petgraph::unionfind::UnionFind;
use std::collections::{BTreeMap, BTreeSet};

/// Surface IDs belonging to a physically continuous, declared net tie. Each
/// set is local to one pad group and one copper layer.
pub(super) fn verified(index: &SpatialIndex, graph: &DesignGraph) -> Vec<Vec<usize>> {
    if graph.net_ties.is_empty() {
        return vec![];
    }
    let mut by_pad = BTreeMap::<usize, Vec<usize>>::new();
    for (i, s) in index.surfaces.iter().enumerate() {
        if let Feature::Pad(p) = s.feature {
            by_pad.entry(p).or_default().push(i);
        }
    }
    let mut ties = vec![];
    for group in &graph.net_ties {
        let Some(&first) = group.first() else {
            continue;
        };
        let owner = graph.pads[first].footprint;
        let selected: Vec<_> = group
            .iter()
            .filter_map(|p| by_pad.get(p))
            .flatten()
            .copied()
            .collect();
        let nets: BTreeSet<_> = selected
            .iter()
            .filter_map(|&i| index.surfaces[i].net.as_ref())
            .collect();
        if nets.len() < 2 {
            continue;
        }
        for layer in graph.stackup.copper.keys() {
            let points = selected
                .iter()
                .map(|&i| &index.surfaces[i])
                .filter(|s| s.layer == *layer)
                .flat_map(|s| s.region.iter().flatten().copied());
            let candidates: Vec<_> = index
                .query(layer, points)
                .into_iter()
                .filter(|&i| {
                    let s = &index.surfaces[i];
                    match s.feature {
                        Feature::Pad(p) => group.contains(&p),
                        Feature::Graphic(g) => graph.copper_graphics[g].footprint == Some(owner),
                        Feature::Track(_) | Feature::Island => {
                            s.net.as_ref().is_some_and(|n| nets.contains(n))
                        }
                        _ => false,
                    }
                })
                .collect();
            let mut contacts = UnionFind::<usize>::new(candidates.len());
            let ids: BTreeMap<_, _> = candidates
                .iter()
                .enumerate()
                .map(|(i, &id)| (id, i))
                .collect();
            for (a, &i) in candidates.iter().enumerate() {
                let s = &index.surfaces[i];
                for j in index.query(layer, s.region.iter().flatten().copied()) {
                    if let Some(&b) = ids.get(&j) {
                        if b < a && s.touches(&index.surfaces[j]) {
                            contacts.union(a, b);
                        }
                    }
                }
            }
            let mut groups = BTreeMap::<usize, Vec<usize>>::new();
            for (i, &id) in candidates.iter().enumerate() {
                groups.entry(contacts.find(i)).or_default().push(id);
            }
            for ids in groups.into_values() {
                let pad_nets: BTreeSet<_> = ids
                    .iter()
                    .map(|&i| &index.surfaces[i])
                    .filter(|s| matches!(s.feature, Feature::Pad(_)))
                    .filter_map(|s| s.net.as_ref())
                    .collect();
                if pad_nets.len() >= 2 {
                    ties.push(ids);
                }
            }
        }
    }
    ties
}
