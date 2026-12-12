//! Linux benchmark budgets. Exclude one complete warm-up and gate the peak RSS.
use super::pins;
use crate::util::*;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    bin: PathBuf,
    #[arg(long)]
    reader: PathBuf,
    #[arg(long)]
    out: PathBuf,
    #[arg(long)]
    cache: Option<PathBuf>,
    #[arg(long)]
    offline: bool,
}

const SCALES: [(&str, [usize; 3], [usize; 3]); 3] = [
    ("small", [50, 400, 2], [40, 120, 35]),
    ("medium", [250, 2500, 8], [150, 500, 120]),
    ("large", [1000, 12000, 20], [600, 2500, 400]),
];
fn generate(dir: &Path, [footprints, tracks, zones]: [usize; 3]) -> Result<PathBuf> {
    let steps = tracks / footprints;
    let pitch = steps + 3;
    let width = 25 * pitch;
    let height = 4 * (footprints / 25);
    let path = dir.join("bench.kicad_pcb");
    let mut pcb = std::io::BufWriter::new(File::create_new(&path)?);
    let mut sch = std::io::BufWriter::new(File::create_new(path.with_extension("kicad_sch"))?);
    writeln!(
        pcb,
        r#"(kicad_pcb (version 20260206) (generator "boardproof_fixture")
(layers (0 "F.Cu" signal) (2 "B.Cu" signal))
(gr_rect (start -1 -1) (end {} {}) (layer "Edge.Cuts") (stroke (width 0.05) (type default)))"#,
        width + 1,
        height + 1
    )?;
    writeln!(
        sch,
        r#"(kicad_sch (version 20260101) (generator "eeschema") (uuid 00000000-0000-4000-8000-000000000000)
(lib_symbols (symbol "Bench:Probe" (symbol "Probe_1_1" (pin passive line (at 0 0 0) (length 0) (name "P") (number "1")))))"#
    )?;
    for i in 0..footprints {
        let (x, y) = (1 + i % 25 * pitch, 2 + 4 * (i / 25));
        let uid = format!("00000000-0000-4000-8000-{:012}", i + 1);
        writeln!(
            pcb,
            r#"(footprint "Bench:Probe" (layer "F.Cu") (at {x} {y}) (uuid "{uid}") (property "Reference" "TP{i}") (property "Value" "Probe") (pad "1" smd rect (at 0 0) (size 0.6 0.6) (layers "F.Cu" "F.Mask") (net "N{i}")))"#
        )?;
        writeln!(
            sch,
            r#"(symbol (lib_id "Bench:Probe") (at {x} {y} 0) (unit 1) (uuid {uid}) (property "Reference" "TP{i}") (property "Value" "Probe")) (global_label "N{i}" (at {x} {y} 0))"#
        )?;
        for j in x..x + steps {
            writeln!(
                pcb,
                r#"(segment (start {j} {y}) (end {} {y}) (width 0.2) (layer "F.Cu") (net "N{i}"))"#,
                j + 1
            )?;
        }
    }
    for i in 0..zones {
        let (x, end) = (i * width / zones, (i + 1) * width / zones);
        let pts = format!("(pts (xy {x} 0) (xy {end} 0) (xy {end} {height}) (xy {x} {height}))");
        writeln!(
            pcb,
            r#"(zone (net "GND") (layer "B.Cu") (min_thickness 0.25) (fill yes) (polygon {pts}) (filled_polygon (layer "B.Cu") {pts}))"#
        )?;
    }
    for file in [&mut pcb, &mut sch] {
        file.write_all(b")")?;
        file.flush()?;
    }
    Ok(path)
}

fn within(values: &[f64], limits: &[usize]) -> bool {
    values.len() == limits.len() && values.iter().zip(limits).all(|(v, l)| *v < *l as f64)
}

