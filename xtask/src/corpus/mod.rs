pub mod accuracy;
mod mutations;
pub mod parity;
pub mod performance;
mod pins;

use crate::util::*;
use anyhow::{Context, Result, ensure};
use pins::{MANIFEST, Pin};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt::Write, path::PathBuf, process::Command, time::Instant};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    bin: PathBuf,
    #[arg(long, default_value = MANIFEST)]
    manifest: PathBuf,
    #[arg(long)]
    cache: PathBuf,
    #[arg(long)]
    offline: bool,
    #[arg(long)]
    aggregate_only: bool,
    #[arg(long)]
    reports: Option<PathBuf>,
    #[arg(long, default_value_t = 1)]
    jobs: usize,
    #[arg(long, default_value_t = 30)]
    timeout: u64,
    #[arg(long, default_value_t = 0)]
    limit: usize,
    #[arg(long)]
    determinism: bool,
    #[arg(long, default_value_t = 0.995)]
    min_parse_rate: f64,
    #[arg(long)]
    json_out: Option<PathBuf>,
    #[arg(long)]
    markdown_out: Option<PathBuf>,
}

fn check_report(row: &Pin, report: &Value) -> Result<()> {
    let p = &report["project"];
    let version = &p["kicad_version_detected"];
    ensure!(
        report["schema"] == "boardproof.report.v1"
            && p["entry"] == row.entry.replace(".kicad_pro", ".kicad_pcb")
            && (version == row.version || version == &row.version.to_string())
            && p["copper_layers"] == row.layers,
        "wrong report for {}",
        row.repository
    );
    Ok(())
}

fn failure(code: i32, error: &str, second: bool) -> Option<&'static str> {
    if error.contains("panicked") || error.contains("stack overflow") {
        return Some("crash");
    }
    match code {
        0 | 1 => None,
        2 => Some("invalid_run"),
        3 if second => Some("nondeterministic"),
        3 => Some("parse_error"),
        _ => Some("crash"),
    }
}

