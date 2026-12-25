//! Score frozen human reviews independently of current findings.
use super::{
    check_report, mutations,
    pins::{self, MANIFEST, Pin},
};
use crate::util::*;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    bin: PathBuf,
    #[arg(long)]
    cache: PathBuf,
    #[arg(long)]
    reports: PathBuf,
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value = "tests/corpus/labels.json")]
    labels: PathBuf,
    #[arg(long)]
    require_release: bool,
    #[arg(long)]
    aggregate_only: bool,
}

type Reports = BTreeMap<String, Value>;
type Counts = BTreeMap<&'static str, usize>;
fn array(v: &Value) -> Result<&[Value]> {
    Ok(v.as_array().context("expected array")?)
}

fn object(v: &Value) -> Result<&serde_json::Map<String, Value>> {
    v.as_object().context("expected object")
}

pub(super) fn core() -> BTreeSet<String> {
    [("DFM", 12), ("EE", 12), ("THM", 5), ("RP", 4)]
        .into_iter()
        .flat_map(|(engine, n)| (1..=n).map(move |i| format!("{engine}-{i:03}")))
        .collect()
}

/// Independent conversion for positive source dimensions. No floating-point parsing.
pub(super) fn nm(raw: &str) -> Result<i64> {
    let (whole, frac) = raw.split_once('.').unwrap_or((raw, ""));
    let frac = frac.trim_end_matches('0');
    ensure!(
        frac.len() <= 6 && frac.bytes().all(|b| b.is_ascii_digit()),
        "invalid dimension {raw}"
    );
    let n = format!("{whole}{frac:0<6}").parse()?;
    Ok(n)
}

