use crate::util::*;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

const CASES: &[(&str, &str, &[&str])] = &[
    (
        "dated_waiver",
        "tests/fixtures/waivers/nearby_clearance_no_collision/board.kicad_pcb",
        &[
            "--config",
            "tests/fixtures/waivers/nearby_clearance_no_collision/dated.toml",
            "--engines",
            "rp",
        ],
    ),
    (
        "compat_kicad9_buses",
        "tests/fixtures/compat/kicad9_harness_buses/main.kicad_sch",
        &[],
    ),
    (
        "compat_kicad10_roots",
        "tests/fixtures/compat/kicad10_multi_root_sheets/main.kicad_sch",
        &[],
    ),
    (
        "dfm_near_endpoint",
        "tests/fixtures/dfm/dfm009_acute_junctions/near_endpoint.kicad_pcb",
        &[],
    ),
    (
        "compat_kicad9_crossing",
        "tests/fixtures/compat/v01_same_board_kicad9_vs_10/kicad9/board.kicad_pcb",
        &[],
    ),
    (
        "dfm_4l_precision",
        "tests/fixtures/dfm/jlcpcb_4l/board.kicad_pcb",
        &["--fab", "jlcpcb", "--silkscreen", "high-precision"],
    ),
    (
        "dfm_multifab",
        "tests/fixtures/dfm/dfm004_multifab_independent/board.kicad_pcb",
        &["--fab-profile", "jlcpcb-2l-1oz,eurocircuits-2l-class6"],
    ),
    (
        "thm_parallel_drop",
        "tests/fixtures/thm/thm002_parallel_nodal_drop/parallel.kicad_pcb",
        &[],
    ),
    (
        "ee_usbc_shared_cc",
        "tests/fixtures/ee/ee003_usbc_shared_cc/main.kicad_sch",
        &[],
    ),
    (
        "real_plant133",
        "tests/corpus/smoke/plant133/Plant1337.kicad_pro",
        &[],
    ),
    (
        "real_spdif_mixer",
        "tests/corpus/smoke/asynchronous_spdif_mixer/MIxer_SPDIF_V1.0.kicad_pro",
        &[],
    ),
];
const FORMATS: [&str; 5] = ["terminal", "json", "sarif", "html", "markdown"];
type Digests = BTreeMap<String, String>;

#[derive(clap::Subcommand)]
pub enum Task {
    Generate {
        #[arg(long, default_value_os_t = default_bin())]
        bin: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        sarif_schema: Option<PathBuf>,
    },
    Compare {
        #[arg(required=true,num_args=2..)]
        files: Vec<PathBuf>,
    },
}

fn validate_sarif(data: &[u8], validator: Option<&jsonschema::Validator>) -> Result<()> {
    let doc: Value = serde_json::from_slice(data)?;
    if let Some(v) = validator {
        v.validate(&doc).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    ensure!(
        doc["version"] == "2.1.0" && doc["runs"].as_array().is_some_and(|a| a.len() == 1),
        "invalid SARIF version or runs"
    );
    let run = &doc["runs"][0];
    for finding in run["results"].as_array().context("SARIF results")? {
        let index = finding["ruleIndex"].as_u64().context("rule index")? as usize;
        ensure!(
            run["tool"]["driver"]["rules"][index]["id"] == field(finding, "ruleId")?,
            "inconsistent rule index"
        );
        for loc in finding["locations"].as_array().context("locations")? {
            let p = &loc["physicalLocation"];
            ensure!(
                !field(&p["artifactLocation"], "uri")?.contains('\\'),
                "backslash in SARIF path"
            );
            if let Some(line) = p["region"].get("startLine") {
                ensure!(line.as_u64().unwrap_or(0) > 0, "invalid SARIF line");
            }
        }
    }
    Ok(())
}

fn snapshot(bin: &Path, entry: &str, args: &[&str], threads: &str) -> Result<(i32, [Vec<u8>; 5])> {
    let temp = tempfile::tempdir()?;
    let [json, sarif, html, md] =
        ["json", "sarif", "html", "md"].map(|ext| temp.path().join(format!("report.{ext}")));
    let out = Command::new(bin)
        .args([
            "check",
            entry,
            "--format",
            "terminal",
            "--color",
            "never",
            "--as-of",
            "2026-12-01",
            "--json-out",
        ])
        .arg(&json)
        .arg("--sarif-out")
        .arg(&sarif)
        .arg("--html-out")
        .arg(&html)
        .arg("--markdown-out")
        .arg(&md)
        .args(args)
        .env("RAYON_NUM_THREADS", threads)
        .output()?;
    let code = out.status.code().unwrap_or(-1);
    ensure!(
        matches!(code, 0 | 1),
        "{entry} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((
        code,
        [
            out.stdout,
            read(json)?,
            read(sarif)?,
            read(html)?,
            read(md)?,
        ],
    ))
}