impl Options {
    fn threads(&self) -> &'static [u8] {
        if self.determinism { &[1, 8] } else { &[1] }
    }

    fn board(&self, row: &Pin) -> Result<Value> {
        if let Err(e) = row.cached(&self.cache, self.offline) {
            return Ok(json!({"status": "fetch_error", "error": e.to_string()}));
        }
        let mut first = None;
        for threads in self.threads() {
            let mut cmd = Command::new(&self.bin);
            cmd.current_dir(row.folder(&self.cache))
                .args([
                    "check",
                    &row.entry,
                    "--format",
                    "json",
                    "--color",
                    "never",
                    "--as-of",
                    "2026-12-01",
                    "--fab",
                    "jlcpcb",
                ])
                .env("RAYON_NUM_THREADS", threads.to_string());
            let start = Instant::now();
            let (code, bytes, err) = match capture(&mut cmd, self.timeout) {
                Err(e) if e.to_string() == "timeout" => {
                    return Ok(json!({
                        "status": "timeout",
                        "threads": threads,
                        "error": format!("exceeded {}s",self.timeout),
                    }));
                }
                res => res?,
            };
            let ms = (start.elapsed().as_secs_f64() * 1e6).round() / 1000.;
            if let Some(status) = failure(code, &err, first.is_some()) {
                return Ok(json!({
                    "status": status,
                    "threads": threads,
                    "exit_code": code,
                    "error": err.chars().take(600).collect::<String>(),
                }));
            }
            if let Some((c, b, _)) = &first {
                if (*c, b) != (code, &bytes) {
                    return Ok(json!({
                        "status": "nondeterministic",
                        "error": "exit code or JSON bytes differ",
                    }));
                }
            } else {
                first = Some((code, bytes, ms));
            }
        }
        let (code, bytes, runtime) = first.context("no results")?;
        let report: Value = serde_json::from_slice(&bytes)?;
        check_report(row, &report)?;
        let project = &report["project"];
        let findings = report["diagnostics"]
            .as_array()
            .context("missing diagnostics")?;
        let mut severity = BTreeMap::new();
        let mut rules = BTreeMap::new();
        for d in findings {
            *severity.entry(field(d, "severity")?).or_insert(0usize) += 1;
            *rules.entry(field(d, "rule_id")?).or_insert(0usize) += 1;
        }
        if let Some(dir) = &self.reports {
            write(dir.join(format!("{}.json", row.sha256)), bytes)?;
        }
        Ok(json!({
            "status": "ok",
            "exit_code": code,
            "runtime_ms": runtime,
            "copper_layers": row.layers,
            "kicad_version": project["kicad_version_detected"],
            "total_diagnostics": findings.len(),
            "by_severity": severity,
            "by_rule": rules,
            "engine_coverage": project["engine_coverage"],
        }))
    }

    pub fn run(mut self) -> Result<()> {
        ensure!(
            self.min_parse_rate > 0.
                && self.min_parse_rate <= 1.
                && self.timeout > 0
                && self.jobs > 0,
            "invalid limits"
        );
        self.bin = self.bin.canonicalize()?;
        let (mut rows, digest) = pins::manifest(&self.manifest, self.limit == 0)?;
        if self.limit != 0 {
            rows.truncate(self.limit);
        }
        let results = rayon::ThreadPoolBuilder::new()
            .num_threads(self.jobs)
            .build()?
            .install(|| {
                rows.par_iter()
                    .map(|row| {
                        let result = self.board(row).unwrap_or_else(
                            |e| json!({"status": "invalid_run", "error": e.to_string()}),
                        );
                        let mut item = json!(row);
                        item.as_object_mut()
                            .unwrap()
                            .extend(result.as_object().unwrap().clone());
                        item
                    })
                    .collect::<Vec<_>>()
            });
        let mut statuses = BTreeMap::new();
        let mut times = vec![];
        let mut rules = BTreeMap::new();
        for item in &results {
            let status = field(item, "status")?;
            *statuses.entry(status).or_insert(0usize) += 1;
            if !self.aggregate_only {
                println!(
                    "[{status}] {} {}",
                    field(item, "repository")?,
                    item["error"].as_str().unwrap_or_default()
                );
            }
            if status == "ok" {
                times.push(item["runtime_ms"].as_f64().unwrap());
                for (rule, count) in item["by_rule"].as_object().unwrap() {
                    let (boards, total) = rules.entry(rule).or_insert((0usize, 0u64));
                    *boards += 1;
                    *total += count.as_u64().unwrap();
                }
            }
        }
        times.sort_by(f64::total_cmp);
        let pct = |n: usize| {
            times
                .get((times.len() * n).div_ceil(100).saturating_sub(1))
                .copied()
                .unwrap_or(0.)
        };
        let distribution = rules
            .into_iter()
            .map(|(r, (b, t))| (r, json!({"boards": b, "total": t})))
            .collect::<BTreeMap<_, _>>();
        let mut summary = json!({
            "schema": 1,
            "manifest_sha256": digest,
            "as_of": "2026-12-01",
            "threads": self.threads(),
            "fab": "jlcpcb",
            "total_boards": rows.len(),
            "ok_boards": times.len(),
            "statuses": statuses,
            "parse_rate_pct": 100.*times.len() as f64/rows.len().max(1) as f64,
            "latency_ms": {"p50":pct(50),"p95":pct(95),"max":pct(100)},
            "rule_distribution": distribution,
            "limited": self.limit>0,
        });
        let passed = passes(&statuses, times.len(), rows.len(), self.min_parse_rate);
        if !self.aggregate_only {
            summary["boards"] = Value::Array(results);
        }
        if let Some(out) = self.json_out {
            write(out, pretty(&summary)?)?;
        }
        if let Some(out) = self.markdown_out {
            write(out, markdown(&summary)?)?;
        }
        println!(
            "{}/{} successful, latency (ms) {}",
            times.len(),
            rows.len(),
            summary["latency_ms"]
        );
        ensure!(passed, "corpus gate failed: {}", summary["statuses"]);
        Ok(())
    }
}

