use crate::{ComponentRole, DesignGraph, EngineeringValue, PointNm, geometry::Region};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub type Properties = BTreeMap<String, String>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlineWaiver {
    pub rule_ids: Vec<String>,
    pub reason: Option<String>,
}
impl InlineWaiver {
    pub fn from_properties(properties: &Properties) -> Option<Self> {
        let ids = properties
            .get("BoardProof_Ignore")?
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        (!ids.is_empty()).then(|| Self {
            rule_ids: ids.into_iter().collect(),
            reason: properties.get("BoardProof_Ignore_Reason").cloned(),
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectSettings {
    #[serde(default)]
    pub text_variables: Properties,
    #[serde(default)]
    pub bus_aliases: BTreeMap<String, Vec<String>>,
    pub net_classes: BTreeMap<String, Properties>,
    #[serde(default)]
    pub net_class_assignments: BTreeMap<String, Vec<String>>,
    pub net_class_patterns: Vec<(String, String)>,
    pub board_design_settings: Properties,
    pub variants: Vec<String>,
    pub erc_exclusions: Vec<String>,
    pub drc_exclusions: Vec<String>,
    pub custom_rules: Vec<CustomRule>,
}

impl ProjectSettings {
    /// All assigned and pattern-based classes, including the implicit default
    /// for a net with no assignments.
    pub fn net_classes_for(&self, net: &str) -> BTreeSet<&str> {
        let mut classes: BTreeSet<_> = self
            .net_class_assignments
            .get(net)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        classes.extend(
            self.net_class_patterns
                .iter()
                .filter(|(pattern, _)| net_pattern_matches(pattern, net))
                .map(|(_, class)| class.as_str()),
        );
        if classes.is_empty() {
            classes.insert("Default");
        }
        classes
    }
}

// Match '*' and '?' on Unicode characters. Only the last star needs a retry
// position, so matching needs neither recursion nor exponential backtracking.
fn net_pattern_matches(mut pattern: &str, mut net: &str) -> bool {
    let mut star = None;
    while !net.is_empty() {
        match pattern.chars().next() {
            Some('*') => {
                pattern = &pattern[1..];
                star = Some((pattern, net));
            }
            Some(c) if c == '?' || net.starts_with(c) => {
                pattern = &pattern[c.len_utf8()..];
                net = &net[net.chars().next().unwrap().len_utf8()..];
            }
            _ => {
                let Some((retry, tail)) = star else {
                    return false;
                };
                let Some(c) = tail.chars().next() else {
                    return false;
                };
                net = &tail[c.len_utf8()..];
                pattern = retry;
                star = Some((retry, net));
            }
        }
    }
    pattern.trim_matches('*').is_empty()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomRule {
    pub name: String,
    pub condition: Option<String>,
    pub constraints: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SilkscreenItem {
    pub layer: String,
    pub source_line: Option<u32>,
    pub footprint: Option<usize>,
    pub ink: Region,
    #[serde(default)]
    pub filled: bool,
    /// True when uncached text is represented by its layout envelope.
    #[serde(default)]
    pub estimated_text_bounds: bool,
    pub text: Option<String>,
    pub text_height_nm: Option<i64>,
    pub stroke_width_nm: i64,
    pub anchor: Option<PointNm>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Footprint {
    #[serde(default)]
    pub edge_connector: bool,
    #[serde(default)]
    pub dnp: bool,
    pub reference: String,
    pub path: Option<String>,
    pub library_id: String,
    pub uuid: Option<String>,
    pub properties: Properties,
    pub inline_waiver: Option<InlineWaiver>,
    pub board_only: bool,
    pub source_line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Component {
    pub unit: u32,
    pub reference: String,
    pub library_id: String,
    pub instance_path: String,
    pub file: String,
    pub source_line: Option<u32>,
    pub properties: Properties,
    pub inline_waiver: Option<InlineWaiver>,
    pub role: ComponentRole,
    pub value: EngineeringValue,
    #[serde(default)]
    pub exclude_from_bom: bool,
    pub on_board: bool,
    pub fitted: bool,
    pub footprint: Option<usize>,
    pub pins: Vec<Pin>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetNameOrigin {
    Named,
    Generated,
    Unconnected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pin {
    pub number: String,
    pub name: String,
    pub electrical_type: String,
    pub at: PointNm,
    pub no_connect: bool,
    pub net: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_origin: Option<NetNameOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SyncIssue {
    MissingFootprint(String),
    MissingSymbol(String),
    DuplicateFootprint(String),
    ReferenceMismatch {
        board: String,
        schematic: String,
        // Keep the exact pair chosen by path resolution when references collide.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        component: Option<usize>,
    },
    PinMismatch {
        reference: String,
        number: String,
    },
}

/// Match complete paths first, then accept a root-relative suffix only when unique.
/// Multi-unit symbols share a reference and can resolve to the same land pattern.
pub fn link_domains(g: &mut DesignGraph, has_board: bool) {
    for c in &mut g.components {
        c.footprint = None;
    }
    let mut paths = BTreeMap::<&str, Vec<usize>>::new();
    let mut suffixes = BTreeMap::<&str, Vec<usize>>::new();
    let mut refs = BTreeMap::<String, Vec<usize>>::new();
    for (i, c) in g.components.iter().enumerate() {
        if !c.on_board {
            continue;
        }
        let path = c.instance_path.trim_matches('/');
        if !path.is_empty() {
            paths.entry(path).or_default().push(i);
        }
        if let Some((_, suffix)) = path.split_once('/') {
            suffixes.entry(suffix).or_default().push(i);
        }
        refs.entry(c.reference.clone()).or_default().push(i);
    }
    let mut matches = BTreeMap::new();
    let mut claimed = BTreeSet::new();
    let mut issues = BTreeSet::new();
    let both = has_board && !g.schematic_files.is_empty();
    let mut mismatched = BTreeSet::new();
    let mut footprints: Vec<_> = g.footprints.iter().enumerate().collect();
    footprints.sort_by_key(|(_, f)| {
        (
            f.board_only,
            f.path.is_none(),
            &f.reference,
            &f.path,
            &f.uuid,
        )
    });
    for (i, fp) in footprints {
        let selected = match fp.path.as_deref() {
            Some(path) => {
                let path = path.trim_matches('/');
                paths
                    .get(path)
                    .or_else(|| suffixes.get(path))
                    .and_then(|ids| match ids.as_slice() {
                        [id] => Some(*id),
                        _ => {
                            let mut matching = ids
                                .iter()
                                .copied()
                                .filter(|&i| g.components[i].reference == fp.reference);
                            let first = matching.next()?;
                            matching.next().is_none().then_some(first)
                        }
                    })
            }
            None => refs.get(&fp.reference).and_then(|ids| {
                let units: BTreeSet<_> = ids.iter().map(|&i| g.components[i].unit).collect();
                if units.len() != ids.len() {
                    return None;
                }
                ids.iter().copied().min_by_key(|&i| g.components[i].unit)
            }),
        };
        // A mechanical footprint may still have an on-board symbol. It can
        // satisfy that binding, but must never displace an electrical one.
        if fp.board_only
            && (claimed.contains(&fp.reference)
                || selected.is_none_or(|id| g.components[id].reference != fp.reference))
        {
            continue;
        }
        if let Some(id) = selected {
            let reference = &g.components[id].reference;
            if both && reference != &fp.reference {
                issues.insert(SyncIssue::ReferenceMismatch {
                    board: fp.reference.clone(),
                    schematic: reference.clone(),
                    footprint: Some(i),
                    component: Some(id),
                });
                // This path already explains the missing binding. Keep the
                // reference available for the correctly annotated footprint.
                mismatched.insert(reference.clone());
                continue;
            }
            if both && !claimed.insert(reference.clone()) {
                issues.insert(SyncIssue::DuplicateFootprint(reference.clone()));
                continue;
            }
            matches.insert(i, id);
        } else if both {
            issues.insert(SyncIssue::MissingSymbol(fp.reference.clone()));
        }
    }
    let mut expected = BTreeMap::new();
    let mut conflicting = BTreeSet::new();
    let mut generated = BTreeSet::new();
    let mut unconnected = BTreeSet::new();
    let mut board_refs = BTreeMap::new();
    for (&fp, &selected) in &matches {
        let reference = g.components[selected].reference.clone();
        let unit = g.components[selected].unit;
        let mut units = BTreeMap::<u32, usize>::new();
        for &i in &refs[&reference] {
            *units.entry(g.components[i].unit).or_default() += 1;
        }
        for &i in &refs[&reference] {
            if i != selected && (g.components[i].unit == unit || units[&g.components[i].unit] != 1)
            {
                continue;
            }
            let c = &mut g.components[i];
            c.footprint = Some(fp);
            if c.on_board {
                board_refs.insert(fp, reference.clone());
                for p in &c.pins {
                    let key = (reference.clone(), p.number.clone());
                    if expected
                        .insert(key.clone(), Some(p.net.clone()))
                        .is_some_and(|old| old.as_ref() != Some(&p.net))
                    {
                        conflicting.insert(key);
                    }
                    // Older serialized graphs have only the spelling. The reader
                    // records provenance for new graphs, even for generated-looking labels.
                    let origin = p.net_origin.unwrap_or_else(|| {
                        if p.net.starts_with("unconnected-(") || p.net.is_empty() && p.no_connect {
                            NetNameOrigin::Unconnected
                        } else if p.net.starts_with("Net-(") {
                            NetNameOrigin::Generated
                        } else {
                            NetNameOrigin::Named
                        }
                    });
                    match origin {
                        NetNameOrigin::Unconnected => {
                            unconnected.insert(p.net.clone());
                        }
                        NetNameOrigin::Generated => {
                            generated.insert(p.net.clone());
                        }
                        NetNameOrigin::Named => {}
                    }
                }
            }
        }
    }
    if both {
        for c in &g.components {
            if c.on_board && c.footprint.is_none() && !mismatched.contains(&c.reference) {
                issues.insert(SyncIssue::MissingFootprint(c.reference.clone()));
            }
        }
        let mut actual = BTreeMap::new();
        for p in &g.pads {
            if !p.number.is_empty() {
                if let Some(r) = board_refs.get(&p.footprint) {
                    let key = (r.clone(), p.number.clone());
                    if actual
                        .insert(key.clone(), p.net.clone())
                        .is_some_and(|old| old != p.net)
                    {
                        conflicting.insert(key);
                    }
                }
            }
        }
        for key in conflicting {
            expected.remove(&key);
            actual.remove(&key);
            issues.insert(SyncIssue::PinMismatch {
                reference: key.0,
                number: key.1,
            });
        }
        // A bijection between named equivalence classes tolerates generated net names
        // while detecting splits and shorts, including missing and extra pads.
        type Key = (String, String);
        fn groups(map: &BTreeMap<Key, Option<String>>) -> BTreeMap<&str, BTreeSet<&Key>> {
            let mut result = BTreeMap::<_, BTreeSet<_>>::new();
            for (key, net) in map {
                if let Some(n) = net {
                    result.entry(n.as_str()).or_default().insert(key);
                }
            }
            result
        }
        let sch = groups(&expected);
        let pcb = groups(&actual);
        let mut compared = BTreeMap::new();
        for key in expected.keys().chain(actual.keys()) {
            let equal = match (expected.get(key), actual.get(key)) {
                // A footprint-only shield tab or tooling land with no net has
                // no schematic connectivity to compare. A wired extra pad does.
                (None, Some(None)) => true,
                (Some(Some(s)), Some(Some(p))) => *compared.entry((s, p)).or_insert_with(|| {
                    (s == p
                        || generated.contains(s) && p.starts_with("Net-(")
                        || unconnected.contains(s) && p.starts_with("unconnected-("))
                        && sch[s.as_str()] == pcb[p.as_str()]
                }),
                (Some(Some(s)), Some(None)) => {
                    unconnected.contains(s) && sch[s.as_str()].len() == 1
                }
                _ => false,
            };
            if !equal {
                issues.insert(SyncIssue::PinMismatch {
                    reference: key.0.clone(),
                    number: key.1.clone(),
                });
            }
        }
        // Use the PCB spelling for equivalent generated nets so exact-name
        // annotations and per-net lookups share one key across both domains.
        let aliases: BTreeMap<_, _> = compared
            .into_iter()
            .filter(|((s, p), equal)| *equal && s != p)
            .map(|((s, p), _)| (s.as_str(), p.as_str()))
            .collect();
        for pin in g.components.iter_mut().flat_map(|c| &mut c.pins) {
            if let Some(&canonical) = aliases.get(pin.net.as_str()) {
                pin.net = canonical.to_owned();
            }
        }
    }
    g.sync_issues = issues.into_iter().collect();
}
