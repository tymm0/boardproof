//! Project identifiers, reviewed hardware grants and immutable snapshot verification.
use crate::util::*;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use walkdir::WalkDir;

const MAX: u64 = 96 * 1024 * 1024;
pub const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/corpus/corpus.toml");
const REVIEW: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tests/corpus/license-review.json"
);
const PARITY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/parity/corpus.json");

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
pub struct Pin {
    pub repository: String,
    pub revision: String,
    pub entry: String,
    pub license: String,
    pub sha256: String,
    #[serde(default)]
    pub version: u8,
    #[serde(default)]
    pub layers: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parity: bool,
    #[serde(skip_deserializing)]
    pub notices: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u8,
    project: Vec<Pin>,
}

#[derive(Deserialize)]
struct Reviews {
    schema: u8,
    reviewed_on: String,
    projects: Vec<Review>,
}

#[derive(Deserialize, Clone)]
struct Review {
    repository: String,
    revision: String,
    entry: String,
    sha256: String,
    hardware_license: String,
    repository_license: String,
    grant: String,
    #[serde(default)]
    scope: String,
    #[serde(deserialize_with = "unique_files")]
    files: BTreeMap<String, String>,
}

fn unique_files<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<String, String>, D::Error> {
    struct Files;
    impl<'de> serde::de::Visitor<'de> for Files {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique notice paths")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut files = BTreeMap::new();
            while let Some((k, v)) = map.next_entry()? {
                if files.insert(k, v).is_some() {
                    return Err(serde::de::Error::custom("duplicate license evidence"));
                }
            }
            Ok(files)
        }
    }
    d.deserialize_map(Files)
}

fn validate_path(name: &str) -> Result<()> {
    static DEVICE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(AUX|CON|NUL|PRN|(?:COM|LPT)[1-9])(\.|$)").unwrap());
    for part in name.split('/') {
        ensure!(
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                && !part.chars().any(char::is_control)
                && !DEVICE.is_match(part),
            "unsafe path {name}"
        );
    }
    Ok(())
}

fn reviews(data: Reviews) -> Result<BTreeMap<String, Review>> {
    ensure!(
        data.schema == 1 && Regex::new(r"^\d{4}-\d{2}-\d{2}$")?.is_match(&data.reviewed_on),
        "invalid review schema"
    );
    let notice = Regex::new(
        r"(?i)^(?:[\w-]+-)?(?:licen[sc]e|notice|readme|sources)(?:-[\w-]+|\.Apache-2\.0)?(?:\.md|\.txt|\.org)?$",
    )?;
    let mut all = BTreeMap::new();
    let mut names = BTreeSet::new();
    for r in data.projects {
        ensure!(
            names.insert(r.repository.to_lowercase())
                && matches!(
                    r.hardware_license.as_str(),
                    "MIT"
                        | "Apache-2.0"
                        | "BSD-2-Clause"
                        | "BSD-3-Clause"
                        | "ISC"
                        | "CC0-1.0"
                        | "CERN-OHL-P-2.0"
                )
                && !r.repository_license.is_empty()
                && r.files.contains_key(&r.grant)
                && (r.hardware_license == r.repository_license || !r.scope.trim().is_empty()),
            "invalid review for {}",
            r.repository
        );
        let mut seen = BTreeSet::new();
        for (name, digest) in &r.files {
            validate_path(name)?;
            ensure!(
                valid_digest(digest)
                    && seen.insert(name.to_lowercase())
                    && notice.is_match(name.rsplit('/').next().unwrap()),
                "invalid notice {name}"
            );
        }
        all.insert(r.repository.clone(), r);
    }
    Ok(all)
}

