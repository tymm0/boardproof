//! Deterministic distribution archives. Verify exact membership before trusting payloads.
use super::policy::validate_tag;
use crate::util::*;
use anyhow::{Context, Result, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zip::{ZipWriter, write::SimpleFileOptions};

pub const TARGETS: [&str; 6] = [
    "aarch64-apple-darwin",
    "aarch64-pc-windows-msvc",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-musl",
];
pub fn archive_name(tag: &str, target: &str) -> String {
    let ext = if target.ends_with("windows-msvc") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("boardproof-{tag}-{target}.{ext}")
}

fn exe(target: &str) -> &'static str {
    if target.ends_with("windows-msvc") {
        "boardproof.exe"
    } else {
        "boardproof"
    }
}

pub fn signature(target: &str) -> &'static str {
    if target.ends_with("apple-darwin") {
        "adhoc"
    } else {
        "none"
    }
}

const DOCS: [&str; 3] = ["LICENSE", "NOTICE", "README.md"];

pub fn epoch(value: Option<u64>) -> Result<u64> {
    if let Some(n) = value {
        return Ok(n);
    }
    let s = env::var("SOURCE_DATE_EPOCH").unwrap_or_default();
    Ok(if s.trim().is_empty() {
        1_700_000_000
    } else {
        s.trim().parse()?
    })
}

pub type Entries = BTreeMap<String, Vec<u8>>;
fn mode(name: &str, entry: &str) -> u32 {
    if name == entry { 0o755 } else { 0o644 }
}

pub fn zip(entries: &Entries, entry: &str, epoch: u64) -> Result<Vec<u8>> {
    let t = time::OffsetDateTime::from_unix_timestamp(epoch.max(315532800).try_into()?)?;
    let stamp = zip::DateTime::from_date_and_time(
        t.year() as u16,
        t.month() as u8,
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
    )?;
    let options = SimpleFileOptions::default()
        // Preserve the same permissions and archive metadata on every build host.
        .system(zip::System::Unix)
        .last_modified_time(stamp)
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9));
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        archive.start_file(name, options.unix_permissions(mode(name, entry)))?;
        archive.write_all(bytes)?;
    }
    Ok(archive.finish()?.into_inner())
}

pub fn unzip(bytes: &[u8], entry: &str) -> Result<Entries> {
    // Release ZIPs have no comment or ZIP64 footer. Compare the central record count
    // before using the name index, which can collapse duplicate filenames.
    let footer = bytes.last_chunk::<22>().context("short ZIP")?;
    let mut archive = open_zip(Cursor::new(bytes))?;
    ensure!(
        &footer[..4] == b"PK\x05\x06"
            && archive.len() == u16::from_le_bytes([footer[10], footer[11]]) as usize
            && archive.comment().is_empty(),
        "unexpected ZIP footer or duplicate members"
    );
    let mut result = Entries::new();
    for index in 0..archive.len() {
        let mut member = archive.by_index(index)?;
        let name = member.name()?.into_owned();
        // Require the exact Unix mode and zero DOS flags, as written by zip().
        ensure!(
            member.system() == zip::System::Unix
                && member.external_attributes() == (0o100000 | mode(&name, entry)) << 16,
            "wrong ZIP mode for {name}"
        );
        let mut data = vec![];
        member.read_to_end(&mut data)?;
        ensure!(result.insert(name, data).is_none(), "duplicate ZIP member");
    }
    Ok(result)
}

fn tar(root: &str, entries: &Entries, entry: &str, epoch: u64) -> Result<Vec<u8>> {
    let mut archive = tar::Builder::new(GzEncoder::new(vec![], Compression::best()));
    let mut append = |name: &str, mode: u32, kind: tar::EntryType, bytes: &[u8]| -> Result<()> {
        let mut h = tar::Header::new_ustar();
        h.set_size(bytes.len() as u64);
        h.set_mtime(epoch);
        h.set_mode(mode);
        h.set_uid(0);
        h.set_gid(0);
        h.set_entry_type(kind);
        h.set_path(name)?;
        h.set_cksum();
        archive.append(&h, bytes)?;
        Ok(())
    };
    append(root, 0o755, tar::EntryType::Directory, &[])?;
    for (name, data) in entries {
        append(name, mode(name, entry), tar::EntryType::Regular, data)?;
    }
    Ok(archive.into_inner()?.finish()?)
}

