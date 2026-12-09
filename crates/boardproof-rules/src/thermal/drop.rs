use super::*;
use petgraph::unionfind::UnionFind;
use std::{cmp::Reverse, collections::BinaryHeap};
use topology::{Network, Terminal};

type Adj = Vec<Vec<(usize, u64)>>;
/// Picohms on routing edges retain sub-microohm contributions when tracks are split.
fn shortest(adj: &Adj, starts: &[usize]) -> Vec<u64> {
    let mut d = vec![u64::MAX; adj.len()];
    let mut queue = BinaryHeap::new();
    for &s in starts {
        d[s] = 0;
        queue.push(Reverse((0, s)))
    }
    while let Some(Reverse((v, i))) = queue.pop() {
        if d[i] != v {
            continue;
        }
        for &(j, w) in &adj[i] {
            let alt = v.saturating_add(w);
            if alt < d[j] {
                d[j] = alt;
                queue.push(Reverse((alt, j)))
            }
        }
    }
    d
}
#[derive(Clone, Copy)]
struct Resistor {
    a: usize,
    b: usize,
    ohms: f64,
}
/// Solve the grounded sparse conductance Laplacian for unit injected current
/// using diagonally preconditioned conjugate gradients. Unconverged solves
/// fall back to a certified single-path bound.
fn potentials(n: usize, rs: &[Resistor], source: usize, sink: usize) -> Option<Vec<f64>> {
    let mut diag = vec![0.0; n];
    for r in rs {
        let g = 1.0 / r.ohms;
        diag[r.a] += g;
        diag[r.b] += g
    }
    let mut x = vec![0.0; n];
    let mut residual = vec![0.0; n];
    residual[source] = 1.0;
    let mut direction = vec![0.0; n];
    direction[source] = 1.0 / diag[source];
    let mut rz = direction[source];
    let mut product = vec![0.0; n];
    for _ in 0..n.saturating_mul(2).clamp(32, 8192) {
        product.fill(0.0);
        for r in rs {
            let flow = (direction[r.a] - direction[r.b]) / r.ohms;
            product[r.a] += flow;
            product[r.b] -= flow
        }
        product[sink] = 0.0;
        let denom = direction
            .iter()
            .zip(&product)
            .map(|(a, b)| a * b)
            .sum::<f64>();
        if denom <= 0.0 || !denom.is_finite() {
            return None;
        }
        let alpha = rz / denom;
        let mut next = 0.0;
        let mut norm = 0.0;
        for i in 0..n {
            x[i] += alpha * direction[i];
            residual[i] -= alpha * product[i];
            norm += residual[i] * residual[i];
            if diag[i] > 0.0 {
                next += residual[i] * residual[i] / diag[i]
            }
        }
        if norm < 1e-20 {
            return Some(x);
        }
        for i in 0..n {
            direction[i] = if diag[i] > 0.0 {
                residual[i] / diag[i]
            } else {
                0.0
            } + (next / rz) * direction[i]
        }
        rz = next;
    }
    None
}
fn worst(pads: &[usize], d: &[u64]) -> usize {
    *pads.iter().max_by_key(|&&i| (d[i], Reverse(i))).unwrap()
}
struct Estimate {
    mode: &'static str,
    ohms: f64,
    upper: Option<f64>,
    pair: [usize; 2],
    info: bool,
}
fn estimate(mode: &'static str, r: u64, a: usize, b: usize) -> Estimate {
    Estimate {
        mode,
        ohms: r as f64 * 1e-12,
        upper: None,
        pair: [a, b],
        info: false,
    }
}
fn diameter(adj: &Adj, pads: &[usize], sweeps: u32, over: impl Fn(f64) -> bool) -> Estimate {
    let small = pads.len() <= 32;
    let mut best = estimate(
        if small {
            "exact_diameter_upper_bound"
        } else {
            "sampled_diameter_lower_bound"
        },
        0,
        pads[0],
        pads[0],
    );
    let mut upper = vec![u64::MAX; pads.len()];
    let mut used = BTreeSet::new();
    let mut pivot = pads[0];
    let mut from_a = vec![];
    let limit = if small {
        pads.len()
    } else {
        pads.len().min(4usize.saturating_add(sweeps as usize))
    };
    for i in 0..limit {
        if small {
            pivot = pads[i]
        }
        used.insert(pivot);
        let d = shortest(adj, &[pivot]);
        let far = worst(pads, &d);
        let ecc = d[far];
        let ohms = ecc as f64 * 1e-12;
        if ohms > best.ohms {
            best.ohms = ohms;
            best.pair = [pivot, far]
        }
        for (u, &p) in upper.iter_mut().zip(pads) {
            *u = (*u).min(ecc.saturating_add(d[p]));
        }
        if small {
            continue;
        }
        let ub = *upper.iter().max().unwrap() as f64 * 1e-12;
        best.upper = Some(ub);
        if i >= 3 && (over(best.ohms) || !over(ub) || ub <= best.ohms) {
            return best;
        }
        if i == 1 {
            from_a = d.clone()
        }
        let candidate = match i {
            0 | 1 => far,
            2 => *pads
                .iter()
                .filter(|p| !used.contains(p))
                .min_by_key(|&&p| (from_a[p].max(d[p]), p))
                .unwrap_or(&far),
            _ => far,
        };
        pivot = if !used.contains(&candidate) && i < 3 {
            candidate
        } else {
            pads.iter()
                .enumerate()
                .filter(|(_, p)| !used.contains(p))
                .max_by_key(|(j, p)| (upper[*j], Reverse(**p)))
                .map_or(pivot, |(_, p)| *p)
        };
    }
    if !small && !over(best.ohms) && best.upper.is_some_and(over) {
        best.mode = "indeterminate_diameter_estimate";
        best.info = true
    }
    best
}

