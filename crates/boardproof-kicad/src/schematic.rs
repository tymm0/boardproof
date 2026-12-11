use crate::{
    KicadLoadError, normalize_posix_path,
    project::{SheetDirectory, read, syntax_error},
    syntax::*,
};
use boardproof_ir::{Component, ComponentRole, DesignGraph, EngineeringValue, Pin, PointNm as P};
use boardproof_sexpr::{Node, ParseError, Span, parse};
use petgraph::unionfind::UnionFind;
use rstar::{AABB, RTree};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

mod bus;
mod hierarchy;
type Result<T> = std::result::Result<T, ParseError>;

/// Coordinates live in one sheet instance. Only explicitly named connections
/// (global labels, power rails, or matching sheet ports) can span instances.
#[derive(Default)]
struct Circuit {
    count: usize,
    bus_members: Vec<(usize, String, String, usize)>,
    bus_port_lanes: Vec<(usize, bus::PortLane, usize, bool)>,
    bus_entries: Vec<(usize, usize)>,
    wire_edges: Vec<(usize, usize)>,
    wire_labels: Vec<(usize, String)>,
    edges: Vec<(usize, usize)>,
    names: BTreeMap<(String, String), usize>,
    candidates: Vec<(usize, u8, String)>,
    pins: Vec<(usize, usize, usize)>,
    multi_unit: BTreeSet<usize>,
}
impl Circuit {
    fn node(&mut self) -> usize {
        let i = self.count;
        self.count += 1;
        i
    }
    fn named(&mut self, scope: &str, name: &str, id: usize) {
        if let Some(other) = self.names.insert((scope.into(), name.into()), id) {
            self.edges.push((id, other));
        }
    }
    fn finish(self, g: &mut DesignGraph) {
        let mut sets = UnionFind::<usize>::new(self.count);
        for &(a, b) in &self.edges {
            sets.union(a, b);
        }
        bus::connect(&self, &mut sets);
        let bus_members: BTreeSet<_> = self.bus_members.iter().map(|m| m.3).collect();
        let mut bus_names = BTreeMap::new();
        let mut local_labels = BTreeMap::new();
        let mut names = BTreeMap::new();
        for (order, (id, rank, name)) in self.candidates.into_iter().enumerate() {
            let root = sets.find_mut(id);
            if rank == 3 {
                local_labels.entry((root, name.clone())).or_insert(order);
            }
            let candidate = (rank, name.matches('/').count(), name);
            if bus_members.contains(&id) {
                bus_names
                    .entry(root)
                    .or_insert_with(Vec::new)
                    .push(candidate.clone());
            }
            let best = names.entry(root).or_insert_with(|| candidate.clone());
            if candidate < *best {
                *best = candidate;
            }
        }
        // A local wire label selecting an identically named bus member inherits
        // the driving bus's sheet qualification, even across a sheet port.
        for (id, buses) in bus_names {
            if let Some((3, _, name)) = names.get_mut(&id) {
                // Prefer a matching local bus member over a wire alias. If two
                // buses meet at this wire, preserve the first local label.
                let driver = buses
                    .iter()
                    .filter_map(|(rank, depth, bus)| {
                        let order = local_labels.get(&(id, bus.clone())).copied();
                        (order.is_some() || bus.rsplit('/').next() == name.rsplit('/').next())
                            .then_some((
                                *rank,
                                *depth,
                                bus.rsplit_once('/').map(|(sheet, _)| sheet),
                                order.unwrap_or(usize::MAX),
                                bus,
                            ))
                    })
                    .min();
                if let Some((_, _, _, _, bus)) = driver {
                    name.clone_from(bus);
                }
            }
        }
        let mut endpoints = BTreeMap::<_, BTreeSet<_>>::new();
        for &(id, c, p) in &self.pins {
            let comp = &g.components[c];
            let pin = &comp.pins[p];
            endpoints
                .entry(sets.find_mut(id))
                .or_default()
                .insert((&comp.reference, &pin.number));
        }
        let counts: BTreeMap<_, _> = endpoints.into_iter().map(|(k, v)| (k, v.len())).collect();
        // An unnamed pin name is only unique within a unit. Include the pad
        // number when two physical nets would otherwise receive the same name.
        let mut generated = BTreeMap::<String, BTreeSet<usize>>::new();
        let mut options = Vec::new();
        for &(id, c, p) in &self.pins {
            let root = sets.find(id);
            if names.contains_key(&root) {
                continue;
            }
            let component = &g.components[c];
            let pin = &component.pins[p];
            let named = !pin.name.is_empty() && pin.name != pin.number;
            let token = if named {
                pin.name.clone()
            } else {
                format!("Pad{}", pin.number)
            };
            let suffix = if self.multi_unit.contains(&c) {
                unit_suffix(component.unit)
            } else {
                String::new()
            };
            let base = format!("{}{suffix}-{token}", component.reference);
            generated.entry(base.clone()).or_default().insert(root);
            options.push((
                root,
                base,
                named,
                pin.number.clone(),
                component.reference.starts_with('#'),
            ));
        }
        for (root, base, named, number, virtual_component) in options {
            let nc = counts[&root] == 1;
            let prefix = if nc { "unconnected" } else { "Net" };
            let suffix = if named && (nc || generated[&base].len() > 1) {
                format!("-Pad{number}")
            } else {
                String::new()
            };
            let rank = if virtual_component {
                8
            } else if named {
                6
            } else {
                7
            };
            let candidate = (rank, 0, format!("{prefix}-({base}{suffix})"));
            let best = names.entry(root).or_insert_with(|| candidate.clone());
            if candidate < *best {
                *best = candidate;
            }
        }
        let mut used: BTreeSet<_> = names
            .values()
            .filter(|n| n.0 < 6)
            .map(|n| n.2.clone())
            .collect();
        for (rank, _, name) in names.values_mut() {
            if *rank >= 6 && !used.insert(name.clone()) {
                let base = name.clone();
                for i in 1.. {
                    *name = format!("{base}_{i}");
                    if used.insert(name.clone()) {
                        break;
                    }
                }
            }
        }
        for (id, c, p) in self.pins {
            let root = sets.find_mut(id);
            let (rank, _, name) = &names[&root];
            let pin = &mut g.components[c].pins[p];
            pin.net = name.clone();
            pin.net_origin = Some(if *rank < 6 {
                boardproof_ir::NetNameOrigin::Named
            } else if counts[&root] == 1 {
                boardproof_ir::NetNameOrigin::Unconnected
            } else {
                boardproof_ir::NetNameOrigin::Generated
            });
        }
    }
}
// A signed i64 coordinate difference can need 65 bits. Compare products
// by sign and unsigned magnitude so the full schematic grid is representable.
fn collinear(a: P, b: P, p: P) -> bool {
    let product = |x: i128, y: i128| {
        let magnitude = x.unsigned_abs() * y.unsigned_abs();
        (magnitude != 0 && ((x < 0) != (y < 0)), magnitude)
    };
    product(
        i128::from(b.x) - i128::from(a.x),
        i128::from(p.y) - i128::from(a.y),
    ) == product(
        i128::from(b.y) - i128::from(a.y),
        i128::from(p.x) - i128::from(a.x),
    )
}
#[derive(Default)]
struct Wiring {
    points: BTreeMap<P, usize>,
    segments: Vec<(P, P)>,
    taps: BTreeSet<P>,
}
impl Wiring {
    fn at(&mut self, p: P, c: &mut Circuit) -> usize {
        *self.points.entry(p).or_insert_with(|| c.node())
    }
    fn wire(&mut self, n: Node<'_, '_>, c: &mut Circuit) -> Result<()> {
        let pts = required(n, "pts")?
            .children()
            .filter(|v| v.is_list("xy"))
            .map(point)
            .collect::<Result<Vec<_>>>()?;
        if pts.len() < 2 {
            return Err(ParseError::at(n.span(), "wire needs two endpoints"));
        }
        for w in pts.windows(2) {
            let a = self.at(w[0], c);
            let b = self.at(w[1], c);
            c.wire_edges.push((a, b));
            c.edges.push((a, b));
            self.segments.push((w[0], w[1]));
        }
        Ok(())
    }
    fn join(&self, c: &mut Circuit, mut joined: impl FnMut(P)) {
        let tree = RTree::bulk_load(self.taps.iter().map(|p| [p.x, p.y]).collect());
        for &(a, b) in &self.segments {
            let bounds = AABB::from_corners([a.x, a.y], [b.x, b.y]);
            for &[x, y] in tree.locate_in_envelope(&bounds) {
                let p = P::new(x, y);
                if collinear(a, b, p) {
                    joined(p);
                    c.wire_edges.push((self.points[&a], self.points[&p]));
                    c.edges.push((self.points[&a], self.points[&p]));
                }
            }
        }
    }
}
struct Sheet {
    file: PathBuf,
    path: String,
    name: String,
    dnp: bool,
    in_bom: bool,
    on_board: bool,
}
fn instance<'d, 'a>(n: Node<'d, 'a>, project: &str, path: &str) -> Option<Node<'d, 'a>> {
    let projects = child(n, "instances")?
        .children()
        .filter(|p| p.is_list("project"));
    projects
        .filter_map(|p| {
            let name = scalar(p, 0)?;
            let entry = p
                .children()
                .find(|v| v.is_list("path") && scalar(*v, 0) == Some(path))?;
            // Retain a renamed project's sole historical record as a fallback.
            Some(((name != project, !name.is_empty(), name), entry))
        })
        .min_by_key(|(priority, _)| *priority)
        .map(|(_, entry)| entry)
}
fn override_for<'d, 'a>(n: Option<Node<'d, 'a>>, variant: &str) -> Option<Node<'d, 'a>> {
    n?.children().find(|v| {
        v.is_list("variant") && value(*v, "name").is_some_and(|s| s.eq_ignore_ascii_case(variant))
    })
}
fn attr(
    n: Node<'_, '_>,
    inst: Option<Node<'_, '_>>,
    over: Option<Node<'_, '_>>,
    key: &str,
    default: bool,
) -> bool {
    over.and_then(|v| value(v, key))
        .or_else(|| inst.and_then(|v| value(v, key)))
        .or_else(|| value(n, key))
        .map_or(default, |v| v == "yes")
}
fn transform(n: Node<'_, '_>, p: P) -> Result<P> {
    let at = required(n, "at")?;
    let origin = point(at)?;
    let (x, y) = (i128::from(p.x), -i128::from(p.y));
    let angle = scalar(at, 2).unwrap_or("0");
    let (degrees, fraction) = angle.split_once('.').unwrap_or((angle, ""));
    let rotation = degrees
        .parse::<i64>()
        .ok()
        .filter(|_| fraction.bytes().all(|d| d == b'0'))
        .map(|degrees| degrees.rem_euclid(360));
    let (mut x, mut y) = match rotation {
        Some(0) => (x, y),
        Some(90) => (y, -x),
        Some(180) => (-x, -y),
        Some(270) => (-y, x),
        _ => {
            return Err(ParseError::at(
                at.span(),
                "expected an orthogonal symbol angle",
            ));
        }
    };
    match value(n, "mirror") {
        Some("x") => y = -y,
        Some("y") => x = -x,
        _ => {}
    }
    let add = |a: i64, b: i128| {
        i64::try_from(i128::from(a) + b)
            .map_err(|_| ParseError::at(at.span(), "pin coordinate overflow"))
    };
    Ok(P::new(add(origin.x, x)?, add(origin.y, y)?))
}
// KiCad 10 can map one logical pin to several physical package pins.
fn pin_numbers(text: &str, span: Span) -> Result<Vec<String>> {
    let Some(group) = text.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Ok(vec![text.into()]);
    };
    let mut numbers = Vec::new();
    for item in group.split(',').map(str::trim) {
        if let Some((a, b)) = item
            .split_once('-')
            .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)))
        {
            if a > b || b - a > 65535 {
                return Err(ParseError::at(span, "invalid stacked pin range"));
            }
            numbers.extend((a..=b).map(|n| n.to_string()));
        } else {
            numbers.push(item.into());
        }
    }
    Ok(numbers)
}
fn unit_suffix(mut unit: u32) -> String {
    let mut letters = Vec::new();
    while unit > 0 {
        unit -= 1;
        letters.push(char::from(b'A' + (unit % 26) as u8));
        unit /= 26;
    }
    letters.into_iter().rev().collect()
}