fn passes(statuses: &BTreeMap<&str, usize>, ok: usize, total: usize, min: f64) -> bool {
    total > 0
        && statuses.keys().all(|s| matches!(*s, "ok" | "parse_error"))
        && ok as f64 / total as f64 >= min
}

fn markdown(s: &Value) -> Result<String> {
    let t = &s["latency_ms"];
    let mut text = format!(
        "# BoardProof Real-Board Corpus Report\n\n- **Boards evaluated:** {}\n- **Clean parse & run:** {} / {} ({:.1}%)\n- **Manifest SHA-256** `{}`\n- **Outcomes** `{}`\n- **Latency (ms):** p50 = `{}`, p95 = `{}`, max = `{}`\n\n## Per-Rule Hit Distribution\n\n| Rule ID | Boards Hit | Total Diagnostics |\n| :--- | ---: | ---: |\n",
        s["total_boards"],
        s["ok_boards"],
        s["total_boards"],
        s["parse_rate_pct"].as_f64().unwrap(),
        field(s, "manifest_sha256")?,
        s["statuses"],
        t["p50"],
        t["p95"],
        t["max"]
    );
    for (k, v) in s["rule_distribution"].as_object().unwrap() {
        writeln!(text, "| `{k}` | {} | {} |", v["boards"], v["total"])?;
    }
    let mut header = false;
    for b in s["boards"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["status"] != "ok")
    {
        if !header {
            text.push_str("\n## Failures\n\n");
            header = true;
        }
        writeln!(
            text,
            "- **{}** (`{}`) {} (exit={}) — `{}`",
            field(b, "repository")?,
            field(b, "entry")?,
            field(b, "status")?,
            b["exit_code"],
            b["error"]
        )?;
    }
    Ok(text)
}

#[test]
fn strict_gates() {
    assert!(!passes(&BTreeMap::new(), 0, 0, 0.995));
    assert!(!passes(
        &BTreeMap::from([("parse_error", 1)]),
        198,
        199,
        0.995
    ));
    assert!(passes(
        &BTreeMap::from([("parse_error", 1)]),
        199,
        200,
        0.995
    ));
    for s in [
        "timeout",
        "invalid_run",
        "crash",
        "nondeterministic",
        "fetch_error",
    ] {
        assert!(!passes(&BTreeMap::from([(s, 1)]), 199, 200, 0.995));
    }
    assert_eq!(failure(3, "", true), Some("nondeterministic"));
    assert_eq!(failure(3, "stack overflow", true), Some("crash"));
    assert_eq!(failure(0, "panicked", false), Some("crash"));
}

#[test]
fn aggregate_failure_keeps_project_details_private() -> Result<()> {
    let workflow =
        include_str!("../../../.github/workflows/corpus-parity.yml").replace("\r\n", "\n");
    assert_eq!(workflow.matches("--aggregate-only").count(), 2);
    assert!(!workflow.contains("actions/cache"));
    assert!(!workflow.contains("boardproof-corpus-v"));
    assert!(!workflow.contains("path: fuzz/artifacts/\n"));
    let tmp = tempfile::tempdir()?;
    let json = tmp.path().join("run.json");
    let md = tmp.path().join("run.md");
    let opts = Options {
        bin: std::env::current_exe()?,
        manifest: MANIFEST.into(),
        cache: tmp.path().join("cache"),
        offline: true,
        aggregate_only: true,
        reports: None,
        jobs: 1,
        timeout: 1,
        limit: 1,
        determinism: false,
        min_parse_rate: 0.995,
        json_out: Some(json.clone()),
        markdown_out: Some(md.clone()),
    };
    assert!(opts.run().is_err());
    let summary: Value = load(json)?;
    assert_eq!(summary["statuses"], json!({"fetch_error": 1}));
    assert!(summary.get("boards").is_none());
    for text in [summary.to_string(), std::fs::read_to_string(md)?] {
        assert!(!text.contains("offline cache miss") && !text.contains("555blinker"));
    }
    Ok(())
}
