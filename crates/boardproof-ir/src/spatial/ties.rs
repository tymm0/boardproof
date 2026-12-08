use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Surface IDs belonging to a physically continuous, declared net tie. Each
/// set is local to one pad group and one copper layer.
pub(super) fn verified(
    index: &SpatialIndex,
    graph: &DesignGraph,
    unproven: &BTreeSet<usize>,
) -> Vec<Vec<usize>> {
    if graph.net_ties.is_empty() {
        return vec![];
    }
    let mut by_pad = BTreeMap::<usize, Vec<usize>>::new();
    for (i, s) in index.surfaces.iter().enumerate() {
        if let Feature::Pad(p) = s.feature {
            if !unproven.contains(&i) {
                by_pad.entry(p).or_default().push(i);
            }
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
            let mut visited = BTreeSet::new();
            for &seed in &selected {
                if index.surfaces[seed].layer != *layer || !visited.insert(seed) {
                    continue;
                }
                let mut ids = Vec::new();
                let mut pending = vec![seed];
                while let Some(i) = pending.pop() {
                    ids.push(i);
                    let surface = &index.surfaces[i];
                    for j in index.query(layer, surface.region.iter().flatten().copied()) {
                        if visited.contains(&j) || unproven.contains(&j) {
                            continue;
                        }
                        let s = &index.surfaces[j];
                        let eligible = match s.feature {
                            Feature::Pad(p) => group.contains(&p),
                            Feature::Graphic(g) => {
                                graph.copper_graphics[g].footprint == Some(owner)
                            }
                            Feature::Track(_) => s.net.as_ref().is_some_and(|n| nets.contains(n)),
                            _ => false,
                        };
                        if eligible && surface.touches(s) {
                            visited.insert(j);
                            pending.push(j);
                        }
                    }
                }
                ids.sort_unstable();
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