fn expanded_text(raw: &str, variables: &BTreeMap<String, String>, span: Span) -> Result<String> {
    fn expand(
        input: &str,
        vars: &BTreeMap<String, String>,
        active: &mut Vec<String>,
        out: &mut String,
        budget: &mut usize,
        span: Span,
    ) -> Result<()> {
        let mut rest = input;
        while let Some((prefix, body)) = rest.split_once("${") {
            let Some((key, tail)) = body.split_once('}') else {
                break;
            };
            out.push_str(prefix);
            if let Some(value) = vars.get(key).filter(|_| !active.iter().any(|k| k == key)) {
                if active.len() >= 64 || *budget == 0 || out.len() > 1_048_576 {
                    return Err(ParseError::at(
                        span,
                        "project text variable expansion exceeds limit",
                    ));
                }
                *budget -= 1;
                active.push(key.to_owned());
                expand(value, vars, active, out, budget, span)?;
                active.pop();
            } else {
                out.push_str("${");
                out.push_str(key);
                out.push('}');
            }
            rest = tail;
        }
        out.push_str(rest);
        Ok(())
    }
    let mut expanded = String::new();
    expand(
        raw,
        variables,
        &mut Vec::new(),
        &mut expanded,
        &mut 4096,
        span,
    )?;
    Ok(expanded)
}

