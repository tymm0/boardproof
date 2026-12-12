use crate::util::*;
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::Path,
    process::Command,
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long, default_value_t = 2_000_000)]
    runs: u64,
    #[arg(long, default_value_t = 2)]
    jobs: usize,
    #[arg(long,value_parser=["sexpr","pcb","schematic","edges","polygon_padstack"])]
    target: Vec<String>,
}

fn seed(name: &str) -> Result<Vec<u8>> {
    Ok(match name{
        "sexpr"=>br#"(root (label "a\"b") (at -0.000001 3.3))"#.to_vec(),
        "pcb"=>read("../tests/fixtures/dfm/jlcpcb_4l/board.kicad_pcb")?,
        "schematic"=>read("../tests/fixtures/compat/kicad10_multi_unit_generated/main.kicad_sch")?,
        "edges"=>vec![0,0,0,0,255,0,0,0,255,0,0,0,255,0,255,0,255,0,255,0,0,0,0,0],
        "polygon_padstack"=>br#"(pad "1" thru_hole circle (at 0 0) (size 1 1) (drill 0.4) (layers "*.Cu" "*.Mask") (padstack (mode custom) (layer "B.Cu" (shape circle) (size 0.7 0.7))))"#.to_vec(),
        _=>anyhow::bail!("unknown target {name}")
    })
}

fn execute(host: &str, name: &str, runs: u64, index: u64) -> Result<Value> {
    let corpus = format!("corpus/{name}/{index}");
    let artifacts = format!("artifacts/{name}/{index}");
    fs::create_dir_all(&artifacts)?;
    write(format!("{corpus}/seed"), seed(name)?)?;
    let log = format!("{artifacts}/run.log");
    let file = File::create(&log)?;
    let mut cmd = Command::new(format!("target/{host}/release/{name}"));
    cmd.args([
        "-timeout=10",
        "-rss_limit_mb=1536",
        "-max_len=4096",
        "-print_final_stats=1",
    ])
    .arg(format!("-seed={}", 42 + index))
    .arg(format!("-artifact_prefix={artifacts}/"));
    let regressions = Path::new("regressions").join(name);
    if index == 0 && regressions.is_dir() {
        let mut paths = fs::read_dir(regressions)?
            .map(|e| e.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.sort();
        if !paths.is_empty() {
            run(Command::new(cmd.get_program())
                .args(cmd.get_args())
                .args(paths)
                .stdout(file.try_clone()?)
                .stderr(file.try_clone()?))?;
        }
    }
    let status = cmd
        .arg(format!("-runs={runs}"))
        .arg(corpus)
        .stdout(file.try_clone()?)
        .stderr(file)
        .status()?;
    let data = read(log)?;
    let text = String::from_utf8_lossy(&data);
    let count = text
        .rsplit_once("stat::number_of_executed_units:")
        .and_then(|(_, s)| s.split_whitespace().next()?.parse::<u64>().ok())
        .unwrap_or(0);
    let passed = status.success() && count >= runs;
    println!("{name}[{index}] {count}/{runs} {status}");
    if !passed {
        eprintln!(
            "{}",
            String::from_utf8_lossy(&data[data.len().saturating_sub(2500)..])
        );
    }
    Ok(json!({
        "target": name,
        "seed": 42+index,
        "runs": count,
        "exit_code": status.code(),
        "passed": passed,
    }))
}

fn shards(name: &str, runs: u64) -> Vec<u64> {
    let n = if matches!(name, "pcb" | "polygon_padstack") {
        (runs / 250000).clamp(1, 8)
    } else {
        1
    };
    (0..n).map(|i| runs / n + u64::from(i < runs % n)).collect()
}

impl Options {
    pub fn run(mut self) -> Result<()> {
        ensure!(
            self.jobs > 0 && self.runs > 0,
            "positive jobs and runs required"
        );
        if self.target.is_empty() {
            self.target = ["sexpr", "pcb", "schematic", "edges", "polygon_padstack"]
                .map(String::from)
                .to_vec();
        }
        std::env::set_current_dir("fuzz")?;
        // Let rustup honor fuzz/rust-toolchain.toml even when xtask was built with stable.
        let tool = |name: &str| {
            let mut cmd = Command::new(name);
            cmd.env_remove("RUSTUP_TOOLCHAIN").env_remove("CARGO");
            cmd
        };
        let rustc = output(tool("rustc").arg("-vV"))?;
        let host = rustc
            .lines()
            .find_map(|s| s.strip_prefix("host: "))
            .context("missing host")?;
        run(tool("cargo").args(["fetch", "--locked"]))?;
        run(tool("cargo").args([
            "fuzz",
            "build",
            "--sanitizer",
            "none",
            "--target-dir",
            "target",
        ]))?;
        let mut jobs = vec![];
        for name in &self.target {
            for (i, count) in shards(name, self.runs).into_iter().enumerate() {
                jobs.push((name, count, i as u64));
            }
        }
        let results = rayon::ThreadPoolBuilder::new()
            .num_threads(self.jobs)
            .build()?
            .install(|| {
                jobs.par_iter()
                    .map(|&(name, count, i)| execute(host, name, count, i))
                    .collect::<Result<Vec<_>>>()
            })?;
        write("artifacts/summary.json", pretty(&results)?)?;
        ensure!(
            results.iter().all(|v| v["passed"] == true),
            "incomplete fuzz run"
        );
        Ok(())
    }
}

#[test]
fn exact_budget() {
    for runs in [2500, 500001, 2_000_000] {
        assert_eq!(shards("pcb", runs).iter().sum::<u64>(), runs);
    }
}
