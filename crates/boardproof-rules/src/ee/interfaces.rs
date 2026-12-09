use super::*;
use layout::Routes;
use petgraph::unionfind::UnionFind;

/// Eliminate internal nodes of the local passive resistor network. Ground nets
/// are boundary terminals; never traverse into unrelated loads through ground.
fn resistance(c: &Circuit<'_>, start: &str) -> Option<f64> {
    if c.ground(start) {
        return Some(0.);
    }
    let mut nodes = BTreeMap::from([(start, 1usize)]);
    let mut stack = vec![start];
    let mut seen = BTreeSet::new();
    let mut edges = vec![];
    while let Some(n) = stack.pop() {
        for d in c.attached(n).filter(|d| d.c.role == Role::Resistor) {
            let [a_pin, b_pin] = d.pins.as_slice() else {
                continue;
            };
            let (Some(r), Some(other)) = (d.c.value.resistance_ohm, d.other(n)) else {
                continue;
            };
            if !seen.insert((&d.c.reference, d.c.unit, &a_pin.number, &b_pin.number)) {
                continue;
            }
            let a = nodes[n];
            let b = if c.ground(other) {
                0
            } else {
                if c.power(other) {
                    continue;
                }
                let next = nodes.len() + 1;
                *nodes.entry(other).or_insert_with(|| {
                    stack.push(other);
                    next
                })
            };
            edges.push((a, b, r));
        }
    }
    let mut shorts = UnionFind::new(nodes.len() + 1);
    for &(a, b, r) in &edges {
        if r == 0. {
            shorts.union(a, b);
        }
    }
    let source = shorts.find(1);
    let ground = shorts.find(0);
    if source == ground {
        return Some(0.);
    }
    let mut links = vec![BTreeMap::<usize, f64>::new(); nodes.len() + 1];
    fn connect(links: &mut [BTreeMap<usize, f64>], a: usize, b: usize, g: f64) {
        if a != b {
            *links[a].entry(b).or_default() += g;
            *links[b].entry(a).or_default() += g;
        }
    }
    for (a, b, r) in edges {
        if r > 0. {
            connect(&mut links, shorts.find(a), shorts.find(b), 1. / r)
        }
    }
    for i in 0..links.len() {
        if i == ground || i == source {
            continue;
        }
        let row: Vec<_> = std::mem::take(&mut links[i]).into_iter().collect();
        let sum: f64 = row.iter().map(|v| v.1).sum();
        for (j, &(a, ga)) in row.iter().enumerate() {
            links[a].remove(&i);
            for &(b, gb) in &row[j + 1..] {
                connect(&mut links, a, b, ga / sum * gb)
            }
        }
    }
    links[source].get(&ground).map(|g| 1. / g)
}
fn cc(ctx: &AnalysisContext<'_>, c: &Circuit<'_>, d: &Device<'_>, out: &mut Vec<Diagnostic>) {
    let pins = [d.named(&["CC1"]), d.named(&["CC2"])];
    let nets: Vec<_> = pins.iter().flatten().map(|p| p.net.as_str()).collect();
    let shared = nets.len() == 2 && nets[0] == nets[1];
    let config = ctx.config.components.get(&d.c.reference);
    if shared {
        let mut diag = finding(
            "EE-003",
            "shared_cc",
            d.c,
            &nets,
            format!(
                "{} shorts CC1 and CC2 together on {}.",
                d.c.reference, nets[0]
            ),
        );
        label(&mut diag, "connector_ref", &d.c.reference);
        diag.metrics
            .insert("cc_shared".into(), MetricValue::Bool(true));
        out.push(diag);
        return;
    }
    if config.and_then(|v| v.usb_c_role).is_some_and(|r| {
        matches!(
            r,
            boardproof_config::UsbCRole::Source | boardproof_config::UsbCRole::Drp
        )
    }) {
        return;
    }
    if let [a, b] = nets.as_slice() {
        if c.attached(a).any(|ic| {
            let identity = ic.identity();
            let controller = [
                "PD_CONTROLLER",
                "PD CONTROLLER",
                "USB_PD",
                "USB-PD",
                "STUSB",
                "FUSB",
                "TPS257",
                "TPS6598",
                "CYPD",
                "TUSB32",
                "HUSB",
                "CH224",
            ]
            .iter()
            .any(|k| identity.contains(k));
            ic.c.role == Role::Ic
                && controller
                && ic
                    .named(&["CC1"])
                    .zip(ic.named(&["CC2"]))
                    .is_some_and(|(p, q)| {
                        (p.net == *a && q.net == *b) || (p.net == *b && q.net == *a)
                    })
        }) {
            return;
        }
    }
    let mut ohms = [None; 2];
    let mut tolerances = [20; 2];
    let mut failed = false;
    for (i, p) in pins.iter().enumerate() {
        let Some(p) = p else {
            failed = true;
            continue;
        };
        let sense = config
            .and_then(|o| o.usb_c_power_detect)
            .unwrap_or_else(|| {
                c.attached(&p.net).any(|ic| {
                    ic.c.role == Role::Ic
                        && !clamp(ic)
                        && ic.pins.iter().any(|s| {
                            !s.no_connect
                                && s.net == p.net
                                && matches!(s.electrical_type.as_str(), "input" | "bidirectional")
                        })
                })
            });
        let (lo, hi) = if sense {
            tolerances[i] = 10;
            (4590., 5610.)
        } else {
            (4080., 6120.)
        };
        ohms[i] = resistance(c, &p.net);
        failed |= ohms[i].is_none_or(|r| {
            let micro = libm::round(r * 1e6);
            micro < lo * 1e6 || micro > hi * 1e6
        });
    }
    if failed {
        let mut diag = finding(
            "EE-003",
            "invalid_cc_termination",
            d.c,
            &nets,
            format!(
                "{} needs independent 5.1 kΩ pull-down networks on CC1 and CC2.",
                d.c.reference
            ),
        );
        for (i, r) in ohms.into_iter().enumerate() {
            let key = format!("cc{}_ohms", i + 1);
            if let Some(r) = r {
                metric(&mut diag, &key, r)
            } else {
                diag.metrics.insert(key, MetricValue::Null);
            }
            diag.metrics.insert(
                format!("cc{}_tolerance_pct", i + 1),
                MetricValue::Int(tolerances[i]),
            );
        }
        label(&mut diag, "connector_ref", &d.c.reference);
        diag.metrics
            .insert("cc_shared".into(), MetricValue::Bool(false));
        diag.metrics.insert(
            "tolerance_pct".into(),
            MetricValue::Int(*tolerances.iter().min().unwrap()),
        );
        out.push(diag)
    }
}
fn clamp(d: &Device<'_>) -> bool {
    d.c.role == Role::Diode
        || [
            "USBLC6", "TPD2E", "TPD3E", "TPD4E", "SRV05", "SP0503", "NUP2105", "ESD", "TVS",
            "PRTR5V",
        ]
        .iter()
        .any(|s| d.identity().contains(s))
}
/// Pass only through the fitted termination or the matching I/O channel.
fn channel<'a>(c: &Circuit<'a>, start: &'a str) -> BTreeSet<&'a str> {
    let mut nets = BTreeSet::new();
    let mut pending = vec![start];
    while let Some(net) = pending.pop() {
        if !nets.insert(net) {
            continue;
        }
        for d in c.attached(net) {
            if d.c.role == Role::Resistor
                && d.c
                    .value
                    .resistance_ohm
                    .is_some_and(|v| (0.0..=100.0).contains(&v))
            {
                if let Some(other) = d.other(net).filter(|n| !c.power(n) && !c.ground(n)) {
                    pending.push(other);
                }
            } else if clamp(d) {
                for pin in d.pins.iter().filter(|p| {
                    p.net == net
                        && !p.no_connect
                        && p.name
                            .strip_prefix("I/O")
                            .is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()))
                }) {
                    pending.extend(
                        d.pins
                            .iter()
                            .filter(|q| {
                                q.name == pin.name
                                    && !q.no_connect
                                    && !c.ground(&q.net)
                                    && !c.power(&q.net)
                            })
                            .map(|p| p.net.as_str()),
                    );
                }
            }
        }
    }
    nets
}
pub(super) fn resistor_bridges(c: &Circuit<'_>, nets: &BTreeSet<&str>) -> Vec<(usize, usize)> {
    let mut bridges = BTreeSet::new();
    for n in nets {
        for d in c.attached(n).filter(|d| d.c.role == Role::Resistor) {
            let [a, b] = d.pins.as_slice() else {
                continue;
            };
            if a.net == b.net
                || !nets.contains(a.net.as_str())
                || !nets.contains(b.net.as_str())
                || !d
                    .c
                    .value
                    .resistance_ohm
                    .is_some_and(|r| (0.0..=100.0).contains(&r))
            {
                continue;
            }
            for &i in c.pin_pads(d, a) {
                for &j in c.pin_pads(d, b) {
                    bridges.insert((i.min(j), i.max(j)));
                }
            }
        }
    }
    bridges.into_iter().collect()
}
fn esd(
    ctx: &AnalysisContext<'_>,
    c: &Circuit<'_>,
    d: &Device<'_>,
    routes: &Routes<'_>,
    out: &mut Vec<Diagnostic>,
) {
    let cfg = setting(ctx, "EE-004");
    if cfg.require_esd == Some(false) {
        return;
    }
    let line = |positive| {
        d.pins.iter().copied().find(|p| {
            if positive {
                named(p, &["D+", "DP", "D_P", "USB_DP"])
            } else {
                named(p, &["D-", "DM", "D_N", "USB_DM"])
            }
        })
    };
    let (Some(dp), Some(dm)) = (line(true), line(false)) else {
        return;
    };
    let lines = BTreeSet::from([dp.net.as_str(), dm.net.as_str()]);
    for net in lines {
        let nets = channel(c, net);
        let members = nets
            .iter()
            .flat_map(|n| c.attached(n))
            .map(|d| (&d.c.reference, d))
            .collect::<BTreeMap<_, _>>();
        let targets: Vec<_> = members
            .values()
            .copied()
            .filter(|d| {
                d.c.role == Role::Ic
                    && !clamp(d)
                    && d.pins.iter().any(|p| {
                        nets.contains(p.net.as_str())
                            && !p.no_connect
                            && matches!(
                                p.electrical_type.as_str(),
                                "input" | "bidirectional" | "output" | "passive"
                            )
                    })
            })
            .collect();
        if targets.is_empty() {
            continue;
        }
        let clamps: Vec<_> = members
            .values()
            .copied()
            .filter(|ic| clamp(ic) && ic.pins.iter().any(|p| !p.no_connect && c.ground(&p.net)))
            .collect();
        if clamps.is_empty() {
            out.push(finding(
                "EE-004",
                "missing_esd_clamp",
                d.c,
                &[net],
                format!(
                    "{} has no fitted ESD path from {net} to ground.",
                    d.c.reference
                ),
            ));
            continue;
        }
        let pads = |v: &[&Device<'_>]| -> BTreeSet<usize> {
            v.iter()
                .flat_map(|part| {
                    part.pins
                        .iter()
                        .filter(|p| nets.contains(p.net.as_str()))
                        .flat_map(|p| c.pin_pads(part, p))
                })
                .copied()
                .collect()
        };
        let esd = pads(&clamps);
        let mcu = pads(&targets);
        if esd.is_empty() {
            continue;
        }
        let starts = d
            .pins
            .iter()
            .filter(|p| p.net == net)
            .flat_map(|p| c.pin_pads(d, p))
            .copied()
            .collect();
        let mut bridges = resistor_bridges(c, &nets);
        for device in members.values().filter(|d| clamp(d)) {
            for p in &device.pins {
                if !p.name.starts_with("I/O") || !nets.contains(p.net.as_str()) {
                    continue;
                }
                for q in device
                    .pins
                    .iter()
                    .filter(|q| q.name == p.name && q.net != p.net && nets.contains(q.net.as_str()))
                {
                    for &a in c.pin_pads(device, p) {
                        for &b in c.pin_pads(device, q) {
                            bridges.push((a.min(b), a.max(b)));
                        }
                    }
                }
            }
        }
        bridges.sort_unstable();
        bridges.dedup();
        let limit = layout::nm(cfg.max_connector_distance_mm.unwrap_or(12.));
        use layout::{
            PourSearch::{LowerBound, Measured},
            WalkResult::{Absent, Reached},
        };
        let walk = |targets, blocked, limit, mode| {
            routes.walk(&starts, targets, &bridges, blocked, limit, mode)
        };
        let empty = BTreeSet::new();
        if matches!(walk(&esd, &mcu, limit, Measured), Reached(_)) {
            continue;
        }
        let ordinary = walk(&esd, &empty, i64::MAX, LowerBound);
        let (sub, route, unresolved) = if matches!(ordinary, Absent) {
            if !matches!(walk(&mcu, &empty, i64::MAX, LowerBound), Reached(_)) {
                continue;
            }
            ("disconnected_esd_clamp", None, false)
        } else if matches!(ordinary, Reached(_))
            && matches!(walk(&esd, &mcu, i64::MAX, LowerBound), Absent)
        {
            (
                "clamp_after_receiver",
                Some(walk(&esd, &empty, i64::MAX, Measured)),
                false,
            )
        } else if matches!(walk(&esd, &mcu, limit, LowerBound), Absent) {
            (
                "distant_esd_clamp",
                Some(walk(&esd, &mcu, i64::MAX, Measured)),
                false,
            )
        } else {
            ("unresolved_esd_placement", None, true)
        };
        let route = route.and_then(|r| if let Reached(w) = r { Some(w) } else { None });
        let pad = route
            .as_ref()
            .map(|w| w.pad)
            .unwrap_or(*esd.first().unwrap());
        let message = match sub {
            "disconnected_esd_clamp" => format!(
                "{} routes {net} to its receiver without a copper connection to the ESD clamp.",
                d.c.reference
            ),
            "clamp_after_receiver" => format!(
                "Every connected route from {} to the clamp on {net} passes its receiver.",
                d.c.reference
            ),
            "distant_esd_clamp" => format!(
                "{} has no receiver-avoiding route to the clamp on {net} within the placement budget.",
                d.c.reference
            ),
            _ => format!(
                "The connected copper on {net} could not establish the ESD placement at {}.",
                d.c.reference
            ),
        };
        let mut diag = finding("EE-004", sub, d.c, &[net], message);
        if unresolved {
            diag.severity = Severity::Info;
        }
        diag.refs
            .push(c.g.footprints[c.g.pads[pad].footprint].reference.clone());
        if let Some(w) = route {
            metric(
                &mut diag,
                "trace_distance_mm",
                boardproof_ir::nm_to_mm(w.length),
            );
            w.overlay(ctx, &mut diag);
        } else if let Some(&src) = starts.first() {
            layout::overlay(ctx, &mut diag, src, pad, None);
        }
        out.push(diag);
    }
}
fn bus_key(name: &str) -> Option<(String, bool)> {
    let up = name.to_ascii_uppercase();
    for (token, sda) in [("SDA", true), ("SCL", false)] {
        let leaf = up.rsplit('/').next()?;
        if leaf == token
            || leaf
                .strip_prefix(token)
                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
            || leaf.ends_with(token)
            || (leaf.contains("I2C") && leaf.contains(token))
        {
            let parent = &name[..name.rfind('/').map_or(0, |i| i + 1)];
            return Some((
                format!("{parent}{}", leaf.replacen(token, "{LINE}", 1)),
                sda,
            ));
        }
    }
    None
}
fn i2c(ctx: &AnalysisContext<'_>, c: &Circuit<'_>, out: &mut Vec<Diagnostic>) {
    let mut buses = BTreeMap::<String, [Vec<_>; 2]>::new();
    for (&n, ids) in &c.nets {
        let override_role = ctx.config.nets.get(n).and_then(|o| o.role.as_ref());
        let forced = matches!(override_role, Some(boardproof_config::NetRoleConfig::I2c));
        if (!forced && override_role.is_some()) || n.starts_with("unconnected-(") {
            continue;
        }
        let mut evidence = BTreeMap::<bool, BTreeSet<_>>::new();
        for &i in ids {
            let ic = &c.parts[i];
            if ic.c.role != Role::Ic {
                continue;
            }
            for p in ic.pins.iter().filter(|p| p.net == n && !p.no_connect) {
                for (key, data) in p.name.split('/').filter_map(bus_key) {
                    evidence
                        .entry(data)
                        .or_default()
                        .insert((&ic.c.reference, key));
                }
            }
        }
        let named = bus_key(n);
        let inferred = evidence.iter().find(|(_, devices)| {
            devices
                .iter()
                .map(|(r, _)| r)
                .collect::<BTreeSet<_>>()
                .len()
                >= 2
                || forced
        });
        let assignment = named.or_else(|| {
            inferred.map(|(&data, devices)| {
                let scope = n.rsplit_once('/').map_or("", |(scope, _)| scope);
                (format!("{scope}/{devices:?}"), data)
            })
        });
        if assignment.is_none() && !forced {
            continue;
        }
        if ids.iter().all(|&i| {
            matches!(
                c.parts[i].c.role,
                Role::Connector | Role::UsbC | Role::TestPoint
            )
        }) {
            continue;
        }
        let anchor = c.parts[ids[0]].c;
        let mut rails = BTreeSet::new();
        let mut refs = vec![];
        let mut conductance = 0.;
        let mut unknown = false;
        for r in c.attached(n).filter(|r| r.c.role == Role::Resistor) {
            if let Some(rail) = r.other(n).filter(|q| c.power(q)) {
                rails.insert(rail);
                refs.push(r.c.reference.clone());
                if let Some(ohms) = r.c.value.resistance_ohm {
                    conductance += 1. / ohms
                } else {
                    unknown = true
                }
            }
        }
        if rails.is_empty() {
            if ctx
                .config
                .nets
                .get(n)
                .is_none_or(|o| o.offboard_pullups != Some(true))
            {
                out.push(finding(
                    "EE-005",
                    "missing_pullup",
                    anchor,
                    &[n],
                    format!("I²C line {n} has no fitted pull-up to a supply rail."),
                ))
            }
            continue;
        }
        refs.sort();
        refs.dedup();
        if rails.len() > 1 {
            let supplies = rails.iter().copied().collect::<Vec<_>>().join(", ");
            let mut d = finding(
                "EE-006",
                "voltage_domain_mismatch",
                anchor,
                &[n],
                format!("{n} has pull-ups to incompatible supplies {supplies}."),
            );
            label(&mut d, "pullup_rail", &supplies);
            d.refs = refs;
            out.push(d);
            continue;
        }
        let cfg = setting(ctx, "EE-006");
        let ohms = 1. / conductance;
        let (min, max) = cfg.pullup_range();
        if !unknown && (ohms < min || ohms > max) {
            let mut diag = finding(
                "EE-006",
                "pullup_resistance",
                anchor,
                &[n],
                format!("{n} has {ohms:.1} Ω of effective pull-up resistance."),
            );
            label(&mut diag, "resistor_refs", &refs.join(", "));
            label(&mut diag, "bus_net", n);
            diag.refs = refs;
            metric(&mut diag, "effective_pullup_ohms", ohms);
            label(
                &mut diag,
                "pullup_rail",
                &rails.iter().copied().collect::<Vec<_>>().join(", "),
            );
            out.push(diag)
        }
        if let Some((key, sda)) = assignment {
            buses.entry(key).or_default()[usize::from(!sda)].push((n, rails, anchor));
        }
    }
    for [data, clock] in buses.into_values() {
        for (a, ar, anchor) in data {
            for (b, br, _) in &clock {
                if ar != *br {
                    let mut d = finding(
                        "EE-006",
                        "voltage_domain_mismatch",
                        anchor,
                        &[a, b],
                        format!("I²C lines {a} and {b} use different pull-up supplies."),
                    );
                    label(
                        &mut d,
                        "sda_rails",
                        &ar.iter().copied().collect::<Vec<_>>().join(", "),
                    );
                    label(
                        &mut d,
                        "scl_rails",
                        &br.iter().copied().collect::<Vec<_>>().join(", "),
                    );
                    out.push(d)
                }
            }
        }
    }
}
pub(super) fn check(
    ctx: &AnalysisContext<'_>,
    c: &Circuit<'_>,
    routes: &Routes<'_>,
    out: &mut Vec<Diagnostic>,
) {
    for d in &c.parts {
        if ctx.config.is_rule_enabled("EE-003", "ee") && d.usb_c() {
            cc(ctx, c, d, out)
        }
        if ctx.config.is_rule_enabled("EE-004", "ee")
            && (d.usb_c() || (d.c.role == Role::Connector && d.identity().contains("USB")))
        {
            esd(ctx, c, d, routes, out)
        }
    }
    if ctx.config.is_rule_enabled("EE-005", "ee") || ctx.config.is_rule_enabled("EE-006", "ee") {
        i2c(ctx, c, out)
    }
}