enum SheetBudget {
    Exceeded(f64),
    Within,
    Unresolved,
}

/// The ambient, shorted-sheet network gives a lower bound by Rayleigh monotonicity.
/// Any trial voltage gives R >= (Vs - Vt)^2 / dissipated power, even with residual error.
fn cold_lower(
    net: &Network,
    ideal: &UnionFind<usize>,
    source: usize,
    load: usize,
    ambient: f64,
) -> f64 {
    let (s, t) = (ideal.find(source), ideal.find(load));
    if s == t {
        return 0.0;
    }
    let mut rs = vec![];
    for e in &net.links {
        let [a, b] = e.ends.map(|n| ideal.find(n));
        if a != b {
            rs.push(Resistor {
                a,
                b,
                ohms: physics::resistance(e.length, e.area, ambient),
            });
        }
    }
    let v = potentials(net.nodes, &rs, s, t).unwrap_or_else(|| {
        let mut trial = vec![0.0; net.nodes];
        trial[s] = 1.0;
        trial
    });
    let power = rs
        .iter()
        .map(|r| (v[r.a] - v[r.b]).powi(2) / r.ohms)
        .sum::<f64>();
    let energy_bound = if power > 0.0 {
        (v[s] - v[t]).powi(2) / power
    } else {
        0.0
    };
    // Series bridges also certify a bound if the iterative solve exhausted its budget.
    let mut counts = vec![topology::Counts::default(); net.nodes];
    counts[s].add_role(Terminal::Source);
    counts[t].add_role(Terminal::Load);
    let pairs = rs.iter().map(|r| [r.a, r.b]).collect::<Vec<_>>();
    let bridges = topology::modes(&counts, &pairs)
        .into_iter()
        .zip(&rs)
        .filter(|(mode, _)| *mode == topology::Mode::Series)
        .map(|(_, r)| r.ohms)
        .sum();
    energy_bound.max(bridges)
}

