//! Package only a trusted native build on its own platform.
use super::{
    archives::{self, Entries},
    notices,
    policy::validate_tag,
};
use crate::util::*;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const TARGETS: &[(&str, &str, &str, u32)] = &[
    ("x86_64-pc-windows-msvc", "windows", "x64", 0x8664),
    ("aarch64-pc-windows-msvc", "windows", "arm64", 0xAA64),
    ("x86_64-unknown-linux-gnu", "linux", "x64", 62),
    ("aarch64-unknown-linux-gnu", "linux", "arm64", 183),
    ("x86_64-apple-darwin", "macos", "x64", 0x01000007),
    ("aarch64-apple-darwin", "macos", "arm64", 0x0100000C),
];
const ASSETS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../plugins/kicad-native");
pub fn platform(target: &str) -> Result<(&'static str, &'static str, u32)> {
    TARGETS
        .iter()
        .find(|t| t.0 == target)
        .map(|&(_, os, arch, cpu)| (os, arch, cpu))
        .context("unsupported native target")
}

pub(super) fn header(data: &[u8]) -> Result<(&'static str, u32)> {
    ensure!(data.len() >= 64, "short header");
    let u16_at = |i: usize| u16::from_le_bytes(data[i..i + 2].try_into().unwrap());
    let u32_at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    if data.starts_with(b"MZ") {
        let pos = u32_at(60) as usize;
        if (64..=data.len() - 26).contains(&pos) && data[pos..].starts_with(b"PE\0\0") {
            let size = u16_at(pos + 20) as usize;
            if u16_at(pos + 22) & 0x2002 == 2
                && u16_at(pos + 24) == 0x20b
                && size >= 112
                && pos + 24 + size <= data.len()
            {
                return Ok(("windows", u16_at(pos + 4).into()));
            }
        }
    } else if data.starts_with(b"\x7fELF\x02\x01\x01")
        && matches!(data[7], 0 | 3)
        && matches!(u16_at(16), 2 | 3)
        && data[24..32] != [0; 8]
    {
        return Ok(("linux", u16_at(18).into()));
    } else if data.starts_with(b"\xcf\xfa\xed\xfe") && u32_at(12) == 2 {
        return Ok(("macos", u32_at(4)));
    }
    bail!("expected a 64-bit PE, ELF or thin Mach-O executable")
}

pub(super) fn manifests(target: &str, version: &str) -> Result<(Value, Value)> {
    let (os, cpu, _) = platform(target)?;
    let version = version.strip_prefix('v').unwrap_or(version);
    ensure!(
        validate_tag(&format!("v{version}"))? == version,
        "PCM requires a stable version"
    );
    let label = match os {
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "Linux",
    };
    let dir = Path::new(ASSETS);
    let mut meta: Value = load(dir.join("metadata.json"))?;
    let mut plugin: Value = load(dir.join("plugin.json"))?;
    ensure!(
        meta["license"] == "Apache-2.0" && meta["type"] == "plugin",
        "invalid plugin metadata"
    );
    for doc in [&mut meta, &mut plugin] {
        doc["identifier"] = json!(format!("org.boardproof.native-{os}-{cpu}"));
        doc["name"] = json!(format!("BoardProof Native ({label} {cpu})"));
        doc["description"] = json!(format!(
            "Offline PCB and schematic verification in KiCad for {label} {cpu}."
        ));
    }
    meta["versions"] = json!([{"version":version,"status":"stable","platforms":[os],"runtime":"ipc","kicad_version":if os=="windows"{"9.0"}else{"10.0.1"}}]);
    let action = &plugin["actions"][0];
    ensure!(
        plugin["runtime"] == json!({"type": "exec"})
            && plugin["actions"].as_array().is_some_and(|a| a.len() == 1)
            && action["entrypoint"] == "boardproof-kicad"
            && action["icons-light"] == json!(["resources/icon.png"])
            && action["icons-dark"] == json!(["resources/icon-dark.png"]),
        "invalid native editor action"
    );
    if os == "windows" {
        plugin["actions"][0]["entrypoint"] = json!("boardproof-kicad.exe");
    }
    Ok((meta, plugin))
}