fn expanded_label(raw: &str, variables: &BTreeMap<String, String>, span: Span) -> Result<String> {
    Ok(net_text(&expanded_text(raw, variables, span)?))
}

fn sheet_property(n: Node<'_, '_>, name: &str, vars: &BTreeMap<String, String>) -> Result<String> {
    let property = n
        .children()
        .find(|p| {
            p.is_list("property") && scalar(*p, 0).is_some_and(|s| s.eq_ignore_ascii_case(name))
        })
        .ok_or_else(|| ParseError::at(n.span(), format!("missing sheet {name}")))?;
    expanded_text(text_arg(property, 1)?, vars, property.span())
}

fn sheet_file(
    n: Node<'_, '_>,
    parent_file: &Path,
    vars: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    Ok(parent_file
        .parent()
        .unwrap_or(Path::new("."))
        .join(sheet_property(n, "Sheetfile", vars)?))
}

fn net_text(raw: &str) -> String {
    raw.replace("{slash}", "/")
        .replace("{backslash}", "\\")
        .replace("{colon}", ":")
        .replace("{space}", " ")
        .replace("{lbrace}", "{")
        .replace("{rbrace}", "}")
}
// KiCad qualifies a blank local label with the sheet path and this sentinel.
// Keep the raw name for connectivity and for non-label paths such as sheet names.
fn scoped_label(sheet_name: &str, label: &str) -> String {
    let label = if label.is_empty() { "<NO NET>" } else { label };
    format!("{sheet_name}/{label}")
}