fn sheet_budget(
    net: &Network,
    ideal: &UnionFind<usize>,
    routed: impl Fn() -> Network,
    c: &Rail<'_, '_>,
    known_pair: bool,
    over: impl Fn(f64) -> bool,
) -> SheetBudget {
    let (Some(source), Some(load)) = (
        net.pads.iter().find(|p| p.2 == Terminal::Source),
        net.pads.iter().find(|p| p.2 == Terminal::Load),
    ) else {
        return SheetBudget::Unresolved;
    };
    // Shorting all supplies together and all loads together minimizes dissipation
    // for any allocation of the specified total current across these terminals.
    let mut optimistic = ideal.clone();
    for &(node, _, role) in &net.pads {
        match role {
            Terminal::Source => {
                optimistic.union(node, source.0);
            }
            Terminal::Load => {
                optimistic.union(node, load.0);
            }
            _ => {}
        }
    }
    let ambient = c.ctx.config.ambient_temp_c;
    let lower = cold_lower(net, &optimistic, source.0, load.0, ambient);
    if over(lower) {
        return SheetBudget::Exceeded(lower);
    }
    if !known_pair {
        return SheetBudget::Unresolved;
    }
    // Removing sheet paths and applying the entire current to every resistor on
    // a remaining path bounds the hot resistance from above.
    let routed = routed();
    let mut adj = vec![vec![]; routed.nodes];
    let amps = c.current.unwrap();
    for e in &routed.links {
        let [a, b] = e.ends;
        let hot = ambient + physics::rise(e.area, e.k, amps);
        let weight = libm::ceil(physics::resistance(e.length, e.area, hot) * 1e12) as u64;
        adj[a].push((b, weight));
        adj[b].push((a, weight));
    }
    let starts = routed
        .pads
        .iter()
        .filter(|p| p.2 == Terminal::Source)
        .map(|p| p.0)
        .collect::<Vec<_>>();
    let d = shortest(&adj, &starts);
    if routed
        .pads
        .iter()
        .any(|p| p.2 == Terminal::Load && d[p.0] != u64::MAX && !over(d[p.0] as f64 * 1e-12))
    {
        SheetBudget::Within
    } else {
        SheetBudget::Unresolved
    }
}

