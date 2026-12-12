//! Each mutation has a control and runs against newly created, disposable inputs.
use super::{accuracy::nm, pins::Pin};
use crate::util::*;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Write,
    path::Path,
    process::Command,
};
const BOARDS: [&str; 3] = [
    "klein0r/pcb-knx-busankoppler",
    "ai03-2725/muon",
    "klein0r/pcb-cololight-custom",
];
const HOSTS: [&str; 3] = [
    "FForzano/xgsail-e1",
    "siddhipatel911/memory-game-pcb",
    "VorosEgyes/ArcDice",
];
const BLOCKS: &[(&str, &str, &str)] = &[
    (
        "DFM-002",
        "dfm/dfm002_arc_within_5um_threshold/board",
        "copper_spacing",
    ),
    (
        "DFM-003",
        "dfm/dfm003_round_and_slotted_drills/board",
        "via",
    ),
    (
        "DFM-004",
        "dfm/dfm004_jlcpcb_1oz_pth_0_16mm_fail/board",
        "pth_pad",
    ),
    (
        "DFM-006",
        "dfm/dfm006_rotated_slot_vs_round/board",
        "hole_spacing",
    ),
    ("DFM-007", "dfm/dfm007_mask_dams/board", "mask_dam"),
    ("DFM-008", "dfm/dfm008_silkscreen/board", "text_height"),
    (
        "DFM-009",
        "dfm/dfm009_acute_junctions/near_endpoint",
        "acute_junction",
    ),
    (
        "DFM-010",
        "dfm/dfm010_0402_tombstone/board",
        "thermal_asymmetry",
    ),
    ("DFM-011", "dfm/dfm011_via_in_pad/board", "via_in_pad"),
    ("EE-001", "ee/ee001_dnp_bypass/main", "missing_decoupling"),
    (
        "EE-002",
        "ee/ee002_beyond_search/main",
        "decoupling_placement",
    ),
    ("EE-003", "ee/ee003_usbc_shared_cc/main", "shared_cc"),
    ("EE-004", "ee/ee004_no_protection/main", "missing_esd_clamp"),
    ("EE-005", "ee/ee005_missing_pullup/main", "missing_pullup"),
    (
        "EE-006",
        "ee/ee006_parallel_domain/main",
        "voltage_domain_mismatch",
    ),
    (
        "EE-007",
        "ee/ee007_reverse_diode/main",
        "missing_flyback_path",
    ),
    ("EE-008", "ee/ee008_missing_load/main", "missing_load_cap"),
    (
        "EE-009",
        "ee/ee009_buck_output/main",
        "missing_output_bypass",
    ),
    ("EE-010", "ee/ee010_floating_reset/main", "floating_input"),
    ("EE-011", "ee/ee011_fixed_margin/main", "low_voltage_margin"),
    ("EE-012", "ee/ee012_drift/main", "pad_net_mismatch"),
    (
        "THM-001",
        "thm/thm001_2a_thin_trace/board",
        "series_established",
    ),
    (
        "THM-002",
        "thm/thm002_coincident_pour/bare",
        "nodal_effective",
    ),
    (
        "THM-003",
        "thm/thm003_unknown_curr_split_neck/board",
        "series_established",
    ),
    (
        "THM-004",
        "thm/thm004_single_via_3a/board",
        "series_established",
    ),
    (
        "RP-001",
        "rp/rp001_usb_crosses_bcu_split/split",
        "trace_cut",
    ),
    ("RP-002", "rp/rp002_long_slot_detour/board", "exact"),
    (
        "RP-003",
        "rp/rp004_pair_asymmetry/board",
        "insufficient_coverage",
    ),
    (
        "RP-004",
        "rp/rp004_pair_asymmetry/board",
        "asymmetric_split",
    ),
    ("DFM-005", "edge", "board_edge_clearance"),
];

fn findings(bin: &Path, pcb: &str, sch: &str, engine: &str) -> Result<Vec<Value>> {
    let temp = tempfile::tempdir()?;
    for (ext, source) in [("pcb", pcb), ("sch", sch)] {
        if !source.is_empty() {
            File::create_new(temp.path().join(format!("main.kicad_{ext}")))?
                .write_all(source.as_bytes())?;
        }
    }
    let (code, data, error) = capture(
        Command::new(bin).current_dir(temp.path()).args([
            "check",
            "main.kicad_pcb",
            "--format",
            "json",
            "--engines",
            engine,
            "--fab",
            "jlcpcb",
            "--as-of",
            "2026-12-01",
        ]),
        30,
    )?;
    ensure!(matches!(code, 0 | 1), "seed check failed: {error}");
    let mut report: Value = serde_json::from_slice(&data)?;
    Ok(serde_json::from_value(report["diagnostics"].take())?)
}