impl Options {
    fn measure(&self, scale: usize, project: Option<(PathBuf, [usize; 2])>) -> Result<Value> {
        let (_, shape, limits) = SCALES[scale];
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let entry = match &project {
            Some((p, _)) => p.canonicalize()?,
            None => generate(dir, shape)?,
        };
        let mut samples = vec![];
        let mut actual = [0; 3];
        for i in 0..6 {
            let (code, data) = timed(Command::new(&self.reader).current_dir(dir).arg(&entry), 30)?;
            ensure!(code == 0, "reader failed");
            let model: Value = serde_json::from_slice(&data)?;
            for (n, key) in ["footprints", "tracks", "zones"].iter().enumerate() {
                actual[n] = model[key].as_u64().context("shape")? as usize;
            }
            if let Some((_, expected)) = &project {
                ensure!(actual[..2] == *expected, "wrong workload");
            } else {
                ensure!(
                    actual == shape && model["components"] == shape[0],
                    "wrong generated scale"
                );
            }
            let mut cmd = Command::new("/usr/bin/time");
            cmd.current_dir(dir)
                .env("RAYON_NUM_THREADS", "4")
                .args(["-f", "%M", "-o", "rss"])
                .arg(&self.bin)
                .arg("check")
                .arg(&entry)
                .args([
                    "--fab",
                    "jlcpcb",
                    "--as-of",
                    "2026-12-01",
                    "--color",
                    "never",
                    "--format",
                    "terminal",
                    "--json-out",
                    "result.json",
                    "--html-out",
                    "result.html",
                    "--sarif-out",
                    "result.sarif",
                ]);
            let start = Instant::now();
            let (status, _) = timed(&mut cmd, 30)?;
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            ensure!(matches!(status, 0 | 1), "CLI failed");
            let report: Value = load(dir.join("result.json"))?;
            for key in ["dfm", "ee", "rp", "thm"] {
                let skip = project.is_some()
                    && key == "rp"
                    && report["project"]["copper_layers"]
                        .as_u64()
                        .context("layers")?
                        > 2;
                ensure!(
                    report["project"]["engine_coverage"][key]
                        == if skip { "skipped" } else { "executed" },
                    "incomplete engine coverage"
                );
            }
            for name in ["result.html", "result.sarif"] {
                ensure!(fs::metadata(dir.join(name))?.len() > 0, "empty output");
            }
            let rss = fs::read_to_string(dir.join("rss"))?
                .lines()
                .next_back()
                .context("rss")?
                .parse::<f64>()?
                / 1024.;
            if i > 0 {
                samples.push([
                    model["parse_ns"].as_f64().context("parse_ns")? / 1e6,
                    elapsed,
                    rss,
                ]);
            }
        }
        let [parse, full, rss] = [0, 1, 2].map(|k| {
            let mut col: Vec<_> = samples.iter().map(|s| s[k]).collect();
            col.sort_by(f64::total_cmp);
            col[if k == 2 { 4 } else { 2 }]
        });
        let offset = usize::from(project.is_some());
        Ok(json!({
            "shape": actual,
            "parse_ms": parse,
            "full_ms": full,
            "peak_mib": rss,
            "samples": samples,
            "limits": &limits[offset..],
            "passed": within(&[parse,full,rss][offset..],&limits[offset..]),
        }))
    }

    pub fn run(mut self) -> Result<()> {
        self.bin = self.bin.canonicalize()?;
        self.reader = self.reader.canonicalize()?;
        let mut results = json!({});
        for (i, (name, _, _)) in SCALES.iter().enumerate() {
            results[name] = self.measure(i, None)?;
            println!("{name} {}", results[name]);
        }
        if let Some(cache) = &self.cache {
            let (rows, _) = pins::manifest(Path::new(pins::MANIFEST), true)?;
            for (repo, i, shape) in [
                ("Pakequis/Chaos_papagali", 0, [41, 362]),
                ("griffotron/MotionModuleSTM32R8", 1, [246, 2348]),
            ] {
                let entry = rows
                    .iter()
                    .find(|p| p.repository == repo)
                    .context("missing workload")?
                    .cached(cache, self.offline)?;
                results[repo] = self.measure(i, Some((entry, shape)))?;
                println!("{repo} {}", results[repo]);
            }
        }
        write(
            self.out,
            pretty(&json!({
                "host": output(Command::new("uname").arg("-a"))?.trim(),
                "scales": results,
            }))?,
        )?;
        ensure!(
            results
                .as_object()
                .unwrap()
                .values()
                .all(|v| v["passed"] == true),
            "performance budget exceeded"
        );
        Ok(())
    }
}

#[test]
fn strict_limits_and_workloads() {
    assert!(!within(&[1.0], &[1]));
    assert!(!within(&[0.], &[1, 2]));
    for (_, shape, _) in SCALES {
        let temp = tempfile::tempdir().unwrap();
        let path = generate(temp.path(), shape).unwrap();
        let pcb = fs::read_to_string(path).unwrap();
        assert_eq!(
            ["(footprint ", "(segment ", "(zone "].map(|p| pcb.matches(p).count()),
            shape
        );
    }
}