fn valid(set: &Digests) -> bool {
    set.len() == 1 + CASES.len() * FORMATS.len()
        && set.contains_key("boardproof_schema_json")
        && CASES.iter().all(|(name, _, _)| {
            FORMATS
                .iter()
                .all(|fmt| set.contains_key(&format!("{name}/{fmt}")))
        })
        && set.values().all(|v| valid_digest(v))
}

impl Task {
    pub fn run(self) -> Result<()> {
        match self {
            Self::Compare { files } => {
                let mut reference: Option<Digests> = None;
                for file in files {
                    let map: Digests = load(&file)?;
                    ensure!(
                        valid(&map),
                        "incomplete or invalid hashes in {}",
                        file.display()
                    );
                    if let Some(prev) = &reference {
                        for (key, value) in &map {
                            ensure!(
                                prev.get(key) == Some(value),
                                "{} differs for {key}",
                                file.display()
                            );
                        }
                    }
                    reference = Some(map);
                }
            }
            Self::Generate {
                bin,
                out,
                sarif_schema,
            } => {
                let validator = sarif_schema
                    .map(|path| -> Result<_> {
                        let schema: Value = load(path)?;
                        jsonschema::draft7::new(&schema).map_err(|e| anyhow::anyhow!("{e}"))
                    })
                    .transpose()?;
                let schema = Command::new(&bin).arg("schema").output()?;
                ensure!(
                    schema.status.success()
                        && field(&serde_json::from_slice(&schema.stdout)?, "$schema")?
                            .contains("2020-12"),
                    "unexpected config schema"
                );
                let mut map =
                    Digests::from([("boardproof_schema_json".into(), sha(schema.stdout))]);
                for &(name, entry, args) in CASES {
                    let first = snapshot(&bin, entry, args, "1")?;
                    ensure!(
                        first == snapshot(&bin, entry, args, "8")?,
                        "{name} differs across thread counts"
                    );
                    let reports = first.1;
                    if name == "dated_waiver" {
                        ensure!(
                            serde_json::from_slice::<Value>(&reports[1])?["waived_diagnostics"]
                                .as_array()
                                .is_some_and(|a| a.len() == 1),
                            "expected one active waiver"
                        );
                    }
                    validate_sarif(&reports[2], validator.as_ref()).context(name)?;
                    for (fmt, bytes) in FORMATS.into_iter().zip(reports) {
                        ensure!(!bytes.is_empty(), "{name}/{fmt} empty");
                        map.insert(format!("{name}/{fmt}"), sha(bytes));
                    }
                }
                write(out, pretty(&map)?)?;
            }
        }
        Ok(())
    }
}

#[test]
fn incomplete_or_malformed_hashes_fail() {
    let mut map = Digests::from([("boardproof_schema_json".into(), sha(""))]);
    assert!(!valid(&map));
    for (name, _, _) in CASES {
        for fmt in FORMATS {
            map.insert(format!("{name}/{fmt}"), sha(name));
        }
    }
    assert!(valid(&map));
    map.insert("boardproof_schema_json".into(), "invalid".into());
    assert!(!valid(&map));
}