pub(super) fn check(
    c: &Rail<'_, '_>,
    net: &Network,
    routed: impl Fn() -> Network,
) -> Vec<Diagnostic> {
    if net.pads.len() < 2 {
        return vec![];
    }
    let current = c.current.unwrap_or(0.0);
    let cfg = &c.ctx.config.thermal;
    let over = |r: f64| {
        let v = physics::quant(r, 1e6) as f64 * 1e-6 * current;
        physics::exceeds(v * 1000.0, cfg.max_ir_drop_mv, 1000.0)
            || c.voltage.is_some_and(|nom| {
                nom > 0.0 && physics::exceeds(v / nom * 100.0, cfg.max_ir_drop_percent, 1e6)
            })
    };
    let mut ideal = UnionFind::new(net.nodes);
    for e in &net.links {
        if e.length == 0 {
            ideal.union(e.ends[0], e.ends[1]);
        }
    }
    let mut groups = ideal.clone();
    for e in &net.links {
        groups.union(e.ends[0], e.ends[1]);
    }
    let uncertain_groups: BTreeSet<_> = net
        .unmodeled_joints
        .iter()
        .map(|&n| groups.find(n))
        .collect();
    let graph = c.ctx.graph;
    let pad_key = |p: usize| {
        let pad = &graph.pads[p];
        (
            &graph.footprints[pad.footprint].reference,
            &pad.number,
            pad.center,
            &pad.uuid,
        )
    };
    // Combine same-function power pins only after establishing physical connectivity.
    let mut primary_groups = BTreeSet::new();
    let mut banks = [BTreeMap::new(), BTreeMap::new()];
    for &(n, p, role) in &net.pads {
        if role == Terminal::Tap {
            continue;
        }
        primary_groups.insert(groups.find(n));
        let pad = &graph.pads[p];
        let key = (
            pad.footprint,
            pad.pin_function
                .as_deref()
                .unwrap_or_default()
                .to_ascii_uppercase(),
        );
        banks[usize::from(role != Terminal::Source)]
            .entry(key)
            .or_insert_with(Vec::new)
            .push(n);
    }
    let known_pair = primary_groups.len() == 1
        && banks.iter().all(|owners| owners.len() == 1)
        && banks[0].keys().next().map(|k| k.0) != banks[1].keys().next().map(|k| k.0);
    if known_pair {
        for nodes in banks.iter().flat_map(|b| b.values()) {
            for &n in &nodes[1..] {
                ideal.union(nodes[0], n);
            }
        }
    }
    let mut endpoints = BTreeMap::<usize, BTreeSet<usize>>::new();
    let mut terminals = BTreeMap::<usize, BTreeMap<usize, (usize, bool, bool)>>::new();
    for &(node, p, role) in &net.pads {
        if role != Terminal::Tap {
            if uncertain_groups.contains(&groups.find(node)) {
                endpoints.entry(groups.find(node)).or_default().insert(p);
            }
            let row = terminals
                .entry(groups.find(node))
                .or_default()
                .entry(ideal.find(node))
                .or_insert((p, false, false));
            if pad_key(p) < pad_key(row.0) {
                row.0 = p;
            }
            row.1 |= role == Terminal::Source;
            row.2 |= role == Terminal::Load;
        }
    }
    let mut edges = BTreeMap::<usize, Vec<_>>::new();
    for e in &net.links {
        let [a, b] = e.ends.map(|n| ideal.find(n));
        if a != b {
            edges.entry(groups.find(a)).or_default().push((a, b, e));
        }
    }
    let mut out = vec![];
    for (group, pads) in terminals {
        if let Some(ends) = endpoints.get(&group).filter(|p| p.len() >= 2) {
            let mut ends = ends.iter().copied().collect::<Vec<_>>();
            ends.sort_by_key(|&p| pad_key(p));
            let pad = &graph.pads[ends[0]];
            let refs = ends
                .iter()
                .map(|&p| graph.footprints[graph.pads[p].footprint].reference.clone())
                .collect::<BTreeSet<_>>();
            if refs.len() < 2 {
                continue;
            }
            let budget = if primary_groups.len() == 1 {
                sheet_budget(net, &ideal, &routed, c, known_pair, over)
            } else {
                SheetBudget::Unresolved
            };
            let (mode, severity, confidence, lower) = match budget {
                SheetBudget::Within => continue,
                SheetBudget::Exceeded(r) => (
                    "sheet_resistance_lower_bound",
                    Severity::Warning,
                    Confidence::High,
                    Some(r),
                ),
                SheetBudget::Unresolved => (
                    "unmodeled_sheet_resistance",
                    Severity::Info,
                    Confidence::Medium,
                    None,
                ),
            };
            let mut d = c.finding(
                "THM-002",
                mode,
                "board",
                Some(pad.center),
                refs.into_iter().collect(),
                severity,
                confidence,
            );
            d.location.line = pad.source_line;
            d.message = if let Some(r) = lower {
                let mv = physics::quant(r, 1e6) as f64 * current / 1000.0;
                number(&mut d, "resistance_lower_bound_mohm", r * 1000.0);
                number(&mut d, "voltage_drop_mv", mv);
                if let Some(v) = c.voltage.filter(|&v| v > 0.0) {
                    number(&mut d, "voltage_drop_pct", mv / (10.0 * v));
                }
                format!(
                    "{} exceeds its voltage-drop budget even with ideal pours. The modeled copper alone drops at least {mv:.3} mV at {current} A.",
                    c.name
                )
            } else {
                format!(
                    "The resistance between terminals on {} depends on extended copper whose sheet resistance is unresolved.",
                    c.name
                )
            };
            number(&mut d, "current_a", current);
            d.metrics
                .insert("resistance_mode".into(), MetricValue::Text(mode.into()));
            d.kicad_uuids = ends
                .iter()
                .filter_map(|&p| graph.pads[p].uuid.clone())
                .collect();
            let keys = ends
                .iter()
                .map(|&p| {
                    let (reference, number, center, _) = pad_key(p);
                    format!("{reference}.{number}@{},{}", center.x, center.y)
                })
                .collect::<Vec<_>>();
            identify(&mut d, &keys);
            out.push(d);
            continue;
        }
        if pads.len() < 2 {
            continue;
        }
        let Some(edges) = edges.get(&group) else {
            continue;
        };
        let mut dense = BTreeMap::new();
        for &(a, b, _) in edges {
            for u in [a, b] {
                let n = dense.len();
                dense.entry(u).or_insert(n);
            }
        }
        let n = dense.len();
        let mut adj = vec![vec![]; n];
        let mut rs = vec![];
        for &(a, b, e) in edges {
            let temp = c.ctx.config.ambient_temp_c + physics::rise(e.area, e.k, current);
            let ohms = physics::resistance(e.length, e.area, temp);
            let (a, b) = (dense[&a], dense[&b]);
            rs.push(Resistor { a, b, ohms });
            let weight = (libm::round(ohms * 1e12) as u64).max(1);
            adj[a].push((b, weight));
            adj[b].push((a, weight));
        }
        let mut sources = vec![];
        let mut loads = vec![];
        let mut refs = BTreeMap::new();
        for (i, (p, source, load)) in pads {
            let i = dense[&i];
            if source {
                sources.push(i)
            }
            if load {
                loads.push(i)
            }
            refs.insert(i, p);
        }
        let known = !sources.is_empty() && !loads.is_empty();
        let eff = if let (true, [s], [t]) = (known_pair, sources.as_slice(), loads.as_slice()) {
            if s == t {
                continue;
            }
            // Update operating resistivity from each branch's own solved DC current.
            let mut result = None;
            for _ in 0..50 {
                let Some(v) = potentials(n, &rs, *s, *t) else {
                    break;
                };
                let mut change = 0.0_f64;
                for (r, &(_, _, e)) in rs.iter_mut().zip(edges) {
                    let amps = current * ((v[r.a] - v[r.b]) / r.ohms).abs();
                    let temp = c.ctx.config.ambient_temp_c + physics::rise(e.area, e.k, amps);
                    let next = physics::resistance(e.length, e.area, temp);
                    change = change.max(((next - r.ohms) / r.ohms).abs());
                    r.ohms = (next + r.ohms) * 0.5;
                }
                if change < 1e-9 {
                    result = Some(Estimate {
                        mode: "nodal_effective",
                        ohms: v[*s],
                        upper: None,
                        pair: [*s, *t],
                        info: false,
                    });
                    break;
                }
            }
            result
        } else {
            None
        };
        let est = if let Some(e) = eff {
            e
        } else if known {
            let d = shortest(&adj, &sources);
            let t = worst(&loads, &d);
            let back = shortest(&adj, &[t]);
            let s = *sources.iter().min_by_key(|&&s| (back[s], s)).unwrap();
            estimate("single_path_upper_bound", d[t], s, t)
        } else {
            let nodes = refs.keys().copied().collect::<Vec<_>>();
            diameter(
                &adj,
                &nodes,
                c.setting("THM-002")
                    .and_then(|r| r.max_refinement_sweeps)
                    .unwrap_or(8),
                over,
            )
        };
        if !est.info && !over(est.ohms) {
            continue;
        }
        let [a, b] = est.pair.map(|i| refs[&i]);
        let ref_of = |i: usize| {
            c.ctx.graph.footprints[c.ctx.graph.pads[i].footprint]
                .reference
                .clone()
        };
        let (start, end) = (ref_of(a), ref_of(b));
        let mv = physics::quant(est.ohms, 1e6) as f64 * current / 1000.0;
        let mut d = c.finding(
            "THM-002",
            est.mode,
            "board",
            Some(c.ctx.graph.pads[b].center),
            vec![start.clone(), end.clone()],
            if est.info {
                Severity::Info
            } else {
                Severity::Warning
            },
            if est.mode == "nodal_effective" {
                Confidence::High
            } else {
                Confidence::Medium
            },
        );
        d.message = if est.info {
            format!(
                "The resistance bounds for {} straddle the voltage-drop budget. Declare source_refs to resolve the supply path.",
                c.name
            )
        } else {
            format!(
                "{} screens at {mv:.3} mV between {start} and {end} using {}.",
                c.name, est.mode
            )
        };
        d.location.line = c.ctx.graph.pads[b].source_line;
        number(&mut d, "current_a", current);
        number(&mut d, "path_resistance_mohm", est.ohms * 1000.0);
        number(&mut d, "voltage_drop_mv", mv);
        if let Some(v) = c.voltage.filter(|&v| v > 0.0) {
            number(&mut d, "voltage_drop_pct", mv / (10.0 * v))
        }
        if let Some(ub) = est.upper {
            number(&mut d, "resistance_upper_bound_mohm", ub * 1000.0)
        }
        for (key, value) in [
            ("start_ref", start),
            ("end_ref", end),
            ("resistance_mode", est.mode.into()),
        ] {
            d.metrics.insert(key.into(), MetricValue::Text(value));
        }
        let keys = [a, b].map(|i| {
            let pad = &c.ctx.graph.pads[i];
            format!(
                "{}.{}@{},{}",
                ref_of(i),
                pad.number,
                pad.center.x,
                pad.center.y
            )
        });
        identify(&mut d, &keys);
        out.push(d);
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parallel_branches_have_half_the_resistance() {
        let r = Resistor {
            a: 0,
            b: 1,
            ohms: 0.1,
        };
        let v = potentials(2, &[r, r], 0, 1).unwrap();
        assert!((v[0] - 0.05).abs() < 1e-12);
        assert!((1.5 * v[0] - 0.075).abs() < 1e-12);
    }
}
