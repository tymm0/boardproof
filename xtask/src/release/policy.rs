use crate::util::*;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{env, fs, io::Write, process::Command};

pub fn version() -> Result<String> {
    let manifest: toml::Value = toml::from_str(&fs::read_to_string("Cargo.toml")?)?;
    Ok(manifest["workspace"]["package"]["version"]
        .as_str()
        .context("version")?
        .to_owned())
}

pub fn validate_tag(tag: &str) -> Result<&str> {
    let parts = regex::Regex::new(r"^v([0-9]+\.[0-9]+\.[0-9]+)(?:-[0-9A-Za-z.-]+)?$")?
        .captures(tag)
        .context("expected vX.Y.Z with optional prerelease")?;
    Ok(parts.get(1).unwrap().as_str())
}

#[derive(Debug)]
pub(super) struct Plan {
    pub tag: String,
    pub pcm: String,
    pub publish: bool,
}

pub(super) fn resolve(
    event: &str,
    reference: &str,
    input: &str,
    requested: bool,
    cargo: &str,
    pcm: &str,
) -> Result<Plan> {
    let (tag, publish) = match event {
        "push" if reference.starts_with("refs/tags/") => (reference[10..].to_owned(), true),
        "push" if reference.starts_with("refs/heads/codex/release-dry-run/") => {
            (format!("v{cargo}"), false)
        }
        "workflow_dispatch" => (input.to_owned(), requested),
        _ => anyhow::bail!("unexpected release event or branch"),
    };
    let base = validate_tag(&tag)?;
    ensure!(
        !publish || reference == format!("refs/tags/{tag}"),
        "publication requires the matching tag"
    );
    ensure!(
        tag[1..] == *cargo && base == pcm,
        "Cargo and PCM versions must match tag"
    );
    Ok(Plan {
        pcm: if tag.contains('-') {
            String::new()
        } else {
            pcm.to_owned()
        },
        tag,
        publish,
    })
}

pub(super) fn verify_revision(head: &str, sha: &str, tag: &str) -> Result<()> {
    ensure!(
        !head.is_empty() && head == sha && head == tag,
        "checkout, tag and workflow revision disagree"
    );
    Ok(())
}

pub fn preflight() -> Result<()> {
    let reference = env::var("GITHUB_REF")?;
    let meta: Value = load("plugins/kicad-native/metadata.json")?;
    let plan = resolve(
        &env::var("GITHUB_EVENT_NAME")?,
        &reference,
        &env::var("INPUT_VERSION").unwrap_or_default(),
        env::var("INPUT_PUBLISH").as_deref() == Ok("true"),
        &version()?,
        field(&meta["versions"][0], "version")?,
    )?;
    let git = |args: &[&str]| output(Command::new("git").args(args)).map(|s| s.trim().to_owned());
    if plan.publish {
        verify_revision(
            &git(&["rev-parse", "HEAD"])?,
            &env::var("GITHUB_SHA")?,
            &git(&["rev-parse", "--verify", &format!("{reference}^{{commit}}")])?,
        )?;
    }
    let mut out = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(env::var("GITHUB_OUTPUT")?)?;
    writeln!(
        out,
        "tag={}\npcm_version={}\nshould_publish={}\ngit_sha={}\nsource_date_epoch={}",
        plan.tag,
        plan.pcm,
        plan.publish,
        git(&["rev-parse", "--short=7", "HEAD"])?,
        git(&["log", "-1", "--format=%ct"])?
    )?;
    Ok(())
}

pub fn notes(tag: &str, pcm_version: &str, repository: &str) -> String {
    let pcm = if pcm_version.is_empty() {
        String::new()
    } else {
        format!(
            "- **Native KiCad editor** — six `boardproof-kicad-{pcm_version}-<target>.zip` packages. Choose the ZIP for your OS and CPU.\n"
        )
    };
    format!(
        r###"## BoardProof {tag}

Local KiCad 8, 9 and 10 PCB and schematic verification.

### Included assets

- **CLI binaries (6 targets, stripped `< 12 MiB`)** for x86_64 and ARM64 on Linux (static musl), macOS and Windows.
{pcm}- **Checksums and pinned manifest** — `SHA256SUMS.txt` and `boardproof-{tag}-manifest.json`

See the [installation guide](https://github.com/{repository}/blob/{tag}/guides/installation.md)
for supported KiCad versions and Homebrew availability. Windows binaries are unsigned. macOS binaries carry
ad hoc signatures only. Apple has not authenticated the publisher or notarized
these binaries. Gatekeeper may block downloaded files. Keep its protections enabled.

### Verify a download (Linux x86_64 example)

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
gh attestation verify boardproof-{tag}-x86_64-unknown-linux-musl.tar.gz --repo {repository}
gh attestation verify SHA256SUMS.txt --repo {repository}
```

### Update Action pins

```bash
cargo xtask sync --from-manifest boardproof-{tag}-manifest.json
```
"###
    )
}
