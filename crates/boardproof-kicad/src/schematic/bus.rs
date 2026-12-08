use super::*;

pub(super) type Aliases = BTreeMap<String, Vec<String>>;
pub(super) struct Buses<'a> {
    wiring: Wiring,
    aliases: &'a Aliases,
    entries: Vec<(P, P)>,
}
// Ignore KiCad rich-text markup when locating the outer group delimiter.
fn group(name: &str) -> Option<(&str, &str)> {
    let end = name.strip_suffix('}')?;
    let mut depth = 0;
    for (i, ch) in end.char_indices() {
        match ch {
            '{' if depth == 0 && !end[..i].ends_with(['~', '^', '_', '$']) => {
                return Some((&end[..i], &end[i + 1..]));
            }
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ => {}
        }
    }
    None
}
impl<'a> Buses<'a> {
    pub fn read(root: Node<'_, '_>, c: &mut Circuit, aliases: &'a Aliases) -> Result<Self> {
        let mut wiring = Wiring::default();
        let mut entries = vec![];
        for n in root.children() {
            match tag(n) {
                "bus" => wiring.wire(n, c)?,
                "bus_entry" => {
                    let a = point(required(n, "at")?)?;
                    let size = point(required(n, "size")?)?;
                    let overflow = || ParseError::at(n.span(), "bus entry coordinate overflow");
                    entries.push((
                        a,
                        P::new(
                            a.x.checked_add(size.x).ok_or_else(overflow)?,
                            a.y.checked_add(size.y).ok_or_else(overflow)?,
                        ),
                    ));
                }
                _ => {}
            }
        }
        let mut this = Self {
            wiring,
            aliases,
            entries,
        };
        for &(a, b) in &this.entries {
            for p in [a, b] {
                this.wiring.at(p, c);
                this.wiring.taps.insert(p);
            }
        }
        Ok(this)
    }
    pub fn junction(&mut self, p: P, c: &mut Circuit) {
        self.wiring.at(p, c);
        self.wiring.taps.insert(p);
    }
    pub fn is_bus_label(&self, name: &str) -> bool {
        group(name).is_some()
            || (name.contains('[') && name.contains("..") && name.ends_with(']'))
            || self.aliases.contains_key(name)
    }
    fn expand(&self, name: &str) -> Result<Vec<String>> {
        let mut todo = vec![(String::new(), name, BTreeSet::new())];
        let mut out = BTreeSet::new();
        let error = |s| ParseError::at(Span::new(1, 1, 0), s);
        while let Some((prefix, term, mut active)) = todo.pop() {
            if let Some((group, inside)) = group(term) {
                let prefix = if group.is_empty() {
                    prefix
                } else {
                    format!("{prefix}{group}.")
                };
                for member in inside
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|v| !v.is_empty())
                {
                    todo.push((prefix.clone(), member, active.clone()));
                }
            } else if let Some(members) = self.aliases.get(term) {
                if !active.insert(term) {
                    return Err(error("circular bus alias"));
                }
                for member in members {
                    todo.push((prefix.clone(), member, active.clone()));
                }
            } else if let Some((base, range)) = term
                .strip_suffix(']')
                .and_then(|s| s.split_once('['))
                .filter(|(_, r)| r.contains(".."))
            {
                let (lo, hi) = range.split_once("..").unwrap();
                let lo = lo.parse::<u32>().map_err(|_| error("invalid bus index"))?;
                let hi = hi.parse::<u32>().map_err(|_| error("invalid bus index"))?;
                if hi.abs_diff(lo) > 65535 {
                    return Err(error("bus range exceeds supported width"));
                }
                for n in lo.min(hi)..=lo.max(hi) {
                    out.insert(format!("{prefix}{base}{n}"));
                }
            } else {
                out.insert(format!("{prefix}{term}"));
            }
        }
        Ok(out.into_iter().collect())
    }
    pub fn label(
        &mut self,
        p: P,
        name: &str,
        c: &mut Circuit,
    ) -> Result<Option<Vec<(String, usize)>>> {
        if !self.is_bus_label(name) {
            return Ok(None);
        }
        let bus = self.wiring.at(p, c);
        self.wiring.taps.insert(p);
        let mut result = vec![];
        for member in self.expand(name)? {
            let id = c.node();
            let key = if let Some((prefix, _)) = group(name) {
                member
                    .strip_prefix(prefix)
                    .unwrap_or(&member)
                    .trim_start_matches('.')
                    .to_owned()
            } else if let Some((first, index)) = name
                .strip_suffix(']')
                .and_then(|s| s.split_once('['))
                .and_then(|(prefix, range)| {
                    let (a, b) = range.split_once("..")?;
                    let first = a.parse::<u32>().ok()?.min(b.parse().ok()?);
                    let index = member.strip_prefix(prefix)?.parse::<u32>().ok()?;
                    Some((first, index))
                })
            {
                index
                    .checked_sub(first)
                    .ok_or_else(|| ParseError::at(Span::new(1, 1, 0), "invalid bus index"))?
                    .to_string()
            } else {
                member.clone()
            };
            c.bus_members.push((bus, key, member.clone(), id));
            result.push((member, id));
        }
        Ok(Some(result))
    }
    pub fn finish(self, w: &Wiring, c: &mut Circuit) {
        self.wiring.join(c);
        for (a, b) in self.entries {
            for (bus, wire) in [(a, b), (b, a)] {
                if let Some(&id) = w.points.get(&wire) {
                    c.bus_entries.push((self.wiring.points[&bus], id));
                }
            }
        }
    }
}

pub(super) fn connect(c: &Circuit, sets: &mut UnionFind<usize>) {
    let mut members = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for (bus, key, name, id) in &c.bus_members {
        let root = sets.find(*bus);
        if let Some(previous) = members.insert((root, key), *id) {
            sets.union(*id, previous);
        }
        labels.insert((root, name.as_str()), *id);
    }
    // Only labels on the physical wire attached to this entry select a
    // member. A name acquired through a different sheet cannot select it.
    let mut physical = UnionFind::<usize>::new(c.count);
    for &(a, b) in &c.wire_edges {
        physical.union(a, b);
    }
    let mut wire_names = BTreeMap::<_, Vec<_>>::new();
    for (id, name) in &c.wire_labels {
        wire_names
            .entry(physical.find(*id))
            .or_default()
            .push(name.as_str());
    }
    let mut joins = vec![];
    for &(bus, wire) in &c.bus_entries {
        for &name in wire_names.get(&physical.find(wire)).into_iter().flatten() {
            if let Some(&id) = labels.get(&(sets.find(bus), name)) {
                joins.push((wire, id));
            }
        }
    }
    for (a, b) in joins {
        sets.union(a, b);
    }
}