fn untar(root: &str, bytes: &[u8], entry: &str) -> Result<Entries> {
    let mut archive = tar::Archive::new(GzDecoder::new(bytes));
    let mut found_root = false;
    let mut files = Entries::new();
    for item in archive.entries()? {
        let mut item = item?;
        let name = String::from_utf8(item.path_bytes().into_owned())?;
        if name.trim_end_matches('/') == root {
            ensure!(
                !found_root && item.header().entry_type().is_dir(),
                "invalid root"
            );
            found_root = true;
        } else {
            ensure!(
                item.header().entry_type().is_file() && item.header().mode()? == mode(&name, entry),
                "invalid tar member"
            );
            let mut content = vec![];
            item.read_to_end(&mut content)?;
            ensure!(
                files.insert(name, content).is_none(),
                "duplicate tar member"
            );
        }
    }
    ensure!(found_root, "missing tar root");
    Ok(files)
}

pub fn verified(bytes: &[u8], tag: &str, target: &str, pins: &Value) -> Result<Vec<u8>> {
    ensure!(
        sha(bytes) == field(pins, "sha256")?,
        "archive digest mismatch {target}"
    );
    let root = format!("boardproof-{tag}-{target}");
    let entry = format!("{root}/{}", exe(target));
    let mut files = if target.ends_with("windows-msvc") {
        unzip(bytes, &entry)?
    } else {
        untar(&root, bytes, &entry)?
    };
    let payload = files.remove(&entry).context("missing executable")?;
    ensure!(
        files.len() == DOCS.len()
            && DOCS
                .iter()
                .all(|doc| files.contains_key(&format!("{root}/{doc}"))),
        "invalid release members"
    );
    ensure!(
        !payload.is_empty() && field(pins, "binary_sha256")? == sha(&payload),
        "payload digest mismatch"
    );
    Ok(payload)
}

pub fn verify_version(path: &Path, tag: &str) -> Result<()> {
    validate_tag(tag)?;
    let text = output(Command::new(path).arg("--version"))?;
    check_version(&text, tag)
}

fn check_version(text: &str, tag: &str) -> Result<()> {
    ensure!(
        text.split_whitespace()
            .take(2)
            .eq(["boardproof", &tag[1..]]),
        "wrong CLI version {text}"
    );
    Ok(())
}

pub fn verify_mac(binary: &Path, target: &str) -> Result<()> {
    let arch = output(Command::new("lipo").arg("-archs").arg(binary))?;
    run(Command::new("codesign")
        .args(["--verify", "--strict", "--verbose=2"])
        .arg(binary))?;
    let info = Command::new("codesign")
        .args(["--display", "--verbose=4"])
        .arg(binary)
        .output()?;
    ensure!(info.status.success(), "failed to read signature");
    check_signature(target, arch.trim(), &String::from_utf8_lossy(&info.stderr))
}

fn check_signature(target: &str, arch: &str, details: &str) -> Result<()> {
    ensure!(
        matches!(
            (target, arch),
            ("x86_64-apple-darwin", "x86_64") | ("aarch64-apple-darwin", "arm64")
        ),
        "wrong Mac architecture"
    );
    ensure!(
        details.lines().any(|line| line == "Signature=adhoc"),
        "expected ad hoc signature"
    );
    Ok(())
}

