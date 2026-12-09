use super::*;
use layout::{CapPads, Routes};

pub(super) fn bypass(d: &Device<'_>) -> bool {
    d.c.value
        .capacitance_f
        .is_none_or(|c| (1e-9..=100e-6).contains(&c))
}
fn supply(p: &Pin, c: &Circuit<'_>) -> bool {
    !p.no_connect
        && !named(
            p,
            &[
                "GND", "GNDA", "GNDD", "AGND", "DGND", "PGND", "VSS", "VSSA", "VSSD", "AVSS",
                "DVSS", "EP", "EPAD", "GND_ANA",
            ],
        )
        && !c.ground(&p.net)
        && !["VREF", "VSENSE", "COMP", "FB"]
            .iter()
            .any(|prefix| p.name.to_ascii_uppercase().starts_with(prefix))
        && (p.electrical_type == "power_in"
            || named(
                p,
                &[
                    "VDD", "VCC", "AVDD", "DVDD", "VCCA", "VCCD", "VIO", "VDDIO", "VDDA", "VBAT",
                    "VSYS", "PVDD", "V+",
                ],
            ))
}
fn caps_to_ground<'a>(c: &'a Circuit<'_>) -> BTreeMap<&'a str, Vec<&'a Device<'a>>> {
    let mut caps = BTreeMap::<_, Vec<_>>::new();
    for d in c.parts.iter().filter(|d| d.c.role == Role::Capacitor) {
        for pin in &d.pins {
            if d.other(&pin.net).is_some_and(|n| c.ground(n)) {
                caps.entry(pin.net.as_str()).or_default().push(d)
            }
        }
    }
    caps
}
type Caps<'a> = BTreeMap<&'a str, Vec<&'a Device<'a>>>;
fn switching_outputs<'a>(
    c: &Circuit<'a>,
    switch: &str,
    inputs: &BTreeSet<&str>,
) -> BTreeSet<&'a str> {
    let inductors = c
        .attached(switch)
        .filter(|d| d.c.role == Role::Inductor && d.pins.iter().all(|p| !p.no_connect))
        .filter_map(|d| d.other(switch))
        .collect::<BTreeSet<_>>();
    if inductors.iter().any(|n| inputs.contains(n)) {
        c.attached(switch)
            .filter(|d| d.c.role == Role::Diode)
            .flat_map(|d| {
                d.pins.iter().filter_map(move |p| {
                    directed_diode(d, switch, &p.net).then_some(p.net.as_str())
                })
            })
            .filter(|n| !inputs.contains(n) && *n != switch && !c.ground(n))
            .collect()
    } else {
        inductors.into_iter().filter(|n| !c.ground(n)).collect()
    }
}
fn regulator(c: &Circuit<'_>, dev: &Device<'_>, caps: &Caps<'_>, out: &mut Vec<Diagnostic>) {
    let inputs = dev
        .pins
        .iter()
        .filter(|p| !p.no_connect && named(p, &["VI", "VIN", "IN"]))
        .map(|p| p.net.as_str())
        .collect();
    let mut checked = BTreeSet::new();
    for p in dev.pins.iter().filter(|p| !p.no_connect) {
        let sub = if named(p, &["VI", "VIN", "IN"]) {
            "missing_input_bypass"
        } else if named(p, &["VO", "VOUT", "OUT", "SW", "LX"]) {
            "missing_output_bypass"
        } else {
            continue;
        };

        let valid = |net: &str| {
            caps.get(net).is_some_and(|v| {
                v.iter().any(|d| {
                    sub == "missing_output_bypass"
                        || d.c.value.capacitance_f.is_none_or(|f| f >= 1e-7)
                })
            })
        };
        let switch = named(p, &["SW", "LX"]);
        let outputs = if switch {
            switching_outputs(c, &p.net, &inputs)
        } else {
            BTreeSet::from([p.net.as_str()])
        };
        let unresolved = outputs.is_empty();
        for net in if unresolved {
            BTreeSet::from([p.net.as_str()])
        } else {
            outputs
        } {
            if !checked.insert((sub, net)) || (!unresolved && valid(net)) {
                continue;
            }
            out.push(finding(
                "EE-009",
                sub,
                dev.c,
                &[net],
                format!(
                    "{} has no verified bypass capacitor on its {} supply path ({net}).",
                    dev.c.reference, p.name
                ),
            ));
        }
    }
}
fn reset_pin(raw: &str) -> bool {
    let upper = raw
        .trim_start_matches(['~', '{', '/', '!'])
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let base = upper
        .strip_suffix("_N")
        .or_else(|| upper.strip_suffix("_B"))
        .unwrap_or(&upper);
    matches!(
        base,
        "RST" | "NRST" | "RESET" | "NRESET" | "MR" | "EN" | "ENABLE" | "SHDN" | "CE" | "CHIP_EN"
    )
}
fn gpio_output(pin: &Pin) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let name = pin.name.to_ascii_uppercase();
    name.split('/').any(|part| {
        if let Some(num) = part.strip_prefix("GPIO") {
            return digits(num.trim_start_matches('_'));
        }
        if let Some(port) = part.strip_prefix('P') {
            if let Some((bank, bit)) = port.split_once('.') {
                return digits(bank) && digits(bit);
            }
            return port.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                && digits(&port[1..]);
        }
        false
    })
}
fn dc_bias_nets<'a>(c: &Circuit<'a>) -> BTreeSet<&'a str> {
    let mut edges = BTreeMap::<&str, Vec<&str>>::new();
    let mut biased = BTreeSet::new();
    let mut queue = Vec::new();
    for r in c.parts.iter().filter(|d| {
        d.c.role == Role::Resistor
            && d.c
                .value
                .resistance_ohm
                .is_some_and(|r| r.is_finite() && r >= 0.)
    }) {
        let [a, b] = r.pins.as_slice() else { continue };
        if a.no_connect || b.no_connect || a.net == b.net {
            continue;
        }
        for (a, b) in [(a, b), (b, a)] {
            edges.entry(&a.net).or_default().push(&b.net);
            if (c.ground(&a.net) || c.power(&a.net)) && biased.insert(a.net.as_str()) {
                queue.push(a.net.as_str());
            }
        }
    }
    while let Some(n) = queue.pop() {
        for &next in edges.get(n).into_iter().flatten() {
            if biased.insert(next) {
                queue.push(next)
            }
        }
    }
    biased
}
fn reset(c: &Circuit<'_>, d: &Device<'_>, bias: &BTreeSet<&str>, out: &mut Vec<Diagnostic>) {
    for p in &d.pins {
        if !reset_pin(&p.name)
            || !matches!(p.electrical_type.as_str(), "input" | "bidirectional")
            || p.no_connect
            || c.power(&p.net)
            || c.ground(&p.net)
        {
            continue;
        }
        let biased = bias.contains(p.net.as_str())
            || c.attached(&p.net).any(|other| {
                other.c.reference != d.c.reference
                    && other.pins.iter().any(|q| {
                        q.net == p.net
                            && !q.no_connect
                            && (matches!(q.electrical_type.as_str(), "output" | "power_out")
                                || (other.c.role == Role::Ic
                                    && q.electrical_type == "bidirectional"
                                    && gpio_output(q)))
                    })
            });
        if biased {
            continue;
        }
        let debug = c.attached(&p.net).any(|other| {
            other.c.role == Role::Connector
                && ["SWD", "JTAG"].iter().any(|k| other.identity().contains(k))
        });
        let mut diag = finding(
            "EE-010",
            if debug {
                "debug_header_bias"
            } else {
                "floating_input"
            },
            d.c,
            &[&p.net],
            format!(
                "{} pin {} ({}) has no fitted bias or driving output.",
                d.c.reference, p.number, p.name
            ),
        );
        label(&mut diag, "pin", &p.number);
        if debug {
            diag.severity = Severity::Info
        }
        out.push(diag);
    }
}
fn crystal(
    ctx: &AnalysisContext<'_>,
    c: &Circuit<'_>,
    d: &Device<'_>,
    caps: &Caps<'_>,
    routes: &Routes<'_>,
    out: &mut Vec<Diagnostic>,
) {
    if !matches!(d.pins.len(), 2 | 4)
        || d.pins.iter().any(|p| {
            !p.no_connect
                && !c.ground(&p.net)
                && !named(p, &["G", "CASE", "GND", "VSS", "NC"])
                && (p.electrical_type == "power_in" || named(p, &["VCC", "VDD", "V+", "VIN"]))
        })
    {
        return;
    }
    let clock_pin = |q: &Pin| {
        let name = q.name.to_ascii_uppercase();
        ["OSC", "XTAL", "XIN", "XOUT", "CLK", "EXTAL"]
            .iter()
            .any(|s| name.contains(s))
            || named(q, &["XI", "XO", "XC1", "XC2", "XL1", "XL2"])
    };
    let cfg = setting(ctx, "EE-008");
    let (min_pf, max_pf) = cfg.load_capacitance_range();
    let (lo, hi) = (min_pf * 1e-12, max_pf * 1e-12);
    for p in d.pins.iter().filter(|p| {
        !c.ground(&p.net)
            && !p.no_connect
            && !named(p, &["NC", "G", "GND", "CASE"])
            && !p.net.starts_with("unconnected-(")
    }) {
        if !caps.get(p.net.as_str()).is_some_and(|v| {
            v.iter().any(|cap| {
                cap.c
                    .value
                    .capacitance_f
                    .is_some_and(|f| (lo..=hi).contains(&f))
            })
        }) {
            let mut diag = finding(
                "EE-008",
                "missing_load_cap",
                d.c,
                &[&p.net],
                format!(
                    "{} pin {} lacks a crystal load capacitor in the configured range.",
                    d.c.reference, p.number
                ),
            );
            label(&mut diag, "pin", &p.number);
            out.push(diag)
        }
        let clock_pads = |net: &str| {
            c.attached(net)
                .filter(|ic| ic.c.role == Role::Ic)
                .flat_map(|ic| {
                    ic.pins
                        .iter()
                        .filter(|q| !q.no_connect && q.net == net && clock_pin(q))
                        .flat_map(|q| c.pin_pads(ic, q))
                })
                .copied()
                .collect::<BTreeSet<_>>()
        };
        let mut dest = clock_pads(&p.net);
        let mut bridges = Vec::new();
        for resistor in c.attached(&p.net).filter(|d| {
            d.c.role == Role::Resistor
                && d.c
                    .value
                    .resistance_ohm
                    .is_some_and(|r| r.is_finite() && r >= 0.0)
        }) {
            let Some(far) = resistor.other(&p.net) else {
                continue;
            };
            if c.power(far) || c.ground(far) {
                continue;
            }
            let targets = clock_pads(far);
            if targets.is_empty() {
                continue;
            }
            let [a, b] = resistor.pins.as_slice() else {
                continue;
            };
            if a.no_connect || b.no_connect {
                continue;
            }
            for &i in c.pin_pads(resistor, a) {
                for &j in c.pin_pads(resistor, b) {
                    bridges.push((i, j));
                }
            }
            dest.extend(targets);
        }
        let starts = c.pin_pads(d, p).iter().copied().collect::<BTreeSet<_>>();
        if starts.is_empty() || dest.is_empty() {
            continue;
        }
        use layout::{
            PourSearch::{LowerBound, Measured},
            WalkResult::{Absent, Reached},
        };
        let limit = layout::nm(cfg.max_trace_mm.unwrap_or(15.));
        let walk =
            |budget, mode| routes.walk(&starts, &dest, &bridges, &BTreeSet::new(), budget, mode);
        if matches!(walk(limit, Measured), Reached(_)) {
            continue;
        }
        let minimum = walk(i64::MAX, LowerBound);
        if matches!(minimum, Absent) {
            continue;
        }
        let proven = matches!(minimum, Reached(_)) && matches!(walk(limit, LowerBound), Absent);
        let mut diag = if proven {
            let witness = walk(i64::MAX, Measured);
            let mut diag = finding(
                "EE-008",
                "long_crystal_trace",
                d.c,
                &[&p.net],
                format!(
                    "{} pin {} exceeds the configured crystal trace length.",
                    d.c.reference, p.number
                ),
            );
            if let Reached(w) = witness {
                metric(
                    &mut diag,
                    "trace_distance_mm",
                    boardproof_ir::nm_to_mm(w.length),
                );
                w.overlay(ctx, &mut diag);
            } else {
                metric(
                    &mut diag,
                    "trace_distance_min_mm",
                    boardproof_ir::nm_to_mm(limit.saturating_add(1)),
                );
            }
            diag
        } else {
            let mut diag = finding(
                "EE-008",
                "unresolved_crystal_route",
                d.c,
                &[&p.net],
                format!(
                    "The routed crystal length for {} pin {} could not be resolved.",
                    d.c.reference, p.number
                ),
            );
            diag.severity = Severity::Info;
            diag
        };
        label(&mut diag, "pin", &p.number);
        out.push(diag);
    }
}
fn directed_diode(d: &Device<'_>, anode: &str, cathode: &str) -> bool {
    let connected =
        |a: &Pin, k: &Pin| !a.no_connect && !k.no_connect && a.net == anode && k.net == cathode;
    let by_number = |n: &str| d.pins.iter().copied().find(|p| p.number == n);
    if d.pins.len() == 3
        && d.identity()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|s| matches!(s, "BAV99" | "BAT54S"))
    {
        return [("1", "3"), ("3", "2")].iter().any(|(a, k)| {
            by_number(a)
                .zip(by_number(k))
                .is_some_and(|(a, k)| connected(a, k))
        });
    }
    if d.pins.len() != 2 || bidirectional_tvs(d) {
        return false;
    }
    let a = d.named(&["A", "ANODE"]);
    let k = d.named(&["K", "CATHODE"]);
    let pair =
        if a.is_none() && k.is_none() && d.pins.iter().all(|p| matches!(p.name.as_str(), "" | "~"))
        {
            by_number("2").zip(by_number("1"))
        } else {
            a.zip(k)
        };
    pair.is_some_and(|(a, k)| connected(a, k))
}
fn bidirectional_tvs(d: &Device<'_>) -> bool {
    d.pins.len() == 2
        && d.identity().contains("TVS")
        && d.named(&["A1"]).is_some()
        && d.named(&["A2"]).is_some()
}
fn diode(c: &Circuit<'_>, anode: &str, cathode: &str) -> bool {
    c.attached(anode)
        .filter(|d| d.c.role == Role::Diode)
        .any(|d| directed_diode(d, anode, cathode))
}
fn winding_clamp(c: &Circuit<'_>, a: &str, k: &str) -> bool {
    diode(c, a, k)
        || c.attached(a)
            .any(|d| d.c.role == Role::Diode && bidirectional_tvs(d) && d.other(a) == Some(k))
}
fn transistor_rails<'a>(c: &Circuit<'a>, d: &Device<'a>, net: &str) -> BTreeSet<&'a str> {
    let terminal = |p: &Pin| {
        let name = p.name.to_ascii_uppercase();
        let split = name
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(name.len());
        let (kind, id) = name.split_at(split);
        if !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let kind = match kind {
            "D" | "DRAIN" => 0,
            "S" | "SOURCE" => 1,
            "C" | "COLLECTOR" => 2,
            "E" | "EMITTER" => 3,
            _ => return None,
        };
        Some((kind, id.parse::<u32>().unwrap_or(0)))
    };
    let opposite = d
        .pins
        .iter()
        .filter(|p| p.net == net && !p.no_connect)
        .filter_map(|p| terminal(p))
        .map(|(k, i)| (k ^ 1, i))
        .collect::<BTreeSet<_>>();
    d.pins
        .iter()
        .filter(|p| {
            !p.no_connect
                && terminal(p).is_some_and(|key| opposite.contains(&key))
                && (c.power(&p.net) || c.ground(&p.net))
        })
        .map(|p| p.net.as_str())
        .collect()
}
fn inductive(c: &Circuit<'_>, d: &Device<'_>, out: &mut Vec<Diagnostic>) {
    let coil = match (
        d.named(&["A1", "COIL+", "COIL1"])
            .or_else(|| d.pins.iter().copied().find(|p| p.number == "A1")),
        d.named(&["A2", "COIL-", "COIL2"])
            .or_else(|| d.pins.iter().copied().find(|p| p.number == "A2")),
    ) {
        (Some(a), Some(b)) => [a, b],
        _ if d.c.library_id.eq_ignore_ascii_case("Relay:G5LE-1") => {
            let pin = |n: &str| d.pins.iter().copied().find(|p| p.number == n);
            let Some((a, b)) = pin("2").zip(pin("5")) else {
                return;
            };
            [a, b]
        }
        _ => {
            let [a, b] = d.pins.as_slice() else { return };
            [*a, *b]
        }
    };
    let [a, b] = coil.map(|p| p.net.as_str());
    let mut drivers = BTreeMap::new();
    for n in [a, b].into_iter().filter(|n| !c.power(n) && !c.ground(n)) {
        for ic in c.attached(n) {
            if ic.regulator()
                && ic
                    .pins
                    .iter()
                    .any(|p| p.net == n && named(p, &["SW", "LX"]))
            {
                return;
            }
            if ic.pins.iter().any(|p| {
                p.net == n
                    && ((ic.c.role == Role::Transistor && !transistor_rails(c, ic, n).is_empty())
                        || (ic.c.role == Role::Ic
                            && (matches!(
                                p.electrical_type.as_str(),
                                "output" | "open_collector" | "open_emitter"
                            ) || p.name.to_ascii_uppercase().starts_with("OUT"))))
            }) {
                drivers.insert(ic.c.reference.as_str(), ic);
            }
        }
    }
    if drivers.is_empty() {
        return;
    }
    let rail = [a, b].into_iter().find(|n| c.power(n));
    let ground = [a, b].into_iter().find(|n| c.ground(n));
    let family = |ic: &Device<'_>, prefix: &str| {
        ic.identity()
            .split(|x: char| !x.is_ascii_alphanumeric())
            .any(|s| s.starts_with(prefix))
    };
    let mut unclamped = false;
    for ic in drivers.values() {
        if ["DRV88", "TB6612", "TMC22"].iter().any(|p| family(ic, p)) {
            continue;
        }
        if ["ULN2003", "ULN2803"].iter().any(|p| family(ic, p)) {
            if ic
                .named(&["COM", "COMMON"])
                .is_some_and(|p| !p.no_connect && Some(p.net.as_str()) == rail)
            {
                continue;
            }
            let mut diag = finding(
                "EE-007",
                "clamp_common_disconnected",
                d.c,
                &[a, b],
                format!(
                    "{} COM must connect to the positive supply of {}.",
                    ic.c.reference, d.c.reference
                ),
            );
            diag.refs.push(ic.c.reference.clone());
            out.push(diag);
            return;
        }
        unclamped = true;
    }
    if !unclamped {
        return;
    }
    let valid = if let Some(pos) = rail {
        winding_clamp(c, if a == pos { b } else { a }, pos)
    } else if let Some(neg) = ground {
        winding_clamp(c, neg, if a == neg { b } else { a })
    } else {
        [a, b].into_iter().all(|n| {
            let mut rails = BTreeSet::new();
            for driver in drivers
                .values()
                .filter(|d| d.pins.iter().any(|p| p.net == n && !p.no_connect))
            {
                if driver.c.role == Role::Transistor {
                    rails.extend(transistor_rails(c, driver, n));
                } else {
                    rails.extend(
                        driver
                            .pins
                            .iter()
                            .filter(|p| {
                                !p.no_connect
                                    && (c.ground(&p.net)
                                        || (named(
                                            p,
                                            &["VS", "VM", "VMOT", "VBAT", "VBB", "VCC2", "VPOWER"],
                                        ) && c.power(&p.net)))
                            })
                            .map(|p| p.net.as_str()),
                    );
                }
            }
            rails.iter().any(|s| c.power(s) && diode(c, n, s))
                && rails.iter().any(|s| c.ground(s) && diode(c, s, n))
        })
    };
    if !valid {
        out.push(finding(
            "EE-007",
            "missing_flyback_path",
            d.c,
            &[a, b],
            format!(
                "{} lacks a correctly polarized freewheeling path for its switched winding.",
                d.c.reference
            ),
        ))
    }
}
// Use the shortest round-trip decimal for each engineering input. A binary64
// supplies at most 17 significant decimal digits, so the product fits in u128.
fn meets_margin(rated: f64, max: f64, factor: f64) -> bool {
    fn decimal(v: f64) -> (u128, i32) {
        let text = format!("{v:e}");
        let (digits, exponent) = text.split_once('e').expect("finite engineering value");
        let coefficient = digits
            .replace('.', "")
            .parse::<u128>()
            .expect("positive significand");
        let scale = exponent.parse::<i32>().expect("binary64 exponent")
            - digits
                .split_once('.')
                .map_or(0, |(_, fraction)| fraction.len() as i32);
        (coefficient, scale)
    }
    if factor == 0. {
        return true;
    }
    let (rating, rating_scale) = decimal(rated);
    let (rail, rail_scale) = decimal(max);
    let (multiplier, factor_scale) = decimal(factor);
    let product = rail * multiplier;
    let rating_order = rating.ilog10();
    let product_order = product.ilog10();
    match (rating_scale + rating_order as i32)
        .cmp(&(rail_scale + factor_scale + product_order as i32))
    {
        std::cmp::Ordering::Equal => {
            rating * 10u128.pow(product_order.saturating_sub(rating_order))
                >= product * 10u128.pow(rating_order.saturating_sub(product_order))
        }
        order => order.is_gt(),
    }
}
fn derating(
    ctx: &AnalysisContext<'_>,
    c: &Circuit<'_>,
    caps: &Caps<'_>,
    out: &mut Vec<Diagnostic>,
) {
    let mut missing = vec![];
    for (&name, items) in caps {
        let Some(rail) = c.g.nets.get(name) else {
            continue;
        };
        let classes = c.g.settings.net_classes_for(name);
        let annotations = || {
            classes
                .iter()
                .filter_map(|k| ctx.config.net_classes.get(*k))
        };
        let class_max = annotations()
            .filter_map(|v| v.max_voltage_v)
            .max_by(f64::total_cmp);
        let class_nominal = (!rail.variable_voltage)
            .then(|| {
                annotations()
                    .filter_map(|v| v.voltage_v)
                    .max_by(f64::total_cmp)
            })
            .flatten();
        let configured = rail.voltage_source == boardproof_ir::VoltageSource::ExplicitConfig;
        let explicit_max = ctx
            .config
            .nets
            .get(name)
            .and_then(|v| v.max_voltage_v)
            .or(class_max);
        let explicit = explicit_max.is_some() || configured || class_nominal.is_some();
        if !c.power(name) && !explicit {
            continue;
        }
        let max = explicit_max.or(if configured {
            rail.max_voltage_v
        } else {
            class_nominal.or(rail.max_voltage_v)
        });
        for cap in items {
            let Some(rated) = cap.c.value.rating_v else {
                continue;
            };
            let Some(max) = max else {
                if rail.variable_voltage {
                    missing.push((name, cap.c));
                }
                continue;
            };
            let factor = setting(ctx, "EE-011").min_derating_factor.unwrap_or(1.5);
            if max <= 0. || (rated > max && meets_margin(rated, max, factor)) {
                continue;
            }
            let mut d = finding(
                "EE-011",
                if rated <= max {
                    "voltage_rating_exceeded"
                } else {
                    "low_voltage_margin"
                },
                cap.c,
                &[name],
                format!(
                    "{} is rated {rated} V on {name}, which can reach {max} V.",
                    cap.c.reference
                ),
            );
            if rated <= max {
                d.severity = Severity::Error
            }
            if !explicit {
                d.confidence = Confidence::Medium
            }
            label(
                &mut d,
                "voltage_source",
                if explicit {
                    "explicit_config"
                } else {
                    "inferred_from_name"
                },
            );
            label(&mut d, "cap_ref", &cap.c.reference);
            d.metrics
                .insert("rated_voltage_v".into(), MetricValue::Float(rated));
            d.metrics
                .insert("rail_max_voltage_v".into(), MetricValue::Float(max));
            let ratio = rated / max;
            metric(&mut d, "margin_ratio", ratio);
            if rated > max && ratio < factor && libm::round(ratio * 1e6) / 1e6 >= factor {
                d.metrics
                    .insert("margin_ratio".into(), MetricValue::Float(ratio));
            }
            out.push(d)
        }
    }
    if let Some(&(_, cap)) = missing.first() {
        let nets: Vec<_> = missing
            .iter()
            .map(|v| v.0)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut d = finding(
            "EE-011",
            "missing_max_voltage",
            cap,
            &nets,
            format!(
                "Declare max_voltage_v for {} to check capacitor ratings.",
                nets.join(", ")
            ),
        );
        d.severity = Severity::Info;
        d.refs.clear();
        out.push(d)
    }
}
pub(super) fn check(
    ctx: &AnalysisContext<'_>,
    c: &Circuit<'_>,
    routes: &Routes<'_>,
    out: &mut Vec<Diagnostic>,
) {
    let enabled = |id: &str| ctx.config.is_rule_enabled(id, "ee");
    let caps = caps_to_ground(c);
    let direct: BTreeSet<_> = caps
        .iter()
        .filter(|(_, v)| v.iter().any(|d| bypass(d)))
        .map(|(&n, _)| n)
        .collect();
    let mut bypassed = direct.clone();
    for d in &c.parts {
        if d.c.reference.starts_with("FB") || d.c.value.resistance_ohm == Some(0.) {
            for p in &d.pins {
                if d.other(&p.net).is_some_and(|n| direct.contains(n)) {
                    bypassed.insert(&p.net);
                }
            }
        }
    }
    let bias = if enabled("EE-010") {
        dc_bias_nets(c)
    } else {
        BTreeSet::new()
    };
    let cap_pads = enabled("EE-002").then(|| CapPads::new(c, ctx));
    for d in &c.parts {
        if d.c.role == Role::Ic
            && d.pins.len() >= 4
            && !d.c.exclude_from_bom
            && !d.regulator()
            && !["OPTO", "RESISTOR", "CAPACITOR", "CONNECTOR"]
                .iter()
                .any(|s| d.c.library_id.to_ascii_uppercase().contains(s))
        {
            let mut rails = BTreeMap::<_, usize>::new();
            for p in d.pins.iter().filter(|p| supply(p, c)) {
                *rails.entry(p.net.as_str()).or_default() += 1;
                if ctx
                    .config
                    .nets
                    .get(&p.net)
                    .is_some_and(|n| n.bulk_only == Some(true))
                {
                    continue;
                }
                if ctx
                    .config
                    .components
                    .get(&d.c.reference)
                    .is_some_and(|o| o.bulk_only == Some(true))
                {
                    continue;
                }
                if let Some(index) = &cap_pads {
                    for &src in c.pin_pads(d, p) {
                        out.extend(index.check(ctx, routes, d, p, src));
                    }
                }
            }
            if enabled("EE-001") {
                for (n, count) in rails {
                    if !bypassed.contains(n) {
                        let mut diag = finding(
                            "EE-001",
                            "missing_decoupling",
                            d.c,
                            &[n],
                            format!(
                                "{} has {count} power pin(s) on {n} without a fitted bypass capacitor.",
                                d.c.reference
                            ),
                        );
                        label(&mut diag, "ic_ref", &d.c.reference);
                        label(&mut diag, "power_net", n);
                        diag.metrics
                            .insert("pin_count".into(), MetricValue::Int(count as i64));
                        out.push(diag)
                    }
                }
            }
        }
        if enabled("EE-007")
            && (matches!(d.c.role, Role::RelayOrSolenoid | Role::Motor)
                || ctx
                    .config
                    .components
                    .get(&d.c.reference)
                    .is_some_and(|o| o.inductive_load == Some(true)))
            && !d.c.reference.starts_with("FB")
        {
            inductive(c, d, out)
        }
        if enabled("EE-008")
            && (d.c.role == Role::Crystal
                || d.c.library_id.to_ascii_lowercase().contains("crystal"))
        {
            crystal(ctx, c, d, &caps, routes, out)
        }
        if enabled("EE-009") && d.regulator() {
            regulator(c, d, &caps, out)
        }
        if enabled("EE-010")
            && matches!(d.c.role, Role::Ic | Role::Regulator)
            && ctx
                .config
                .components
                .get(&d.c.reference)
                .is_none_or(|o| o.internal_pullup != Some(true))
        {
            reset(c, d, &bias, out)
        }
    }
    if enabled("EE-011") {
        derating(ctx, c, &caps, out)
    }
}

#[cfg(test)]
mod diode_tests {
    use super::*;
    #[test]
    fn stock_dual_diodes_keep_two_directed_branches_and_tvs_is_symmetric() {
        let graph = boardproof_kicad::load_target(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/ee/b7_diode_branches/main.kicad_sch"),
        )
        .unwrap();
        let c = Circuit::new(&graph);
        for i in 0..2 {
            for (a, k, expected) in [
                (1, 3, true),
                (3, 2, true),
                (3, 1, false),
                (2, 3, false),
                (1, 2, false),
            ] {
                assert_eq!(
                    diode(&c, &format!("P{i}_{a}"), &format!("P{i}_{k}")),
                    expected
                );
            }
        }
        for (a, b) in [("P2_1", "P2_2"), ("P2_2", "P2_1")] {
            assert!(winding_clamp(&c, a, b));
            assert!(!diode(&c, a, b));
        }
        assert!(diode(&c, "P3_2", "P3_1"));
    }
}