fn qualified(sheet: &Sheet, name: &str) -> String {
    format!("{}/{name}", sheet.name)
}
struct Decoder<'a> {
    c: &'a mut Circuit,
    g: &'a mut DesignGraph,
    project: &'a str,
    aliases: &'a bus::Aliases,
    board: bool,
}
impl Decoder<'_> {
    fn symbol(
        &mut self,
        n: Node<'_, '_>,
        sheet: &Sheet,
        libs: &BTreeMap<&str, Node<'_, '_>>,
        w: &mut Wiring,
        ncs: &BTreeSet<P>,
        file_version: u32,
    ) -> Result<()> {
        let lib = text_arg(required(n, "lib_id")?, 0)?;
        let id = value(n, "lib_name").unwrap_or(lib);
        let definition = libs
            .get(id)
            .ok_or_else(|| ParseError::at(n.span(), format!("missing embedded symbol {id}")))?;
        let mut defs = vec![*definition];
        let mut seen = BTreeSet::from([id]);
        while let Some(parent) = value(*defs.last().unwrap(), "extends") {
            if !seen.insert(parent) {
                return Err(ParseError::at(n.span(), "circular symbol inheritance"));
            }
            let inherited = libs
                .get(parent)
                .or_else(|| {
                    lib.split_once(':')
                        .and_then(|(prefix, _)| libs.get(format!("{prefix}:{parent}").as_str()))
                })
                .ok_or_else(|| ParseError::at(n.span(), "missing base symbol"))?;
            defs.push(*inherited);
        }
        let inst = instance(n, self.project, &sheet.path);
        let over = override_for(inst, &self.g.metadata.variant);
        let mut props = properties(n);
        if let Some(v) = over {
            for f in v.children().filter(|v| v.is_list("field")) {
                props.insert(
                    text_arg(required(f, "name")?, 0)?.into(),
                    text_arg(required(f, "value")?, 0)?.into(),
                );
            }
        }
        let reference = inst
            .and_then(|v| value(v, "reference"))
            .or_else(|| props.get("Reference").map(String::as_str))
            .unwrap_or("?")
            .to_owned();
        let power = defs.iter().find_map(|&v| child(v, "power"));
        if power.is_some() {
            if let Some(value) = props.get_mut("Value") {
                *value = expanded_label(value, &self.g.settings.text_variables, n.span())?;
            }
        }
        let val = props.get("Value").cloned().unwrap_or_default();
        let on_board = sheet.on_board
            && attr(n, inst, over, "on_board", true)
            && power.is_none()
            && !reference.starts_with('#');
        let role = ComponentRole::classify(&reference, lib);
        let unit = inst
            .and_then(|v| value(v, "unit"))
            .or_else(|| value(n, "unit"))
            .unwrap_or("1");
        let mut comp = Component {
            unit: unit
                .parse()
                .map_err(|_| ParseError::at(n.span(), "invalid symbol unit"))?,
            inline_waiver: boardproof_ir::InlineWaiver::from_properties(&props),
            value: EngineeringValue::parse(&val, role, &props),
            role,
            library_id: lib.into(),
            file: normalize_posix_path(&sheet.file),
            source_line: n.span().line.try_into().ok(),
            instance_path: format!("{}/{}", sheet.path, text_arg(required(n, "uuid")?, 0)?),
            properties: props,
            reference,
            on_board,
            exclude_from_bom: !sheet.in_bom || !attr(n, inst, over, "in_bom", true),
            fitted: !sheet.dnp && !attr(n, inst, over, "dnp", false) && (on_board || !self.board),
            footprint: None,
            pins: vec![],
        };
        let style = value(n, "body_style")
            .or_else(|| value(n, "convert"))
            .unwrap_or("1");
        let selected_functions: BTreeMap<_, _> = n
            .children()
            .filter(|v| v.is_list("pin"))
            .filter_map(|pin| Some((scalar(pin, 0)?, value(pin, "alternate")?)))
            .collect();
        let mut by_number = BTreeMap::<String, Vec<usize>>::new();
        for def in defs.iter().rev() {
            for body in def.children().filter(|v| v.is_list("symbol")) {
                let mut suffix = text_arg(body, 0)?.rsplit('_');
                let (Some(st), Some(u)) = (suffix.next(), suffix.next()) else {
                    continue;
                };
                if u.parse::<u32>().is_ok_and(|v| v > 1) {
                    self.c.multi_unit.insert(self.g.components.len());
                }
                if (unit != "0" && u != "0" && u != unit) || (st != "0" && st != style) {
                    continue;
                }
                for pin in body.children().filter(|v| v.is_list("pin")) {
                    let p = transform(n, point(required(pin, "at")?)?)?;
                    let number = text_arg(required(pin, "number")?, 0)?;
                    let function = selected_functions.get(number).and_then(|selected| {
                        pin.children()
                            .find(|v| v.is_list("alternate") && scalar(*v, 0) == Some(*selected))
                    });
                    let name = match function
                        .and_then(|v| scalar(v, 0))
                        .or_else(|| value(pin, "name"))
                    {
                        // Older schematics use a tilde to encode an empty pin name.
                        Some("~") if file_version < 20250318 => "",
                        other => other.unwrap_or(""),
                    };
                    let kind = match function {
                        Some(alt) => text_arg(alt, 1)?,
                        None => text_arg(pin, 0)?,
                    };
                    let hidden = value(pin, "hide") == Some("yes")
                        || pin.children().any(|v| v.text() == Some("hide"));
                    let expanded;
                    let name = if kind == "power_in" && (hidden || power.is_some()) {
                        expanded =
                            expanded_label(name, &self.g.settings.text_variables, pin.span())?;
                        &expanded
                    } else {
                        name
                    };
                    // Stacked NC pins occupy a common symbol coordinate without
                    // forming an electrical connection.
                    let id = if kind == "no_connect" {
                        self.c.node()
                    } else {
                        w.at(p, self.c)
                    };
                    if let Some(power) = power.filter(|_| kind == "power_in") {
                        let local = scalar(power, 0) == Some("local");
                        let rail = if val.is_empty() { name } else { &val };
                        self.c.named(&sheet.path, rail, id);
                        if !local {
                            self.c.named("", rail, id);
                        }
                        self.c.candidates.push((
                            id,
                            if local { 3 } else { 1 },
                            if local {
                                qualified(sheet, rail)
                            } else {
                                rail.into()
                            },
                        ));
                    } else if kind == "power_in" && hidden && !name.is_empty() {
                        self.c.named("", name, id);
                        self.c.candidates.push((id, 2, name.into()));
                    }
                    let nc = kind == "no_connect" || ncs.contains(&p);
                    for number in pin_numbers(number, pin.span())? {
                        by_number.entry(number.clone()).or_default().push(id);
                        self.c
                            .pins
                            .push((id, self.g.components.len(), comp.pins.len()));
                        comp.pins.push(Pin {
                            number,
                            name: name.into(),
                            electrical_type: kind.into(),
                            at: p,
                            no_connect: nc,
                            net: String::new(),
                            net_origin: None,
                        });
                    }
                }
            }
        }
        for def in &defs {
            if value(*def, "duplicate_pin_numbers_are_jumpers") == Some("yes") {
                for (num, ids) in &by_number {
                    for &id in ids {
                        self.c.named(
                            &format!("jumper:{}:{}", self.project, comp.reference),
                            num,
                            id,
                        );
                    }
                }
            }
            if let Some(groups) = child(*def, "jumper_pin_groups") {
                for (i, group) in groups.children().skip(1).enumerate() {
                    for num in group.children().filter_map(Node::text) {
                        for &id in by_number.get(num).into_iter().flatten() {
                            self.c.named(
                                &format!("jumpergroup:{}:{}", self.project, comp.reference),
                                &i.to_string(),
                                id,
                            );
                        }
                    }
                }
            }
        }
        self.g.components.push(comp);
        Ok(())
    }

    fn sheet(
        &mut self,
        doc: &boardproof_sexpr::Document<'_>,
        mut sheet: Sheet,
        next: &mut Vec<Sheet>,
    ) -> Result<()> {
        let mut roots = doc.roots();
        let root = roots
            .next()
            .filter(|v| v.is_list("kicad_sch"))
            .ok_or_else(|| ParseError::at(Span::new(1, 1, 0), "expected (kicad_sch ...)"))?;
        if let Some(n) = roots.next() {
            return Err(ParseError::at(
                n.span(),
                "unexpected expression after schematic",
            ));
        }
        let (file_version, major) = file_version(root)?;
        if major == "7" {
            self.g.warnings.push(format!(
                "{} uses the KiCad 7 schematic format (best effort)",
                normalize_posix_path(&sheet.file)
            ));
        }
        if self.g.metadata.kicad_version_detected == "unknown" {
            self.g.metadata.kicad_version_detected = major.into();
        }
        if sheet.path.is_empty() {
            sheet.path = format!("/{}", text_arg(required(root, "uuid")?, 0)?);
        }
        let libs = child(root, "lib_symbols")
            .into_iter()
            .flat_map(|l| l.children())
            .filter(|v| v.is_list("symbol"))
            .map(|v| Ok((text_arg(v, 0)?, v)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut w = Wiring::default();
        let mut buses = bus::Buses::read(root, self.c, self.aliases)?;
        let no_connect = root
            .children()
            .filter(|n| n.is_list("no_connect"))
            .map(|n| point(required(n, "at")?))
            .collect::<Result<BTreeSet<_>>>()?;
        for n in root.children() {
            match tag(n) {
                "wire" => w.wire(n, self.c)?,
                "junction" => {
                    let p = point(required(n, "at")?)?;
                    w.at(p, self.c);
                    w.taps.insert(p);
                    buses.junction(p, self.c);
                }
                "symbol" => self.symbol(n, &sheet, &libs, &mut w, &no_connect, file_version)?,
                "label" | "global_label" | "hierarchical_label" => {
                    let p = point(required(n, "at")?)?;
                    let name =
                        expanded_label(text_arg(n, 0)?, &self.g.settings.text_variables, n.span())?;
                    let name = name.as_str();
                    let scoped = tag(n) != "global_label";
                    let rank = match tag(n) {
                        "global_label" => 0,
                        "label" => 3,
                        _ => 4,
                    };
                    let names = buses.label(p, name, self.c, n.span(), false)?;
                    if names.is_none() {
                        let id = w.at(p, self.c);
                        self.c.wire_labels.push((id, name.to_owned()));
                        w.taps.insert(p);
                    }
                    for (member, id) in
                        names.unwrap_or_else(|| vec![(name.into(), w.at(p, self.c))])
                    {
                        self.c.named(&sheet.path, &member, id);
                        if n.is_list("hierarchical_label") {
                            self.c.named(&format!("port{}", sheet.path), &member, id);
                        }
                        if !scoped {
                            self.c.named("", &member, id);
                        }
                        self.c.candidates.push((
                            id,
                            rank,
                            if scoped {
                                scoped_label(&sheet.name, &member)
                            } else {
                                member
                            },
                        ));
                    }
                }
                "sheet" => {
                    let vars = &self.g.settings.text_variables;
                    let file = sheet_file(n, &sheet.file, vars)?;
                    let path = format!("{}/{}", sheet.path, text_arg(required(n, "uuid")?, 0)?);
                    let name = qualified(&sheet, &sheet_property(n, "Sheetname", vars)?);
                    for pin in n.children().filter(|v| v.is_list("pin")) {
                        let p = point(required(pin, "at")?)?;
                        let port = expanded_label(
                            text_arg(pin, 0)?,
                            &self.g.settings.text_variables,
                            pin.span(),
                        )?;
                        let port = port.as_str();
                        let members = buses
                            .label(p, port, self.c, pin.span(), true)?
                            .unwrap_or_else(|| {
                                w.taps.insert(p);
                                vec![(port.into(), w.at(p, self.c))]
                            });
                        for (member, id) in members {
                            self.c.named(&format!("port{path}"), &member, id);
                            self.c.candidates.push((id, 5, format!("{name}/{member}")));
                        }
                    }
                    let inst = instance(n, self.project, &sheet.path);
                    let over = override_for(inst, &self.g.metadata.variant);
                    next.push(Sheet {
                        file,
                        path,
                        name,
                        dnp: sheet.dnp || attr(n, inst, over, "dnp", false),
                        in_bom: sheet.in_bom && attr(n, inst, over, "in_bom", true),
                        on_board: sheet.on_board && attr(n, inst, over, "on_board", true),
                    });
                }
                _ => {}
            }
        }
        w.join(self.c, |_| {});
        buses.finish(&w, self.c);
        Ok(())
    }
}

pub(super) fn load(
    directory: &SheetDirectory<'_>,
    roots: BTreeMap<PathBuf, String>,
    project: &str,
    board: bool,
    g: &mut DesignGraph,
) -> std::result::Result<(), KicadLoadError> {
    let mut todo: Vec<_> = roots
        .into_iter()
        .rev()
        .map(|(file, name)| Sheet {
            file,
            path: String::new(),
            name: if name.is_empty() {
                name
            } else {
                format!("/{name}")
            },
            dnp: false,
            in_bom: true,
            on_board: true,
        })
        .collect();
    if todo.is_empty() {
        return Ok(());
    }
    // Documents borrow their source buffers. Give each distinct file one
    // stable slot, subject to the same upper bound as sheet instances.
    let mut sources = vec![String::new(); hierarchy::INSTANCE_LIMIT];
    let mut slots = sources.iter_mut();
    let hierarchy = hierarchy::Hierarchy::read(
        directory,
        &todo,
        &g.settings,
        |canonical, file| {
            let slot = slots
                .next()
                .expect("unique sheet count checked before reading");
            *slot = read(canonical)?;
            parse(slot).map_err(|e| syntax_error(file, e))
        },
        hierarchy::INSTANCE_LIMIT,
    )?;
    let mut c = Circuit::default();
    let mut files = BTreeSet::new();
    while let Some(mut sheet) = todo.pop() {
        let (file, doc) = &hierarchy.files[hierarchy.references[&sheet.file]];
        sheet.file = file.clone();
        files.insert(normalize_posix_path(file));
        Decoder {
            c: &mut c,
            g,
            project,
            aliases: &hierarchy.aliases,
            board,
        }
        .sheet(doc, sheet, &mut todo)
        .map_err(|e| syntax_error(file, e))?;
    }
    g.schematic_files = files.into_iter().collect();
    c.finish(g);
    Ok(())
}

// Decode a single document without following paths supplied by a fuzz input.
#[cfg(feature = "fuzzing")]
pub(super) fn decode_sheet(source: &str) -> Result<()> {
    let doc = parse(source)?;
    let mut graph = DesignGraph::default();
    let mut circuit = Circuit::default();
    let sheet = Sheet {
        file: "input.kicad_sch".into(),
        path: String::new(),
        name: String::new(),
        dnp: false,
        in_bom: true,
        on_board: true,
    };
    Decoder {
        c: &mut circuit,
        g: &mut graph,
        project: "input",
        aliases: &BTreeMap::new(),
        board: false,
    }
    .sheet(&doc, sheet, &mut Vec::new())?;
    circuit.finish(&mut graph);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_local_label_retains_its_sheet_in_the_net_name() {
        assert_eq!(scoped_label("", ""), "/<NO NET>");
        assert_eq!(scoped_label("/analog", ""), "/analog/<NO NET>");
        assert_eq!(scoped_label("/analog", "CLK"), "/analog/CLK");
    }

    #[test]
    fn variable_expansion_handles_nested_unknown_and_cyclic_values() {
        let vars = BTreeMap::from([
            ("NET".into(), "${RAIL}{slash}P".into()),
            ("RAIL".into(), "SUPPLY".into()),
            ("LOOP".into(), "${LOOP}".into()),
        ]);
        assert_eq!(
            expanded_label("${NET}-${MISSING}-${LOOP}", &vars, Span::new(1, 1, 0)).unwrap(),
            "SUPPLY/P-${MISSING}-${LOOP}"
        );
    }

    #[test]
    fn schematic_pin_rotation_and_mirrors_use_y_down() {
        for (angle, mirror, expected) in [
            (0, "", P::new(11_000_000, 18_000_000)),
            (90, "", P::new(8_000_000, 19_000_000)),
            (90, "(mirror x)", P::new(8_000_000, 21_000_000)),
            (270, "(mirror y)", P::new(8_000_000, 21_000_000)),
        ] {
            let source = format!("(symbol (at 10 20 {angle}) {mirror})");
            let doc = parse(&source).unwrap();
            assert_eq!(
                transform(doc.roots().next().unwrap(), P::new(1_000_000, 2_000_000)).unwrap(),
                expected
            );
        }
        assert!(collinear(
            P::new(i64::MIN, i64::MIN),
            P::new(i64::MAX, i64::MAX),
            P::new(1, 1)
        ));
    }
}