pub fn validate_mac() -> Result<()> {
    let target = match env::var("HOST_LABEL")?.as_str() {
        "macos-15" if cfg!(target_arch = "aarch64") => "aarch64-apple-darwin",
        "macos-15-intel" if cfg!(target_arch = "x86_64") => "x86_64-apple-darwin",
        _ => anyhow::bail!("expected native macOS architecture"),
    };
    let tag = env::var("TAG")?;
    validate_tag(&tag)?;
    let assets = Path::new("release-assets");
    let manifest: Value = load(assets.join(format!("boardproof-{tag}-manifest.json")))?;
    let payload = verified(
        &read(assets.join(archive_name(&tag, target)))?,
        &tag,
        target,
        &manifest["releases"][&tag][target],
    )?;
    let dest = PathBuf::from(env::var("RUNNER_TEMP")?).join("verified-cli");
    write(&dest, payload)?;
    run(Command::new("chmod").arg("755").arg(&dest))?;
    verify_mac(&dest, target)?;
    verify_version(&dest, &tag)?;
    output(Command::new(dest).args(["list-rules", "--json"]))?;
    Ok(())
}

#[derive(clap::Args)]
pub struct Package {
    #[arg(long)]
    pub tag: String,
    #[arg(long)]
    pub target: String,
    #[arg(long)]
    pub binary: PathBuf,
    #[arg(long, default_value = ".")]
    pub repo_root: PathBuf,
    #[arg(long)]
    pub out_dir: PathBuf,
    #[arg(long)]
    pub meta_out: Option<PathBuf>,
    #[arg(long, default_value_t = 12 * 1024 * 1024)]
    pub max_binary_bytes: usize,
    #[arg(long)]
    pub source_date_epoch: Option<u64>,
}

impl Package {
    pub fn run(&self) -> Result<()> {
        self.run_with(|path, target| {
            run(Command::new("chmod").arg("755").arg(path))?;
            run(Command::new("codesign")
                .args(["--force", "--sign", "-", "--timestamp=none"])
                .arg(path))?;
            verify_mac(path, target)
        })
    }

    fn run_with(&self, sign: impl FnOnce(&Path, &str) -> Result<()>) -> Result<()> {
        validate_tag(&self.tag)?;
        ensure!(
            TARGETS.contains(&self.target.as_str()),
            "unsupported target"
        );
        let temp = tempfile::tempdir()?;
        let mut path = self.binary.clone();
        if signature(&self.target) == "adhoc" {
            path = temp.path().join(exe(&self.target));
            fs::copy(&self.binary, &path)?;
            sign(&path, &self.target)?;
        }
        let (archive, metadata) = self.pack(read(path)?)?;
        let name = field(&metadata, "archive")?;
        write(self.out_dir.join(name), archive)?;
        if let Some(path) = &self.meta_out {
            write(path, pretty(&metadata)?)?;
        }
        println!("Packaged {name} {}", metadata["archive_sha256"]);
        Ok(())
    }

