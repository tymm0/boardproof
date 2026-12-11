use super::*;

pub(super) type Aliases = BTreeMap<String, Vec<String>>;
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct PortLane {
    first: u32,
    last: u32,
    index: u32,
}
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
fn vector(name: &str) -> Option<(&str, &str, &str, &str)> {
    // A whole vector may be active-low, e.g. ~{BE[0..3]} expands to ~{BE0}, ...
    let (body, suffix) = if name.starts_with("~{") && name.ends_with("]}") {
        (&name[..name.len() - 1], "}")
    } else {
        (name, "")
    };
    let (base, range) = body.strip_suffix(']')?.rsplit_once('[')?;
    let (a, b) = range.split_once("..")?;
    let index = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (!base.is_empty() && index(a) && index(b)).then_some((base, a, b, suffix))
}

fn group_members(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0_usize;
    text.split(move |ch: char| {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0 && (ch == ',' || ch.is_whitespace())
    })
    .filter(|term| !term.is_empty())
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
    fn expand(&self, name: &str, span: Span) -> Result<Vec<String>> {
        let mut todo = vec![(String::new(), name, BTreeSet::new())];
        let mut out = BTreeSet::new();
        let error = |s| ParseError::at(span, s);
        while let Some((prefix, term, mut active)) = todo.pop() {
            if let Some((group, inside)) = group(term) {
                let prefix = if group.is_empty() {
                    prefix
                } else {
                    format!("{prefix}{group}.")
                };
                for member in group_members(inside) {
                    todo.push((prefix.clone(), member, active.clone()));
                }
            } else if let Some(members) = self.aliases.get(term) {
                if !active.insert(term) {
                    return Err(error("circular bus alias"));
                }
                for member in members {
                    todo.push((prefix.clone(), member, active.clone()));
                }
            } else if let Some((base, lo, hi, suffix)) = vector(term) {
                let lo = lo.parse::<u32>().map_err(|_| error("invalid bus index"))?;
                let hi = hi.parse::<u32>().map_err(|_| error("invalid bus index"))?;
                if hi.abs_diff(lo) > 65535 {
                    return Err(error("bus range exceeds supported width"));
                }
                for n in lo.min(hi)..=lo.max(hi) {
                    out.insert(format!("{prefix}{base}{n}{suffix}"));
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
        span: Span,
        sheet_pin: bool,
    ) -> Result<Option<Vec<(String, usize)>>> {
        let group = group(name);
        if group.is_none() && vector(name).is_none() {
            return Ok(None);
        }
        let bus = self.wiring.at(p, c);
        self.wiring.taps.insert(p);
        let mut result = vec![];
        let port = vector(name).and_then(|(prefix, a, b, suffix)| {
            let a = a.parse::<u32>().ok()?;
            let b = b.parse::<u32>().ok()?;
            Some((prefix, a.min(b), a.max(b), suffix))
        });
        for member in self.expand(name, span)? {
            let id = c.node();
            // Two wired sheet ports can rename a vector across the hierarchy.
            // Ordinary labels on the trunk always retain the full signal name.
            if let Some((prefix, first, last, suffix)) = port {
                let index = member
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(suffix))
                    .ok_or_else(|| ParseError::at(span, "invalid bus member"))?
                    .parse()
                    .map_err(|_| ParseError::at(span, "invalid port index"))?;
                c.bus_port_lanes
                    .push((bus, PortLane { first, last, index }, id, sheet_pin));
            }
            let key = if let Some((prefix, _)) = group {
                member
                    .strip_prefix(prefix)
                    .unwrap_or(&member)
                    .trim_start_matches('.')
                    .to_owned()
            } else {
                member.clone()
            };
            c.bus_members.push((bus, key, member.clone(), id));
            result.push((member, id));
        }
        Ok(Some(result))
    }
    pub fn finish(self, w: &Wiring, c: &mut Circuit) {
        let mut on_bus = BTreeSet::new();
        self.wiring.join(c, |point| {
            on_bus.insert(point);
        });
        for (a, b) in self.entries {
            if on_bus.contains(&a) && on_bus.contains(&b) {
                c.edges
                    .push((self.wiring.points[&a], self.wiring.points[&b]));
                continue;
            }
            for (bus, wire) in [(a, b), (b, a)] {
                if let Some(&id) = w.points.get(&wire).filter(|_| on_bus.contains(&bus)) {
                    c.bus_entries.push((self.wiring.points[&bus], id));
                }
            }
        }
    }
}

pub(super) fn connect(c: &Circuit, sets: &mut UnionFind<usize>) {
    let mut members = BTreeMap::new();
    let mut labels = BTreeMap::new();
    let mut ports = BTreeMap::new();
    for (bus, lane, id, _) in c.bus_port_lanes.iter().filter(|v| v.3) {
        if let Some(other) = ports.insert((sets.find(*bus), lane), *id) {
            sets.union(*id, other);
        }
    }
    // A trunk label can rename a vector at a sheet pin. Do not short two
    // unrelated equal-width labels on a trunk without a corresponding port.
    for (bus, lane, id, _) in c.bus_port_lanes.iter().filter(|v| !v.3) {
        if let Some(&other) = ports.get(&(sets.find(*bus), lane)) {
            sets.union(*id, other);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_low_vectors_and_trunk_renaming_preserve_lane_identity() {
        let doc = parse("(kicad_sch)").unwrap();
        let mut c = Circuit::default();
        let aliases = BTreeMap::new();
        let mut buses = Buses::read(doc.roots().next().unwrap(), &mut c, &aliases).unwrap();
        let p = P::new(0, 0);
        let span = Span::new(1, 1, 0);
        let port = buses
            .label(p, "D[0..1]", &mut c, span, true)
            .unwrap()
            .unwrap();
        let trunk = buses
            .label(p, "DCMI_D[0..1]", &mut c, span, false)
            .unwrap()
            .unwrap();
        let other = buses
            .label(p, "~{BE[0..3]}", &mut c, span, false)
            .unwrap()
            .unwrap();
        assert_eq!(other[0].0, "~{BE0}");
        let mut sets = UnionFind::new(c.count);
        connect(&c, &mut sets);
        assert!(sets.equiv(trunk[0].1, port[0].1));
        assert!(!sets.equiv(trunk[0].1, port[1].1));
        assert!(!sets.equiv(trunk[0].1, other[0].1));
    }

    #[test]
    fn nested_members_and_bus_splices_preserve_lanes() {
        let original =
            include_str!("../../../../tests/fixtures/compat/kicad9_harness_buses/main.kicad_sch");
        // A diagonal bus-to-bus splice joins two actual bus segments at interior points.
        let source = original.replace(
            "(sheet_instances",
            "(bus_entry (at 50 32) (size 5 5)) (sheet_instances",
        );
        let doc = parse(&source).unwrap();
        let mut c = Circuit::default();
        let aliases = BTreeMap::new();
        let mut buses = Buses::read(doc.roots().next().unwrap(), &mut c, &aliases).unwrap();
        let span = Span::new(1, 1, 0);
        let members = |b: &mut Buses<'_>, c: &mut Circuit, x, y, name| {
            b.label(P::new(x * 1_000_000, y * 1_000_000), name, c, span, false)
                .unwrap()
                .unwrap()
        };
        let near = members(&mut buses, &mut c, 50_i64, 30_i64, "SYS{I2C{SDA, SCL}}");
        let far = members(&mut buses, &mut c, 55, 40, "EXT{I2C{SDA, SCL}}");
        assert_eq!(near[0].0, "SYS.I2C.SCL");
        assert_eq!(near[1].0, "SYS.I2C.SDA");
        let port_a = buses
            .label(
                P::new(50_000_000, 30_000_000),
                "AD[0..3]",
                &mut c,
                span,
                true,
            )
            .unwrap()
            .unwrap();
        let port_b = buses
            .label(
                P::new(55_000_000, 40_000_000),
                "N64_AD[3..0]",
                &mut c,
                span,
                true,
            )
            .unwrap()
            .unwrap();
        buses.finish(&Wiring::default(), &mut c);
        let mut sets = UnionFind::new(c.count);
        for &(a, b) in &c.edges {
            sets.union(a, b);
        }
        connect(&c, &mut sets);
        assert!(sets.equiv(near[0].1, far[0].1));
        assert!(sets.equiv(near[1].1, far[1].1));
        assert!(!sets.equiv(near[0].1, far[1].1));
        for (index, (_, a)) in port_a.iter().enumerate() {
            assert!(sets.equiv(*a, port_b[index].1));
        }
    }
}
