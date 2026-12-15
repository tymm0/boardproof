use anyhow::{Context, Result, bail, ensure};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

pub fn sha(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let path = path.as_ref();
    fs::read(path).with_context(|| format!("reading {}", path.display()))
}

/// Check local headers against the central directory before trusting any member.
pub fn open_zip<R: Read + Seek>(reader: R) -> Result<zip::ZipArchive<R>> {
    let mut archive = zip::ZipArchive::new(reader)?;
    archive
        .validate_header_consistency()
        .context("inconsistent ZIP headers")?;
    Ok(archive)
}

pub fn load<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T> {
    let path = path.as_ref();
    serde_json::from_slice(&read(path)?).with_context(|| format!("parsing {}", path.display()))
}

pub fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .with_context(|| format!("missing or invalid {key}"))
}

pub fn pretty(data: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string_pretty(data)? + "\n")
}

pub fn write(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    let temp = output_file(path)?;
    fs::write(temp.path(), data)?;
    temp.persist(path)?;
    Ok(())
}

/// Stage beside the destination so replacement never writes through links.
pub fn output_file(path: &Path) -> Result<tempfile::NamedTempFile> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    ensure!(
        !matches!(
            ext.as_str(),
            "kicad_pro" | "kicad_sch" | "kicad_pcb" | "kicad_dru"
        ),
        "refusing design output"
    );
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    Ok(tempfile::NamedTempFile::new_in(parent)?)
}

pub fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("running {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} returned {status}");
    Ok(())
}

pub fn output(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().with_context(|| format!("running {cmd:?}"))?;
    ensure!(
        out.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.replace("\r\n", "\n"))
}

/// Use a file so large reports cannot block a child waiting for the parent to drain a pipe.
pub fn timed(cmd: &mut Command, seconds: u64) -> Result<(i32, Vec<u8>)> {
    let (status, bytes, _) = capture(cmd, seconds)?;
    Ok((status, bytes))
}

pub fn capture(cmd: &mut Command, seconds: u64) -> Result<(i32, Vec<u8>, String)> {
    let mut file = tempfile::tempfile()?;
    let mut errors = tempfile::tempfile()?;
    let mut child = cmd
        .stdout(file.try_clone()?)
        .stdin(Stdio::null())
        .stderr(errors.try_clone()?)
        .spawn()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    let Some(status) = child.wait_timeout(Duration::from_secs(seconds))? else {
        let _ = child.kill();
        child.wait()?;
        bail!("timeout")
    };
    let mut bytes = vec![];
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    errors.rewind()?;
    let mut stderr = vec![];
    errors.take(4096).read_to_end(&mut stderr)?;
    Ok((
        status.code().unwrap_or(-1),
        bytes,
        String::from_utf8_lossy(&stderr).into_owned(),
    ))
}

pub fn default_bin() -> PathBuf {
    PathBuf::from(format!(
        "target/debug/boardproof{}",
        std::env::consts::EXE_SUFFIX
    ))
}

/// Only maintainer commands fetch inputs. Callers verify the pinned contents.
pub fn download(url: &str, limit: usize, timeout: u64) -> Result<Vec<u8>> {
    let tmp = tempfile::NamedTempFile::new()?;
    run(Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--retry",
            "2",
            "--max-time",
            &timeout.to_string(),
            "--max-filesize",
            &limit.to_string(),
            "--output",
        ])
        .arg(tmp.path())
        .arg(url))?;
    ensure!(
        tmp.as_file().metadata()?.len() <= limit as u64,
        "download exceeds size limit"
    );
    read(tmp.path())
}