fn append(host: &str, objects: &str) -> Result<String> {
    ensure!(!objects.trim().is_empty(), "empty injection");
    Ok(format!(
        "{}\n{objects}\n)\n",
        host.trim_end().strip_suffix(')').context("invalid host")?
    ))
}

fn text(path: &Path) -> Result<String> {
    Ok(fs::read_to_string(path)?.replace("\r\n", "\n"))
}

fn uid(s: &str) -> Result<&str> {
    Ok(s.split_once("(uuid \"")
        .context("missing uuid")?
        .1
        .split_once('"')
        .context("invalid uuid")?
        .0)
}

fn inject(host: &str, sch: &str, block: &str, index: usize) -> Result<(String, String, usize)> {
    let root = Path::new("tests/fixtures").join(block);
    let refs = Regex::new(r#"(\((?:property "Reference"|reference) ")([A-Z]+)(\d+)""#)?;
    let rename = |path: &Path| -> Result<String> {
        Ok(refs
            .replace_all(&text(path)?, format!("$1${{2}}90{index}$3\""))
            .into_owned())
    };
    let mut board = host.to_owned();
    let pcb = root.with_extension("kicad_pcb");
    if pcb.exists() {
        let mut data = rename(&pcb)?;
        if block.starts_with("thm/thm003") {
            data = data.replace("MOTORBUS", "MOTORBUS_3A");
        }
        if block.starts_with("rp/rp004") {
            data = data
                .replace("(xy 14 ", "(xy 11 ")
                .replace("(xy 16 ", "(xy 19 ");
        }
        let content = data
            .trim_end()
            .strip_suffix(')')
            .context("invalid fixture")?;
        let allowed = Regex::new(r"^(footprint|via|segment|arc|zone|gr_text|gr_line)\s")?;
        let mut objects = String::new();
        for object in content
            .split("\n  (")
            .skip(1)
            .filter(|s| allowed.is_match(s))
        {
            objects.push_str("  (");
            objects.push_str(object);
            if !object.ends_with('\n') {
                objects.push('\n');
            }
        }
        board = append(host, &objects)?;
    }
    let mut boundary = sch.lines().count();
    let mut sheet = sch.to_owned();
    let path = root.with_extension("kicad_sch");
    if path.exists() {
        let data = rename(&path)?;
        let (lib, tail) = data
            .split_once("  (lib_symbols\n")
            .context("missing symbols")?
            .1
            .split_once("\n  )\n")
            .context("missing end")?;
        let objects = tail
            .split("  (sheet_instances")
            .next()
            .unwrap()
            .replace("9e65958f-aa6e-524c-8a89-4f726b587a68", uid(sch)?);
        sheet = append(
            &sch.replacen("(lib_symbols\n", &format!("(lib_symbols\n{lib}\n"), 1),
            &objects,
        )?;
        boundary += lib.lines().count();
    }
    Ok((board, sheet, boundary))
}

fn mm(v: i64) -> String {
    format!("{}.{:06}", v / 1_000_000, v % 1_000_000)
}

fn host_cases(
    bin: &Path,
    index: usize,
    pcb: &str,
    sch: &str,
    cases: &mut Vec<Value>,
) -> Result<()> {
    let edge = Regex::new(r"(?ms)^\t\(gr_rect\s.*?^\t\)")?
        .find_iter(pcb)
        .map(|m| m.as_str())
        .find(|s| s.contains("\"Edge.Cuts\""))
        .context("host edge")?;
    let start = Regex::new(r"\(start ([\d.]+) ([\d.]+)\)")?;
    let coords = start.captures(edge).context("edge coordinates")?;
    let (x, y) = (nm(&coords[1])?, mm(nm(&coords[2])? + 150_000));
    let track = format!(
        "(segment (start {} {y}) (end {} {y}) (width 0.2) (layer \"F.Cu\") (net \"BP_EDGE\"))",
        mm(x + 5_000_000),
        mm(x + 10_000_000)
    );
    let extended = pcb.replacen(edge, &start.replace(edge, "(start -10 -10)"), 1);
    ensure!(extended != pcb, "unchanged edge");
    let mut baselines = BTreeMap::new();
    for &(rule, block, subtype) in BLOCKS {
        let engine = rule.split('-').next().unwrap().to_lowercase();
        let host = if block == "edge" { pcb } else { &extended };
        let key = (engine.clone(), block == "edge");
        if let std::collections::btree_map::Entry::Vacant(e) = baselines.entry(key.clone()) {
            let clean = findings(bin, host, sch, &engine)?;
            e.insert(
                clean
                    .iter()
                    .map(|d| field(d, "fingerprint").map(str::to_owned))
                    .collect::<Result<BTreeSet<_>>>()?,
            );
        }
        let (board, sheet, boundary) = if block == "edge" {
            (append(pcb, &track)?, sch.to_owned(), sch.lines().count())
        } else {
            inject(host, sch, block, index)?
        };
        let mut hits = vec![];
        for d in findings(bin, &board, &sheet, &engine)? {
            let fp = field(&d, "fingerprint")?;
            if d["rule_id"] != rule || d["subtype"] != subtype || baselines[&key].contains(fp) {
                continue;
            }
            let location = &d["location"];
            let cutoff = if field(location, "file")?.ends_with(".kicad_sch") {
                boundary
            } else {
                host.lines().count()
            };
            if location["line"].as_u64().unwrap_or(0) > cutoff as u64 {
                hits.push(fp.to_owned());
            }
        }
        cases.push(json!({
            "repository": HOSTS[index],
            "rule": rule,
            "feature": block,
            "subtype": subtype,
            "kind": "seeded_real_board",
            "detected": !hits.is_empty(),
            "hits": hits,
        }));
    }
    Ok(())
}

pub fn seeds(bin: &Path, rows: &[Pin], cache: &Path) -> Result<Vec<Value>> {
    let mut cases = vec![];
    let seg = Regex::new(r"(?ms)^\t\(segment\s.*?^\t\)")?;
    let line = Regex::new(r"(?ms)^\t\(gr_line\s.*?^\t\)")?;
    let width = Regex::new(r"\(width [0-9.]+\)")?;
    for row in rows {
        let repo = row.repository.as_str();
        let entry = row.folder(cache).join(&row.entry);
        if let Some(i) = HOSTS.iter().position(|s| *s == repo) {
            host_cases(
                bin,
                i,
                &text(&entry.with_extension("kicad_pcb"))?,
                &text(&entry.with_extension("kicad_sch"))?,
                &mut cases,
            )?;
        } else if BOARDS.contains(&repo) {
            let pcb = text(&entry.with_extension("kicad_pcb"))?;
            let clean = findings(bin, &pcb, "", "dfm")?;
            let segment = seg.find(&pcb).context("segment")?;
            let edge = line
                .find_iter(&pcb)
                .find(|m| m.as_str().contains("(layer \"Edge.Cuts\")"))
                .context("edge")?;
            for (rule, object, new) in [
                (
                    "DFM-001",
                    segment,
                    width.replace(segment.as_str(), "(width 0.05)").into_owned(),
                ),
                ("DFM-012", edge, String::new()),
            ] {
                let uuid = uid(object.as_str())?;
                let mut source = pcb.clone();
                source.replace_range(object.range(), &new);
                let matches = |d: &Value| {
                    d["rule_id"] == rule
                        && if rule == "DFM-001" {
                            d["subtype"] == "trace_width"
                                && d["kicad_uuids"]
                                    .as_array()
                                    .is_some_and(|a| a.iter().any(|s| s == uuid))
                        } else {
                            d["subtype"] == "open_outline"
                        }
                };
                ensure!(
                    source != pcb && !clean.iter().any(matches),
                    "invalid baseline {repo}"
                );
                let hits: Vec<_> = findings(bin, &source, "", "dfm")?
                    .into_iter()
                    .filter(matches)
                    .map(|d| d["fingerprint"].clone())
                    .collect();
                cases.push(json!({
                    "repository": repo,
                    "rule": rule,
                    "feature": uuid,
                    "kind": "seeded_real_board",
                    "detected": !hits.is_empty(),
                    "hits": hits,
                }));
            }
        }
    }
    ensure!(
        cases.len() == BOARDS.len() * 2 + HOSTS.len() * BLOCKS.len(),
        "missing seed hosts"
    );
    Ok(cases)
}

#[test]
fn seed_inventory() {
    let mut rules = super::accuracy::core();
    for id in ["DFM-001", "DFM-012", "THM-005"] {
        rules.remove(id);
    }
    assert_eq!(rules, BLOCKS.iter().map(|s| s.0.to_owned()).collect());
    let (rows, _) = super::pins::manifest(Path::new(super::pins::MANIFEST), true).unwrap();
    for name in HOSTS.into_iter().chain(BOARDS) {
        assert!(rows.iter().any(|r| r.repository == name));
    }
    for (_, block, _) in BLOCKS.iter().filter(|s| s.1 != "edge") {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/fixtures")
            .join(block);
        assert!(
            path.with_extension("kicad_sch").exists() || path.with_extension("kicad_pcb").exists()
        );
    }
}