impl Pin {
    fn attach(&mut self, reviews: &BTreeMap<String, Review>) -> Result<()> {
        static REPO: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$").unwrap());
        validate_path(&self.repository)?;
        validate_path(&self.entry)?;
        ensure!(
            REPO.is_match(&self.repository)
                && self.entry.ends_with(".kicad_pro")
                && valid_digest(&self.sha256)
                && self.revision.len() == 40
                && self
                    .revision
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "invalid pin"
        );
        let review = reviews.get(&self.repository).context("missing review")?;
        ensure!(
            self.revision == review.revision
                && self.entry == review.entry
                && self.sha256 == review.sha256
                && self.license == review.hardware_license,
            "stale license review for {}",
            self.repository
        );
        self.notices.clone_from(&review.files);
        Ok(())
    }

    pub fn folder(&self, cache: &Path) -> PathBuf {
        cache.join(&self.repository).join(&self.revision)
    }

    fn included(&self, name: &str) -> bool {
        let root = Path::new(&self.entry);
        let path = Path::new(name);
        name == self.entry
            || path == root.with_extension("kicad_pcb")
            || path == root.with_extension("kicad_dru")
            || (path.starts_with(root.parent().unwrap())
                && name.ends_with(".kicad_sch")
                && !name.rsplit('/').next().unwrap().starts_with('~')
                && !name.split('/').any(|p| p.ends_with("-backups")))
    }