const SCHEMAS: &[(&str, &str)] = &[
    (
        "api/schemas/api.v1.schema.json",
        "baca014f3f344df0744bd18827a886eb2eba2f936412edf6ccc8ca5df7fdbc7e",
    ),
    (
        "kicad/pcm/schemas/pcm.v1.schema.json",
        "ed07f48d3dceb3af723bba347c6b90d3fc74228b3d73bcb8954850c39f8d9015",
    ),
    (
        "kicad/pcm/schemas/pcm.v2.schema.json",
        "693506bc17d3736fc42769f82df9a970e23834db58ac5b506607541b75cc7865",
    ),
];
fn validate(meta: &Value, plugin: &Value) -> Result<()> {
    for (path, hash) in SCHEMAS {
        let bytes = download(
            &format!("https://raw.githubusercontent.com/KiCad/kicad-source-mirror/10.0.8/{path}"),
            65536,
            15,
        )?;
        ensure!(sha(&bytes) == *hash, "changed schema {path}");
        let schema: Value = serde_json::from_slice(&bytes)?;
        let doc = if path.starts_with("api/") {
            plugin
        } else {
            meta
        };
        jsonschema::validate(&schema, doc).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
    }
    Ok(())
}

fn icon(name: &str) -> Result<Vec<u8>> {
    let bytes = read(Path::new(ASSETS).join("resources").join(name))?;
    ensure!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0@\0\0\0@"),
        "expected 64x64 PNG"
    );
    Ok(bytes)
}

pub(super) fn identity(version: &str, mut check: impl FnMut(&str) -> Result<i32>) -> Result<()> {
    let other = if version == "0.0.0" { "0.0.1" } else { "0.0.0" };
    ensure!(
        check(version)? == 0 && check(other)? == 2,
        "editor did not verify its exact version"
    );
    Ok(())
}

pub(super) fn contents(
    meta: &Value,
    plugin: &Value,
    notice: Vec<u8>,
    payload: Vec<u8>,
) -> Result<Entries> {
    let icon_light = icon("icon.png")?;
    let entry = field(&plugin["actions"][0], "entrypoint")?;
    let root = Path::new(ASSETS).join("../..");
    Ok(Entries::from([
        ("metadata.json".into(), pretty(meta)?.into_bytes()),
        ("resources/icon.png".into(), icon_light.clone()),
        ("plugins/plugin.json".into(), pretty(plugin)?.into_bytes()),
        ("plugins/resources/icon.png".into(), icon_light),
        (
            "plugins/resources/icon-dark.png".into(),
            icon("icon-dark.png")?,
        ),
        ("plugins/LICENSE".into(), read(root.join("LICENSE"))?),
        ("plugins/NOTICE".into(), read(root.join("NOTICE"))?),
        ("plugins/THIRD-PARTY-NOTICES.txt".into(), notice),
        (format!("plugins/{entry}"), payload),
    ]))
}

#[derive(clap::Args)]
pub struct Package {
    #[arg(long)]
    target: String,
    #[arg(long)]
    version: String,
    #[arg(long)]
    binary: PathBuf,
    #[arg(long)]
    out_zip: PathBuf,
    #[arg(long)]
    notices: PathBuf,
    #[arg(long)]
    require_official_schemas: bool,
    #[arg(long)]
    source_date_epoch: Option<u64>,
}

impl Package {
    pub fn run(self) -> Result<()> {
        let target = &self.target;
        let (os, _, cpu) = platform(target)?;
        let binary = self.binary.canonicalize()?;
        ensure!(
            self.out_zip.extension().is_some_and(|e| e == "zip"),
            "expected ZIP output"
        );
        if self.out_zip.exists() {
            let path = self.out_zip.canonicalize()?;
            ensure!(
                path != binary && path != self.notices.canonicalize()?,
                "output overlaps input"
            );
        }
        let data = read(&binary)?;
        ensure!(
            header(&data)? == (os, cpu),
            "executable does not match {target}"
        );
        if os == "macos" {
            archives::verify_mac(&binary, target)?;
            ensure!(
                read(&binary)? == data,
                "signature verification changed input"
            );
        }
        let (meta, plugin) = manifests(target, &self.version)?;
        if self.require_official_schemas {
            validate(&meta, &plugin)?;
        }
        let notices = read(self.notices)?;
        ensure!(
            notices == notices::generate(target)?.as_bytes(),
            "stale or incorrect notices"
        );
        let version = field(&meta["versions"][0], "version")?;
        identity(version, |probe| {
            Ok(timed(
                Command::new(&binary).args(["--verify-plugin-version", probe]),
                15,
            )?
            .0)
        })?;
        ensure!(
            read(&binary)? == data,
            "executable changed during identity verification"
        );
        let entry = field(&plugin["actions"][0], "entrypoint")?;
        ensure!(
            binary.file_name().is_some_and(|n| n == entry),
            "wrong executable name"
        );
        let member = format!("plugins/{entry}");
        let hash = sha(&data);
        let files = contents(&meta, &plugin, notices, data)?;
        let bytes = archives::zip(&files, &member, archives::epoch(self.source_date_epoch)?)?;
        ensure!(
            archives::unzip(&bytes, &member)? == files,
            "PCM contents changed"
        );
        let tmp = tempfile::tempdir()?;
        let archive = tmp.path().join("candidate.zip");
        fs::write(&archive, &bytes)?;
        let extracted = tmp.path().join(&member);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            run(Command::new("unzip")
                .arg("-q")
                .arg(&archive)
                .arg(&member)
                .arg("-d")
                .arg(tmp.path()))?;
            ensure!(
                fs::metadata(&extracted)?.permissions().mode() & 0o777 == 0o755,
                "lost executable mode"
            );
            if os == "macos" {
                archives::verify_mac(&extracted, target)?;
            }
        }