fn width_audit(source: &str, report: &Value) -> Result<Option<Value>> {
    let profiles = array(&report["project"]["fab_profiles"])?;
    let limit = match profiles {
        [id] if id == "jlcpcb-2l-1oz" => 127_000,
        [id] if id == "jlcpcb-4l-1oz" => 90_000,
        _ => return Ok(None),
    };
    static OBJECT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\t\((segment|arc)\s").unwrap());
    static WIDTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(width\s+([0-9.]+)\)").unwrap());
    static UID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\(uuid\s+"?([a-f0-9-]{36})"?\)"#).unwrap());
    static COUNT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^(?:\s*\(segment|\t\(arc)\s").unwrap());
    let mut seen = BTreeSet::new();
    let mut expected = BTreeSet::new();
    for m in OBJECT.find_iter(source) {
        let body = source[m.start()..]
            .split_once("\n\t)")
            .context("unclosed track")?
            .0;
        let width = WIDTH.captures(body).context("track width")?;
        let uid = UID.captures(body).context("track UUID")?[1].to_owned();
        ensure!(seen.insert(uid.clone()), "duplicate routed primitive");
        if nm(&width[1])? < limit {
            expected.insert(uid);
        }
    }
    ensure!(
        !seen.is_empty() && seen.len() == COUNT.find_iter(source).count(),
        "unsupported source layout"
    );
    let mut detected = BTreeSet::new();
    for d in array(&report["diagnostics"])? {
        if d["rule_id"] == "DFM-001" && d["subtype"] == "trace_width" {
            let ids = array(&d["kicad_uuids"])?;
            ensure!(
                ids.len() == 1
                    && d["severity"] == "error"
                    && detected.insert(ids[0].as_str().context("UUID")?.to_owned()),
                "ambiguous width finding"
            );
        }
    }
    Ok(Some(json!({
        "opportunities": seen.len(),
        "tp": expected.intersection(&detected).collect::<Vec<_>>(),
        "fp": detected.difference(&expected).collect::<Vec<_>>(),
        "fn": expected.difference(&detected).collect::<Vec<_>>(),
    })))
}

fn silk(lines: &[&str], line: usize, d: &Value) -> bool {
    let Some(&head) = line.checked_sub(1).and_then(|i| lines.get(i)) else {
        return false;
    };
    let indent = &head[..head.len() - head.trim_start().len()];
    let mut body = vec![];
    let mut closed = false;
    for s in &lines[line..] {
        let Some(s) = s.strip_prefix(indent) else {
            return false;
        };
        if s == ")" {
            closed = true;
            break;
        }
        if !s.starts_with('\t') {
            return false;
        }
        body.push(s.trim());
    }
    let metrics = &d["metrics"];
    let Ok(layer) = field(metrics, "layer") else {
        return false;
    };
    if !closed
        || !matches!(layer, "F.SilkS" | "B.SilkS")
        || !body
            .iter()
            .any(|s| s.starts_with(&format!("(layer \"{layer}\"")))
        || body.iter().any(|s| matches!(*s, "(hide)" | "(hide yes)"))
    {
        return false;
    }
    let text = ["(property ", "(fp_text ", "(gr_text "]
        .iter()
        .any(|s| head.trim_start().starts_with(s));
    let (prefix, limit) = match d["subtype"].as_str() {
        Some("text_height") => ("(size ", 1_000_000),
        Some("stroke_width") => (if text { "(thickness " } else { "(width " }, 150_000),
        _ => return false,
    };
    let mut values = body.iter().filter_map(|s| {
        let raw = s.strip_prefix(prefix)?.strip_suffix(')')?;
        let number = if prefix == "(size " {
            let (a, b) = raw.split_once(' ')?;
            nm(b).ok()?;
            a
        } else {
            raw
        };
        nm(number).ok()
    });
    let Some(v) = values.next() else { return false };
    values.next().is_none()
        && v > 0
        && v < limit
        && nm(&metrics["measured_mm"].to_string()).ok() == Some(v)
        && nm(&metrics["limit_mm"].to_string()).ok() == Some(limit)
}

fn evidence(path: &Path, rows: &[Pin]) -> Result<Value> {
    #[derive(serde::Deserialize)]
    struct Labels {
        production: indexmap::IndexMap<String, Value>,
        cases: Vec<Value>,
        schema: u8,
        manifest_sha256: String,
    }
    let input: Labels = load(path)?;
    let production = &input.production;
    let mut labels = json!({
        "production": production,
        "cases": input.cases,
        "schema": input.schema,
        "manifest_sha256": input.manifest_sha256,
    });
    if production.is_empty() {
        return Ok(labels);
    }

    type Cases = indexmap::IndexMap<String, String>;
    #[derive(serde::Deserialize)]
    struct Review {
        schema: u8,
        manifest_sha256: String,
        methods: Value,
        boards: BTreeMap<String, indexmap::IndexMap<String, Cases>>,
    }
    // Keep the reviewer's ordering of groups and individual case locators.
    let review: Review = load(path.with_file_name("review_cohort.json"))?;
    ensure!(
        review.schema == 1
            && review.manifest_sha256 == labels["manifest_sha256"]
            && review.boards.len() == production.len()
            && production.keys().all(|k| review.boards.contains_key(k)),
        "review inventory differs"
    );
    let mut extra = vec![];
    for (repo, proof) in production {
        let row = rows
            .iter()
            .find(|r| r.repository == *repo)
            .context("unknown reviewed board")?;
        let readme = field(proof, "readme")?;
        ensure!(
            proof["entry"] == row.entry
                && proof["revision"] == row.revision
                && proof["sha256"] == row.sha256
                && readme.eq_ignore_ascii_case("README.md")
                && row
                    .notices
                    .get(readme)
                    .is_some_and(|s| proof["readme_sha256"] == *s)
                && proof["readme_line"].as_u64().unwrap_or(0) > 0,
            "stale evidence for {repo}"
        );
        let groups = &review.boards[repo];
        ensure!(!groups.is_empty(), "empty groups");
        for (group, cases) in groups {
            let rule = group.split_once('/').context("invalid review group")?.0;
            let method = &review.methods[group];

            ensure!(!cases.is_empty(), "empty review");
            for (locator, ids) in cases {
                let keys: Vec<_> = ids.split_whitespace().collect();
                ensure!(
                    !locator.trim().is_empty()
                        && !keys.is_empty()
                        && keys.iter().all(|s| s.len() == 16
                            && s.bytes()
                                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())),
                    "invalid production case"
                );
                extra.push(json!({
                    "repository": repo,
                    "rule": rule,
                    "defect": format!("{group} {locator}"),
                    "reviewer": proof["reviewer"],
                    "evidence": method["evidence"],
                    "kind": method["kind"],
                    "fingerprints": keys,
                    "regression": method["regression"].as_bool().unwrap_or(false),
                }));
            }
        }
    }
    labels["cases"]
        .as_array_mut()
        .context("cases")?
        .extend(extra);
    Ok(labels)
}

fn ratio(a: usize, b: usize) -> Option<f64> {
    (b != 0).then_some(a as f64 / b as f64)
}

fn included(d: &Value) -> bool {
    matches!(d["severity"].as_str(), Some("warning" | "error"))
}

fn score(
    catalog: &[Value],
    reports: &Reports,
    evidence: &Value,
    digest: &str,
    seeds: &[Value],
) -> Result<Value> {
    ensure!(
        evidence["schema"] == 1 && evidence["manifest_sha256"] == digest,
        "wrong corpus revision"
    );
    let core = core();
    let rules: BTreeMap<_, _> = catalog
        .iter()
        .filter_map(|r| {
            r["id"]
                .as_str()
                .filter(|s| core.contains(*s))
                .map(|s| (s, r))
        })
        .collect();
    ensure!(
        rules.len() == core.len() && !reports.is_empty(),
        "incomplete rule catalog or missing reports"
    );
    let production = object(&evidence["production"])?;
    let mut problems = vec![];
    if production.len() < 25 {
        problems.push(format!(
            "production evidence for {}/25 boards",
            production.len()
        ));
    }
    for (repo, p) in production {
        ensure!(
            reports.contains_key(repo)
                && !field(p, "reviewer")?.trim().is_empty()
                && !field(p, "evidence")?.trim().is_empty(),
            "missing production evidence"
        );
    }
    let mut active = BTreeMap::new();
    for (repo, r) in reports {
        for d in array(&r["diagnostics"])? {
            if core.contains(field(d, "rule_id")?) {
                ensure!(
                    active
                        .insert((repo.as_str(), field(d, "fingerprint")?), d)
                        .is_none(),
                    "duplicate diagnostic"
                );
            }
        }
    }
    let mut counts: BTreeMap<_, Counts> = rules
        .keys()
        .map(|&r| {
            (
                r,
                Counts::from([
                    ("tp", 0),
                    ("fp", 0),
                    ("tn", 0),
                    ("fn", 0),
                    ("seed_tp", 0),
                    ("seed_fn", 0),
                ]),
            )
        })
        .collect();
    let mut defects = BTreeSet::new();
    for seed in seeds {
        let repo = field(seed, "repository")?;
        let rule = field(seed, "rule")?;
        let detected = seed["detected"].as_bool().context("seed detection")?;
        ensure!(
            reports.contains_key(repo)
                && seed["kind"] == "seeded_real_board"
                && detected != array(&seed["hits"])?.is_empty()
                && defects.insert((repo, rule, field(seed, "feature")?)),
            "duplicate or unknown seed"
        );
        *counts
            .get_mut(rule)
            .context("unknown seed rule")?
            .entry(if detected { "seed_tp" } else { "seed_fn" })
            .or_default() += 1;
    }
    let mut cases = vec![];
    let mut reviewed = BTreeSet::new();
    let mut severities = BTreeMap::<&str, Counts>::new();
    let mut summary = json!({"boards": production.len(), "tp": 0, "fp": 0, "fn": 0, "tn": 0});
    for case in array(&evidence["cases"])? {
        let (repo, rule, kind, defect) = (
            field(case, "repository")?,
            field(case, "rule")?,
            field(case, "kind")?,
            field(case, "defect")?,
        );
        ensure!(
            reports.contains_key(repo)
                && matches!(kind, "real_issue" | "clean")
                && !field(case, "reviewer")?.trim().is_empty()
                && !field(case, "evidence")?.trim().is_empty()
                && !defect.trim().is_empty()
                && defects.insert((repo, rule, defect)),
            "incomplete or duplicate label"
        );
        let keys = array(&case["fingerprints"])?;
        ensure!(!keys.is_empty(), "missing fingerprints");
        let mut severity = None;
        for fp in keys {
            let key = (repo, fp.as_str().context("fingerprint")?);
            ensure!(reviewed.insert(key), "reused fingerprint");
            if let Some(d) = active.get(&key).filter(|d| included(d)) {
                ensure!(d["rule_id"] == rule, "wrong rule");
                if severity != Some("error") {
                    severity = Some(field(d, "severity")?);
                }
            }
        }
        let verdict = match (kind == "clean", severity.is_some()) {
            (true, true) => "fp",
            (true, false) => "tn",
            (false, true) => "tp",
            (false, false) => "fn",
        };
        *counts
            .get_mut(rule)
            .context("unknown rule")?
            .entry(verdict)
            .or_default() += 1;
        let mut decision = case.clone();
        decision["verdict"] = json!(verdict);
        cases.push(decision);
        if production.contains_key(repo) {
            summary[verdict] = json!(summary[verdict].as_u64().unwrap() + 1);
            if let Some(s) = severity {
                *severities.entry(s).or_default().entry(verdict).or_default() += 1;
            }
        }
    }
    let findings: Vec<_> = active
        .iter()
        .filter(|((repo, _), d)| production.contains_key(*repo) && included(d))
        .map(|(k, _)| k)
        .collect();
    let outstanding = findings.iter().filter(|k| !reviewed.contains(**k)).count();
    summary["findings"] = json!(findings.len());
    summary["unreviewed"] = json!(outstanding);
    if outstanding != 0 {
        problems.push(format!("{outstanding} unreviewed production findings"));
    }
    let mut rates = json!({});
    for (s, limit) in [("error", 0.05), ("warning", 0.15)] {
        let c = severities.entry(s).or_default();
        let tp = *c.entry("tp").or_default();
        let fp = *c.entry("fp").or_default();
        let rate = ratio(fp, tp + fp);
        rates[s] = json!({"tp": tp, "fp": fp, "false_fraction": rate});
        if rate.is_none_or(|r| r >= limit) {
            problems.push(format!("{s} false-positive fraction missing or >= {limit}"));
        }
    }
    let mut result = json!({});
    for (rule, c) in counts {
        let meta = rules[rule];
        let n = c["tp"] + c["fn"];
        let recall = ratio(c["tp"], n);
        result[rule] = json!(c);
        result[rule]["recall"] = json!(recall);
        result[rule]["precision"] = json!(ratio(c["tp"], c["tp"] + c["fp"]));
        let threshold = if meta["confidence"] == "medium" {
            0.85
        } else {
            0.90
        };
        if (n > 0 && c["tp"] == 0) || (n >= 5 && recall.unwrap() < threshold) {
            problems.push(format!("{rule} recall below threshold"));
        }
        if n < 5
            && matches!(meta["default_severity"].as_str(), Some("error" | "warning"))
            && (c["seed_tp"] < 3 || c["seed_fn"] > 0)
        {
            problems.push(format!(
                "{rule} needs three passing seeded cases or demotion"
            ));
        }
    }
    Ok(json!({
        "manifest_sha256": digest,
        "rules": result,
        "production": rates,
        "blockers": problems,
        "cases": cases,
        "production_boards": production.keys().collect::<Vec<_>>(),
        "production_summary": summary,
    }))
}

fn cohort(
    rows: &[Pin],
    reports: &Reports,
    widths: &Reports,
    cache: &Path,
    labels: &Value,
) -> Result<Value> {
    let mut reviewed = BTreeSet::new();
    for c in array(&labels["cases"])? {
        for key in array(&c["fingerprints"])? {
            reviewed.insert((
                field(c, "repository")?,
                key.as_str().context("fingerprint")?,
            ));
        }
    }
    let mut cohort = json!({});
    let core = core();
    for (repo, proof) in object(&labels["production"])? {
        let pin = rows
            .iter()
            .find(|r| r.repository == *repo)
            .context("missing production board")?;
        let dir = pin.folder(cache);
        let source = fs::read_to_string(dir.join(&pin.entry).with_extension("kicad_pcb"))?;
        let lines: Vec<_> = source.lines().collect();
        let readme = field(proof, "readme")?;
        let line = proof["readme_line"].as_u64().context("line")? as usize;
        ensure!(
            line <= fs::read_to_string(dir.join(readme))?.lines().count(),
            "missing build evidence"
        );
        let url = format!(
            "https://github.com/{repo}/blob/{}/{readme}#L{line}",
            pin.revision
        );
        let mut queue = BTreeMap::<_, Vec<_>>::new();
        let mut confirmed = vec![];
        for d in array(&reports[repo]["diagnostics"])? {
            let rule = field(d, "rule_id")?;
            if !core.contains(rule) || !included(d) {
                continue;
            }
            let fp = field(d, "fingerprint")?;
            if rule == "DFM-008"
                && silk(
                    &lines,
                    d["location"]["line"].as_u64().unwrap_or(0) as usize,
                    d,
                )
            {
                confirmed.push(fp);
            }
            if !reviewed.contains(&(repo.as_str(), fp)) {
                queue.entry(rule).or_default().push(fp);
            }
        }
        let counts = widths.get(repo).map(|w| {
            ["tp", "fp", "fn"]
                .map(|k| (k, w[k].as_array().unwrap().len()))
                .into_iter()
                .collect::<BTreeMap<_, _>>()
        });
        cohort[repo] = json!({
            "build_evidence": url,
            "note": proof["evidence"],
            "production_reviewed": queue.is_empty(),
            "width_counts": counts,
            "silk_dimensions_confirmed": confirmed,
            "pending_review": queue,
        });
    }
    Ok(cohort)
}

impl Options {
    pub fn run(self) -> Result<()> {
        let (rows, digest) = pins::manifest(Path::new(MANIFEST), true)?;
        let mut reports = Reports::new();
        let mut widths = Reports::new();
        let mut coverage = true;
        for row in &rows {
            let mut report: Value = load(self.reports.join(format!("{}.json", row.sha256)))?;
            let path = row.cached(&self.cache, true)?;
            check_report(row, &report)?;
            ensure!(
                report["project"]["fab"] == "jlcpcb"
                    && report["project"]["silkscreen"] == "standard",
                "wrong profile"
            );
            let audit = width_audit(
                &fs::read_to_string(path.with_extension("kicad_pcb"))?,
                &report,
            )
            .with_context(|| row.repository.clone())?;
            // The reviewed four-layer teensy board does not have a 1 oz stackup.
            coverage &= audit.is_some()
                == (matches!(row.layers, 2 | 4)
                    && row.repository != "forrestrae/teensy-sound-sensor-pcb");
            if let Some(audit) = audit {
                widths.insert(row.repository.clone(), audit);
            }
            if let Some(list) = report["diagnostics"].as_array_mut() {
                for d in list {
                    d.as_object_mut().context("diagnostic")?.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "rule_id"
                                | "fingerprint"
                                | "severity"
                                | "location"
                                | "subtype"
                                | "metrics"
                        )
                    });
                }
            }
            reports.insert(
                row.repository.clone(),
                json!({"diagnostics": report["diagnostics"].take()}),
            );
        }
        let labels = evidence(&self.labels, &rows)?;
        let bin = self.bin.canonicalize()?;
        let catalog: Vec<Value> =
            serde_json::from_str(&output(Command::new(&bin).args(["list-rules", "--json"]))?)?;
        let seeds = mutations::seeds(&bin, &rows, &self.cache)?;
        let mut result = score(&catalog, &reports, &labels, &digest, &seeds)?;
        let cohort = cohort(&rows, &reports, &widths, &self.cache, &labels)?;
        let mut totals = json!({
            "boards": widths.len(),
            "opportunities": widths.values().map(|w|w["opportunities"].as_u64().unwrap()).sum::<u64>(),
        });
        for k in ["tp", "fp", "fn"] {
            totals[k] = json!(
                widths
                    .values()
                    .map(|w| w[k].as_array().unwrap().len())
                    .sum::<usize>()
            );
        }
        let detected = seeds.iter().filter(|s| s["detected"] == true).count();
        let passed = coverage
            && detected == seeds.len()
            && totals["fp"] == 0
            && totals["fn"] == 0
            && !array(&result["cases"])?
                .iter()
                .any(|c| c["regression"] == true && (c["verdict"] == "fp" || c["verdict"] == "fn"))
            && (!self.require_release || array(&result["blockers"])?.is_empty());
        println!(
            "Trace width {totals}\nSeeded {detected}/{}\nProduction {}\nBlockers {}",
            seeds.len(),
            result["production_summary"],
            result["blockers"]
        );
        if self.aggregate_only {
            result.as_object_mut().unwrap().retain(|k, _| {
                matches!(
                    k.as_str(),
                    "manifest_sha256" | "rules" | "production" | "production_summary" | "blockers"
                )
            });
            result["trace_width"] = totals;
            result["mutations"] = json!({"detected": detected, "total": seeds.len()});
        } else {
            result["review_cohort"] = cohort;
            result["mutations"] = Value::Array(seeds);
            result["trace_width"] = json!(widths);
        }
        write(self.out, pretty(&result)?)?;
        ensure!(passed, "accuracy gate failed");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