    pub(super) fn pack(&self, payload: Vec<u8>) -> Result<(Vec<u8>, Value)> {
        ensure!(
            !payload.is_empty() && payload.len() < self.max_binary_bytes,
            "empty or oversized CLI"
        );
        let t = &self.target;
        let root = format!("boardproof-{}-{t}", self.tag);
        let epoch = epoch(self.source_date_epoch)?;
        let entry = format!("{root}/{}", exe(t));
        let binary_sha = sha(&payload);
        let size = payload.len();
        let mut files = Entries::from([(entry.clone(), payload)]);
        for name in DOCS {
            files.insert(format!("{root}/{name}"), read(self.repo_root.join(name))?);
        }
        let archive = if t.ends_with("windows-msvc") {
            zip(&files, &entry, epoch)?
        } else {
            tar(&root, &files, &entry, epoch)?
        };
        let meta = json!({
            "schema_version": 1,
            "version": self.tag,
            "target": t,
            "archive": archive_name(&self.tag,t),
            "archive_sha256": sha(&archive),
            "archive_size": archive.len(),
            "binary": exe(t),
            "binary_sha256": binary_sha,
            "binary_size": size,
            "signature": signature(t),
            "source_date_epoch": epoch,
        });
        Ok((archive, meta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_requires_exact_name_and_number() {
        assert!(check_version("boardproof 1.0.0 (abc)", "v1.0.0").is_ok());
        for s in [
            "other 1.0.0",
            "boardproof 1.0.01",
            "boardproof 1.0.0-rc",
            "boardproof",
        ] {
            assert!(check_version(s, "v1.0.0").is_err());
        }
    }

    #[test]
    fn signature_and_architecture_are_independent() {
        for (t, arch) in [
            ("aarch64-apple-darwin", "arm64"),
            ("x86_64-apple-darwin", "x86_64"),
        ] {
            assert!(check_signature(t, arch, "Signature=adhoc\n").is_ok());
            assert!(check_signature(t, "universal", "Signature=adhoc").is_err());
            assert!(check_signature(t, arch, "Signature=adhocX").is_err());
        }
    }

    #[test]
    fn sign_a_copy_and_pin_only_the_result() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = super::super::tests::package("aarch64-apple-darwin", dir.path());
        let meta = dir.path().join("meta.json");
        p.meta_out = Some(meta.clone());
        fs::write(&p.binary, b"original")?;
        assert!(
            p.run_with(|_, _| anyhow::bail!("failed signature"))
                .is_err()
        );
        assert!(!meta.exists());
        p.run_with(|path, _| {
            assert_ne!(path, p.binary);
            fs::write(path, b"signed")?;
            Ok(())
        })?;
        assert_eq!(read(p.binary)?, b"original");
        assert_eq!(load::<Value>(meta)?["binary_sha256"], sha("signed"));
        Ok(())
    }

    #[test]
    fn reject_inconsistent_zip_names() -> Result<()> {
        let files = Entries::from([("readme".into(), vec![1])]);
        let mut bytes = zip(&files, "", 0)?;
        assert_eq!(unzip(&bytes, "")?, files);

        // Change only the local header, leaving the central directory intact.
        let name = bytes.windows(6).position(|w| w == b"readme").unwrap();
        bytes[name] = b'R';
        let err = unzip(&bytes, "").unwrap_err();
        assert_eq!(err.to_string(), "inconsistent ZIP headers");
        Ok(())
    }

    #[test]
    fn reject_special_permissions_and_dos_attributes() -> Result<()> {
        // Set one unexpected bit at a time on an otherwise valid regular file.
        for extra in [0o4000 << 16, 0o2000 << 16, 0o1000 << 16, 0x01, 0x02, 0x10] {
            let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
            let options = SimpleFileOptions::default()
                .system(zip::System::Unix)
                .external_attributes((0o100644 << 16) | extra);
            archive.start_file("readme", options)?;
            let bytes = archive.finish()?.into_inner();
            let err = unzip(&bytes, "").unwrap_err();
            assert_eq!(err.to_string(), "wrong ZIP mode for readme", "{extra:#x}");
        }
        Ok(())
    }

    #[test]
    fn no_missing_or_unexpected_members() -> Result<()> {
        for t in ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-musl"] {
            let root = format!("boardproof-v1.0.0-{t}");
            let entry = format!("{root}/{}", exe(t));
            for extra in [true, false] {
                let mut files: Entries = DOCS
                    .iter()
                    .map(|name| (format!("{root}/{name}"), vec![0]))
                    .collect();
                if extra {
                    files.insert(entry.clone(), vec![1]);
                    files.insert(format!("{root}/other"), vec![2]);
                }
                let bytes = if t.ends_with("msvc") {
                    zip(&files, &entry, 0)?
                } else {
                    tar(&root, &files, &entry, 0)?
                };
                let pins = json!({"sha256": sha(&bytes), "binary_sha256": sha([1])});
                assert!(verified(&bytes, "v1.0.0", t, &pins).is_err());
            }
        }
        let mut duplicate = zip(
            &Entries::from([("one".into(), vec![1]), ("two".into(), vec![2])]),
            "",
            0,
        )?;
        for i in 0..duplicate.len() - 2 {
            if &duplicate[i..i + 3] == b"two" {
                duplicate[i..i + 3].copy_from_slice(b"one");
            }
        }
        assert!(unzip(&duplicate, "").is_err());
        Ok(())
    }
}