        #[cfg(not(unix))]
        zip::ZipArchive::new(fs::File::open(archive)?)?.extract(tmp.path())?;
        ensure!(sha(read(extracted)?) == hash, "extracted payload changed");
        write(&self.out_zip, &bytes)?;
        ensure!(read(self.out_zip)? == bytes, "archive changed on disk");
        println!(
            "{}",
            pretty(&json!({
                "target": target,
                "version": version,
                "identifier": meta["identifier"],
                "entrypoint": entry,
                "binary_sha256": hash,
                "sha256": sha(&bytes),
                "size": bytes.len(),
            }))?
            .trim_end()
        );
        Ok(())
    }
}

#[derive(clap::Args)]
pub struct Assembly {
    #[arg(long)]
    pub version: String,
    #[arg(long)]
    pub repository: String,
    #[arg(long)]
    pub input: PathBuf,
    #[arg(long)]
    pub out: PathBuf,
}

impl Assembly {
    pub fn run(&self) -> Result<()> {
        let version = &self.version;
        let dirs = fs::read_dir(&self.input)?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<BTreeSet<_>>>()?;
        ensure!(
            dirs == TARGETS
                .iter()
                .map(|t| format!("native-pcm-{}", t.0))
                .collect(),
            "expected six native artifacts"
        );
        for &(t, os, _, cpu) in TARGETS {
            let (mut meta, plugin) = manifests(t, version)?;
            let dir = self.input.join(format!("native-pcm-{t}"));
            let stem = format!("boardproof-kicad-{version}-{t}");
            let name = format!("{stem}.zip");
            let bytes = read(dir.join(&name))?;
            let pins: Value = load(dir.join("checksums.json"))?;
            let entry = field(&plugin["actions"][0], "entrypoint")?;
            ensure!(
                pins["version"] == *version
                    && pins["target"] == t
                    && pins["identifier"] == meta["identifier"]
                    && pins["entrypoint"] == entry
                    && pins["size"] == bytes.len()
                    && pins["sha256"] == sha(&bytes),
                "invalid native pins for {t}"
            );
            let member = format!("plugins/{entry}");
            let mut files = archives::unzip(&bytes, &member)?;
            let installed = files.values().map(Vec::len).sum::<usize>();
            let exe = files.remove(&member).context("missing editor")?;
            ensure!(
                pins["binary_sha256"] == sha(&exe) && header(&exe)? == (os, cpu),
                "invalid editor payload"
            );
            let notice = files
                .remove("plugins/THIRD-PARTY-NOTICES.txt")
                .context("missing notices")?;
            ensure!(!notice.is_empty(), "empty notices");
            // LICENSE and NOTICE may use CRLF in a Windows checkout.
            let expected = contents(&meta, &plugin, notice, exe)?;
            ensure!(
                files.len() + 2 == expected.len(),
                "unexpected native file count"
            );
            for (key, data) in files {
                let want = expected.get(&key).context("unexpected native member")?;
                if matches!(key.as_str(), "plugins/LICENSE" | "plugins/NOTICE") {
                    ensure!(
                        std::str::from_utf8(&data)?.replace("\r\n", "\n")
                            == std::str::from_utf8(want)?.replace("\r\n", "\n"),
                        "license mismatch"
                    );
                } else {
                    ensure!(data == *want, "invalid native member {key}");
                }
            }
            let v = &mut meta["versions"][0];
            v["download_url"] = json!(format!(
                "https://github.com/{}/releases/download/v{version}/{name}",
                self.repository
            ));
            v["download_sha256"] = pins["sha256"].clone();
            v["download_size"] = pins["size"].clone();
            v["install_size"] = json!(installed);
            write(self.out.join(name), bytes)?;
            write(
                self.out.join(format!("{stem}-metadata.json")),
                pretty(&meta)?,
            )?;
        }
        Ok(())
    }
}
