use super::{
    archives::{TARGETS, archive_name, signature, verified},
    policy::validate_tag,
};
use crate::util::*;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const REPO: &str = "tymm0/boardproof";
#[derive(clap::Args)]
pub struct Build {
    #[arg(long)]
    pub tag: String,
    #[arg(long, num_args = 1.., required = true)]
    pub meta: Vec<PathBuf>,
    #[arg(long)]
    pub archives_dir: PathBuf,
    #[arg(long)]
    pub extra_checksum_file: Vec<PathBuf>,
    #[arg(long, default_value = REPO)]
    pub repository: String,
    #[arg(long)]
    pub sums_out: PathBuf,
    #[arg(long)]
    pub manifest_out: PathBuf,
}

fn digest(v: &Value, key: &str) -> Result<String> {
    let text = field(v, key)?.to_ascii_lowercase();
    ensure!(valid_digest(&text), "invalid {key}");
    Ok(text)
}

fn new(repo: &str) -> Value {
    json!({
        "schema_version": 1,
        "default_repository": repo,
        "aliases": {},
        "releases": {},
    })
}

impl Build {
    pub fn run(&self) -> Result<()> {
        let tag = &self.tag;
        let base = validate_tag(tag)?;
        let mut manifest = new(&self.repository);
        let mut sums = BTreeMap::new();
        let mut targets = BTreeMap::new();
        for p in &self.meta {
            let meta: Value = load(p)?;
            let t = field(&meta, "target")?;
            let name = archive_name(tag, t);
            ensure!(
                TARGETS.contains(&t)
                    && meta["version"] == *tag
                    && meta["signature"] == signature(t)
                    && meta["archive"] == name,
                "invalid release metadata for {t}"
            );
            let hash = digest(&meta, "archive_sha256")?;
            let pins = json!({"sha256": hash, "binary_sha256": digest(&meta,"binary_sha256")?});
            verified(&read(self.archives_dir.join(&name))?, tag, t, &pins)?;
            ensure!(
                targets.insert(t.to_owned(), pins).is_none(),
                "duplicate target"
            );
            sums.insert(name, hash);
        }
        ensure!(targets.len() == TARGETS.len(), "incomplete CLI matrix");
        for path in &self.extra_checksum_file {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .context("bad filename")?;
            ensure!(
                !name.contains(['\n', '\r', '\\'])
                    && sums.insert(name.into(), sha(read(path)?)).is_none(),
                "invalid checksum filename"
            );
        }
        let lines = sums
            .iter()
            .map(|(name, hash)| format!("{hash}  {name}\n"))
            .collect::<String>();
        if !tag.contains('-') {
            manifest["aliases"][format!("v{}", base.split('.').next().unwrap())] = json!(tag);
        }
        manifest["releases"][tag] = json!(targets);
        write(&self.sums_out, lines)?;
        write(&self.manifest_out, pretty(&manifest)?)
    }
}

pub fn sync(source: &Path, outputs: &[PathBuf]) -> Result<()> {
    let mut manifest: Value = load(source)?;
    let releases = manifest["releases"].as_object_mut().context("releases")?;
    ensure!(!releases.is_empty(), "empty releases");
    for (tag, targets) in releases {
        validate_tag(tag)?;
        ensure!(
            targets.as_object().context("targets")?.len() == TARGETS.len(),
            "invalid target set"
        );
        for t in TARGETS {
            targets[t] = json!({
                "sha256": digest(&targets[t],"sha256")?,
                "binary_sha256": digest(&targets[t],"binary_sha256")?,
            });
        }
    }
    ensure!(manifest["schema_version"] == 1, "unknown source manifest");
    for path in outputs {
        let mut merged = if path.is_file() {
            load(path)?
        } else {
            new(REPO)
        };
        ensure!(merged["schema_version"] == 1, "unknown consumer manifest");
        if let Some(repo) = manifest.get("default_repository") {
            merged["default_repository"] = repo.clone();
        }
        for k in ["aliases", "releases"] {
            if let Some(map) = manifest.get(k) {
                merged[k]
                    .as_object_mut()
                    .context("invalid consumer map")?
                    .extend(map.as_object().context("invalid source map")?.clone());
            }
        }
        write(path, pretty(&merged)?)?;
    }
    Ok(())
}

fn file_uri(path: &Path) -> Result<String> {
    let abs = std::path::absolute(path)?;
    let mut uri = String::from(if cfg!(windows) { "file:///" } else { "file://" });
    for c in abs
        .to_str()
        .context("invalid path")?
        .replace('\\', "/")
        .bytes()
    {
        if c.is_ascii_alphanumeric() || b"/:.-_~".contains(&c) {
            uri.push(c as char);
        } else {
            uri.push_str(&format!("%{c:02X}"));
        }
    }
    Ok(uri)
}

pub fn formula(manifest: &Value, tag: &str, local: Option<&Path>) -> Result<String> {
    let version = validate_tag(tag)?;
    ensure!(!tag.contains('-'), "Homebrew requires a stable release");
    let repo = format!("https://github.com/{REPO}");
    let mut sources = String::new();
    for (cpu, arch) in [("arm", "aarch64"), ("intel", "x86_64")] {
        let t = format!("{arch}-apple-darwin");
        let name = archive_name(tag, &t);
        let hash = field(&manifest["releases"][tag][&t], "sha256")?;
        ensure!(valid_digest(hash), "invalid digest");
        let url = if let Some(dir) = local {
            let archive = dir.join(name);
            ensure!(sha(read(&archive)?) == hash, "Mac archive mismatch");
            file_uri(&archive)?
        } else {
            format!("{repo}/releases/download/{tag}/{name}")
        };
        sources.push_str(&format!(
            "  on_{cpu} do\n    url \"{url}\"\n    sha256 \"{hash}\"\n  end\n\n"
        ));
    }
    Ok(format!(
        r##"class Boardproof < Formula
  desc "Offline PCB verification for KiCad"
  homepage "{repo}"
  version "{version}"
  license "Apache-2.0"

{sources}  depends_on :macos

  def install
    bin.install "boardproof"
  end

  test do
    assert_equal ["boardproof", version.to_s], shell_output("#{{bin}}/boardproof --version").split.first(2)
  end
end
"##
    ))
}
