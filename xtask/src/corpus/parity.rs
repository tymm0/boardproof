//! Compare pin groups including multiplicity, ignoring only auto-generated net names.
use super::pins;
use crate::util::*;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    reader: PathBuf,
    #[arg(long, default_value = "kicad-cli")]
    kicad: PathBuf,
    #[arg(long)]
    corpus_cache: Option<PathBuf>,
    #[arg(long)]
    hierarchy_cache: Option<PathBuf>,
    #[arg(long)]
    offline: bool,
    #[arg(long)]
    exact_names: bool,
    projects: Vec<PathBuf>,
}

type Nets = BTreeMap<String, BTreeSet<(String, String)>>;
type Group = (Option<String>, BTreeSet<(String, String)>);
fn signature(nets: Nets, exact: bool) -> Vec<Group> {
    let mut groups: Vec<_> = nets
        .into_iter()
        .map(|(name, pins)| {
            let generated = name.starts_with("Net-(") || name.starts_with("unconnected-(");
            ((exact || !generated).then_some(name), pins)
        })
        .collect();
    groups.sort();
    groups
}

fn stage(project: &Path, sheets: &Value, dir: &Path) -> Result<PathBuf> {
    let schematic = project.with_extension("kicad_sch").canonicalize()?;
    let mut files = BTreeSet::from([schematic.clone()]);
    let pro = schematic.with_extension("kicad_pro");
    if pro.is_file() {
        files.insert(pro);
    }
    let mut base = schematic.parent().context("schematic parent")?;
    for path in sheets.as_array().context("sheets")? {
        let file = Path::new(path.as_str().context("sheet")?).canonicalize()?;
        while !file.starts_with(base) {
            base = base.parent().context("no common root")?;
        }
        files.insert(file);
    }
    // Include omitted sibling sheets so a reader omission can still fail parity.
    for item in walkdir::WalkDir::new(base) {
        let item = item?;
        if item.file_type().is_file() && item.path().extension().is_some_and(|e| e == "kicad_sch") {
            files.insert(item.into_path());
        }
    }
    for file in files {
        let path = dir.join(file.strip_prefix(base)?);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::copy(file, path)?;
    }
    Ok(dir.join(schematic.strip_prefix(base)?))
}

impl Options {
    fn compare(&self, path: &Path) -> Result<()> {
        let data: Value = serde_json::from_str(&output(Command::new(&self.reader).arg(path))?)?;
        let mut actual = Nets::new();
        for (reference, pins) in data["pins"].as_object().context("pins")? {
            for (number, names) in pins.as_object().context("pin numbers")? {
                for name in names.as_array().context("net names")? {
                    actual
                        .entry(name.as_str().context("net name")?.to_owned())
                        .or_default()
                        .insert((reference.clone(), number.clone()));
                }
            }
        }
        let tmp = tempfile::tempdir()?;
        let sheet = stage(path, &data["sheets"], tmp.path())?;
        let out = tmp.path().join("export.xml");
        output(
            Command::new(&self.kicad)
                .args(["sch", "export", "netlist", "--format", "kicadxml", "-o"])
                .arg(&out)
                .arg(sheet),
        )?;
        let xml = fs::read_to_string(out)?;
        let doc = roxmltree::Document::parse(&xml)?;
        let mut expected = Nets::new();
        for net in doc
            .descendants()
            .filter(|n| n.has_tag_name("net") && n.parent().is_some_and(|p| p.has_tag_name("nets")))
        {
            let name = net.attribute("name").context("XML net")?;
            for node in net.children().filter(|n| n.has_tag_name("node")) {
                expected.entry(name.into()).or_default().insert((
                    node.attribute("ref").context("ref")?.into(),
                    node.attribute("pin").context("pin")?.into(),
                ));
            }
        }
        ensure!(!expected.is_empty(), "exporter returned no pins");
        let total = expected.values().map(BTreeSet::len).sum::<usize>();
        let want = signature(expected, self.exact_names);
        let got = signature(actual, self.exact_names);
        if want != got {
            let i = want.iter().zip(&got).take_while(|(a, b)| a == b).count();
            anyhow::bail!(
                "group {i} differs, expected {:?}, got {:?}",
                want.get(i),
                got.get(i)
            );
        }
        println!("{}: {total} pins match", path.display());
        Ok(())
    }

    pub fn run(mut self) -> Result<()> {
        if self.projects.is_empty() {
            for dir in fs::read_dir("tests/fixtures/compat")? {
                let path = dir?.path().join("main.kicad_sch");
                if path.is_file() {
                    self.projects.push(path);
                }
            }
            self.projects.sort();
        }
        if self.corpus_cache.is_some() || self.hierarchy_cache.is_some() {
            let (rows, digest) = pins::manifest(Path::new(pins::MANIFEST), true)?;
            println!("Primary corpus SHA-256 {digest}");
            if let Some(dir) = &self.corpus_cache {
                for pin in pins::parity(&rows)? {
                    self.projects.push(pin.cached(dir, self.offline)?);
                }
            }
            if let Some(dir) = &self.hierarchy_cache {
                for pin in rows.iter().filter(|r| r.parity) {
                    self.projects.push(pin.cached(dir, self.offline)?);
                }
            }
        }
        ensure!(!self.projects.is_empty(), "no projects");
        let mut passed = 0;
        for project in &self.projects {
            match self.compare(project) {
                Ok(()) => passed += 1,
                Err(e) => eprintln!("{}: {e:#}", project.display()),
            }
        }
        println!("{passed}/{} projects matched", self.projects.len());
        ensure!(passed == self.projects.len(), "pin mismatch");
        Ok(())
    }
}

#[test]
fn generated_groups_retain_multiplicity() {
    let pins = BTreeSet::from([("U1".into(), "1".into())]);
    let nets = Nets::from([("Net-(a)".into(), pins.clone()), ("Net-(b)".into(), pins)]);
    let groups = signature(nets.clone(), false);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0], groups[1]);
    assert_ne!(signature(nets, true), groups);
}