    fn snapshot(&self, dir: &Path) -> Result<String> {
        let mut pending = self.notices.clone();
        ensure!(!pending.is_empty(), "missing notice inventory");
        for ext in ["kicad_pro", "kicad_pcb", "kicad_sch"] {
            ensure!(
                dir.join(&self.entry).with_extension(ext).is_file(),
                "missing {ext}"
            );
        }
        let root = dir.canonicalize()?;
        let mut files = BTreeMap::new();
        for item in WalkDir::new(dir).follow_root_links(false) {
            let item = item?;
            ensure!(
                !item.path_is_symlink() && item.path().canonicalize()?.starts_with(&root),
                "snapshot link"
            );
            if item.file_type().is_dir() {
                continue;
            }
            let name = item
                .path()
                .strip_prefix(dir)?
                .to_str()
                .context("non UTF-8 path")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            ensure!(item.file_type().is_file(), "not a file");
            if let Some(expected) = pending.remove(&name) {
                ensure!(
                    sha(read(item.path())?) == expected,
                    "notice mismatch {name}"
                );
            } else {
                ensure!(self.included(&name), "unexpected file {name}");
                files.insert(name, item.into_path());
            }
        }
        ensure!(pending.is_empty(), "missing license evidence");
        let mut digest = Sha256::new();
        for (name, path) in files {
            digest.update(name);
            digest.update([0]);
            digest.update(Sha256::digest(read(path)?));
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    fn verify(&self, dir: &Path) -> Result<()> {
        ensure!(
            self.snapshot(dir)? == self.sha256,
            "snapshot digest mismatch"
        );
        if self.parity {
            ensure!(
                regex::bytes::Regex::new(r"\(sheet\s")?
                    .is_match(&read(dir.join(&self.entry).with_extension("kicad_sch"))?),
                "missing subsheets"
            );
        }
        Ok(())
    }

    fn extract(&self, bytes: &[u8], dir: &Path) -> Result<()> {
        let mut zip = open_zip(Cursor::new(bytes))?;
        ensure!(
            zip.comment() == self.revision.as_bytes(),
            "revision mismatch"
        );
        let mut seen = BTreeSet::new();
        let mut remaining = MAX;
        for i in 0..zip.len() {
            let member = zip.by_index(i)?;
            let path = member.name()?;
            let Some((_, name)) = path.split_once('/') else {
                continue;
            };
            if member.is_dir() || (!self.notices.contains_key(name) && !self.included(name)) {
                continue;
            }
            validate_path(name)?;
            ensure!(
                !member.is_symlink()
                    && member.size() <= remaining
                    && seen.insert(name.to_lowercase()),
                "linked, ambiguous or oversized input"
            );
            let dest = dir.join(name);
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut file = File::create_new(dest)?;
            let count = std::io::copy(&mut member.take(remaining + 1), &mut file)?;
            remaining = remaining.checked_sub(count).context("snapshot too large")?;
        }
        let supplement = "LICENSE.Apache-2.0.txt";
        if self.notices.contains_key(supplement) {
            File::create_new(dir.join(supplement))?.write_all(
                include_str!("../../../LICENSE")
                    .replace("\r\n", "\n")
                    .as_bytes(),
            )?;
        }
        Ok(())
    }

    pub fn cached(&self, cache: &Path, offline: bool) -> Result<PathBuf> {
        let dir = self.folder(cache);
        let mut current = cache.to_owned();
        for part in dir.strip_prefix(cache)? {
            current.push(part);
            ensure!(!current.is_symlink(), "snapshot escapes cache");
        }
        if dir.exists() {
            self.verify(&dir)?;
        } else {
            ensure!(!offline, "offline cache miss for {}", self.repository);
            let url = format!(
                "https://codeload.github.com/{}/zip/{}",
                self.repository, self.revision
            );
            let data = download(&url, MAX as usize, 90)?;
            let parent = dir.parent().unwrap();
            fs::create_dir_all(parent)?;
            ensure!(
                parent.canonicalize()?.starts_with(cache.canonicalize()?),
                "invalid cache"
            );
            let temp = tempfile::tempdir_in(parent)?;
            let staging = temp.path().join("snapshot");
            fs::create_dir(&staging)?;
            self.extract(&data, &staging)?;
            self.verify(&staging)?;
            fs::rename(staging, &dir)?;
        }
        Ok(dir.join(&self.entry))
    }
}

pub fn manifest(path: &Path, full: bool) -> Result<(Vec<Pin>, String)> {
    let raw = fs::read_to_string(path)?.replace("\r\n", "\n");
    let Manifest {
        schema,
        mut project,
    } = toml::from_str(&raw)?;
    ensure!(schema == 1, "unsupported manifest");
    let reviews = reviews(load(REVIEW)?)?;
    let mut repos = BTreeSet::new();
    let mut digests = BTreeSet::new();
    for row in &mut project {
        row.attach(&reviews)?;
        ensure!(
            repos.insert(row.repository.to_lowercase())
                && digests.insert(row.sha256.clone())
                && matches!(row.version, 8..=10)
                && matches!(row.layers, 2 | 4 | 6 | 8),
            "duplicate or invalid pin"
        );
    }
    if full {
        ensure!(
            project.len() >= 150
                && project.iter().filter(|p| p.parity).count() >= 30
                && (8..=10).all(|v| project.iter().any(|r| r.version == v))
                && [2, 4]
                    .iter()
                    .all(|&l| project.iter().any(|r| r.layers == l)),
            "incomplete corpus"
        );
    }
    Ok((project, sha(raw)))
}

pub fn parity(rows: &[Pin]) -> Result<Vec<Pin>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Primary {
        repository: String,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Item {
        Reference(Primary),
        Extra(Pin),
    }
    let reviews = reviews(load(REVIEW)?)?;
    let mut seen: BTreeSet<_> = rows
        .iter()
        .filter(|r| r.parity)
        .map(|r| r.repository.to_lowercase())
        .collect();
    let mut result = vec![];
    for item in load::<Vec<Item>>(PARITY)? {
        let pin = match item {
            Item::Reference(p) => rows
                .iter()
                .find(|r| r.repository == p.repository)
                .context("unknown primary pin")?
                .clone(),
            Item::Extra(mut row) => {
                ensure!(
                    !rows.iter().any(|p| p.repository == row.repository),
                    "conflicting primary pin"
                );
                row.attach(&reviews)?;
                row
            }
        };
        ensure!(
            seen.insert(pin.repository.to_lowercase()),
            "duplicate parity pin"
        );
        result.push(pin);
    }
    ensure!(seen.len() >= 64, "too few parity projects");
    Ok(result)
}

#[cfg(test)]
mod tests;
