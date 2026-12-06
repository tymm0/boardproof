use super::{AnalysisContext, ground};
use boardproof_ir::Feature;
use std::collections::{BTreeMap, BTreeSet};

struct Components(Vec<usize>);
impl Components {
    fn new(count: usize) -> Self {
        Self((0..count).collect())
    }
    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }
    fn link(&mut self, a: usize, b: usize) {
        let a = self.root(a);
        let b = self.root(b);
        self.0[a.max(b)] = a.min(b);
    }
}

pub(super) struct References {
    pub component: Vec<usize>,
    pub grounded: BTreeSet<usize>,
}
impl References {
    pub fn build(ctx: &AnalysisContext<'_>) -> Self {
        let index = ctx.spatial;
        let surfaces = &index.surfaces;
        let mut components = Components::new(surfaces.len());
        let mut bridges = BTreeMap::new();
        let mut pads = Vec::new();
        let eligible = |i: usize| {
            let s = &surfaces[i];
            s.net.as_deref().is_some_and(|n| ground(n, ctx))
                && !matches!(s.feature, Feature::Floating | Feature::Slot | Feature::Hole)
        };
        for (i, s) in surfaces.iter().enumerate() {
            if !eligible(i) {
                continue;
            }
            let plated = match s.feature {
                Feature::Via(_) => true,
                Feature::Pad(p) => {
                    pads.push(i);
                    ctx.graph.pads[p].plated
                }
                _ => false,
            };
            if plated {
                if let Some(prev) = bridges.insert(s.feature, i) {
                    components.link(prev, i);
                }
            }
            for j in index.query(&s.layer, s.region.iter().flatten().copied()) {
                if j < i && eligible(j) && surfaces[j].net == s.net && s.touches(&surfaces[j]) {
                    components.link(i, j);
                }
            }
        }

        for group in &index.verified_ties {
            let mut conductors = group.iter().copied().filter(|&id| eligible(id));
            if let Some(first) = conductors.next() {
                for id in conductors {
                    components.link(first, id);
                }
            }
        }
        let component = (0..surfaces.len())
            .map(|i| components.root(i))
            .collect::<Vec<_>>();
        let grounded = pads.into_iter().map(|p| component[p]).collect();
        Self {
            component,
            grounded,
        }
    }
}
