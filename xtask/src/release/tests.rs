use super::{archives::*, manifest, native, policy};
use crate::util::*;
use anyhow::Result;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path, process::Command};
use tempfile::tempdir;
const TAG: &str = "v1.0.0";
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
const WORKFLOW: &str = include_str!("../../../.github/workflows/release.yml");
const NATIVE: &str = include_str!("../../../.github/workflows/native-ipc.yml");

#[test]
fn publication_requires_matched_versions_tag_and_revision() -> Result<()> {
    let plan = |event, reference, tag, publish, cargo, pcm| {
        policy::resolve(event, reference, tag, publish, cargo, pcm)
    };
    for (event, publish) in [("push", false), ("workflow_dispatch", true)] {
        let resolve = |reference, cargo, pcm| plan(event, reference, TAG, publish, cargo, pcm);
        assert!(resolve("refs/heads/main", "1.0.0", "1.0.0").is_err());
        assert!(resolve("refs/tags/v1.0.1", "1.0.0", "1.0.0").is_err());
        assert!(resolve("refs/tags/v1.0.0", "1.2.0", "1.0.0").is_err());
        assert!(resolve("refs/tags/v1.0.0", "1.0.0", "1.2.0").is_err());
        assert!(resolve("refs/tags/v1.0.0", "1.0.0", "1.0.0")?.publish);
    }
    assert!(policy::verify_revision("abc", "abc", "def").is_err());
    assert!(policy::verify_revision("abc", "def", "abc").is_err());
    policy::verify_revision("abc", "abc", "abc")
}

#[test]
fn rehearsals_never_publish() -> Result<()> {
    for (event, reference) in [
        ("push", "refs/heads/codex/release-dry-run/check"),
        ("workflow_dispatch", "refs/heads/main"),
    ] {
        assert!(!policy::resolve(event, reference, TAG, false, "1.0.0", "1.0.0")?.publish);
        assert!(policy::resolve(event, reference, TAG, false, "1.0.0", "1.2.0").is_err());
    }
    let (build, publish) = WORKFLOW
        .replace("\r\n", "\n")
        .split_once("\n  publish:\n")
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .unwrap();
    for op in [
        ": write",
        "actions/attest-build-provenance",
        "gh release create",
    ] {
        assert!(!build.contains(op));
        assert!(publish.contains(op));
    }
    for guard in [
        "github.ref_type == 'tag'",
        "should_publish == 'true'",
        "needs: [preflight, assemble, macos-validation]",
    ] {
        assert!(publish.split("    steps:").next().unwrap().contains(guard));
    }
    assert!(publish.contains("--verify-tag"));
    Ok(())
}

#[test]
fn prerelease_excludes_pcm() -> Result<()> {
    let tag = "v1.0.0-rc.1";
    let p = policy::resolve(
        "workflow_dispatch",
        "refs/tags/v1.0.0-rc.1",
        tag,
        true,
        "1.0.0-rc.1",
        "1.0.0",
    )?;
    assert!(p.pcm.is_empty());
    assert!(!policy::notes(tag, &p.pcm, "owner/repo").contains("boardproof-kicad-"));
    let notes = policy::notes(TAG, "1.0.0", "owner/repo");
    for text in [
        "boardproof-kicad-1.0.0-<target>.zip",
        "`< 12 MiB`",
        "ad hoc",
        "cargo xtask sync",
    ] {
        assert!(notes.contains(text));
    }
    assert!(
        WORKFLOW
            .matches("if: needs.preflight.outputs.pcm_version != ''")
            .count()
            >= 3
    );
    Ok(())
}

#[test]
fn live_macos_and_native_matrix_gate_release() {
    for text in [
        "host: [macos-15, macos-15-intel]",
        "kicad: ['9.0.9', '10.0.8']",
        "macos/stage.sh",
        "ipc::live::packaged_editor",
        "uses: ./.github/workflows/native-ipc.yml",
        "needs: [preflight, build, reproducibility-check, native-ipc]",
        "cargo xtask assemble-native",
    ] {
        assert!(WORKFLOW.contains(text), "{text}");
    }
    for text in [
        "require_signing",
        "notarytool",
        "trusted-signing-action",
        "MACOS_CERTIFICATE",
    ] {
        assert!(!WORKFLOW.contains(text));
    }
    for text in [
        "workflow_call:",
        "cargo xtask package-native",
        "--require-official-schemas",
        "cargo test --locked -p boardproof-native --features native",
    ] {
        assert!(NATIVE.contains(text));
    }
    for t in TARGETS {
        assert!(WORKFLOW.contains(t));
    }
    for t in native::TARGETS {
        assert!(NATIVE.contains(t.0));
    }
}

#[test]
fn public_rule_anchors_and_commands() -> Result<()> {
    let guide = include_str!("../../../CONTRIBUTING.md");
    for cmd in [
        "cargo xtask verify",
        "cargo test --locked -p boardproof-native --features native",
    ] {
        assert!(guide.contains(cmd));
    }
    let doc = include_str!("../../../guides/rules-reference.md").replace("\r\n", "\n");
    let links = regex::Regex::new(r"\]\(#([^)]+)\)")?
        .captures_iter(&doc)
        .map(|m| m[1].to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(links.len(), 36);
    let anchors = regex::Regex::new(r#"<a id="([^"]+)"></a>\n### `([^`]+)`"#)?
        .captures_iter(&doc)
        .map(|m| {
            assert_eq!(m[1], m[2].to_lowercase());
            m[1].to_owned()
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(links, anchors);
    assert!(doc.contains("BoardProof adds a project note only"));
    Ok(())
}

pub(super) fn package(target: &str, dir: &Path) -> Package {
    Package {
        tag: TAG.into(),
        target: target.into(),
        binary: dir.join("source"),
        repo_root: ROOT.into(),
        out_dir: dir.into(),
        meta_out: None,
        max_binary_bytes: 4096,
        source_date_epoch: Some(1_700_000_000),
    }
}

#[test]
fn deterministic_archives_size_ceiling_and_pins() -> Result<()> {
    let temp = tempdir()?;
    for t in TARGETS {
        let pack = package(t, temp.path());
        let (bytes, meta) = pack.pack(b"final payload".to_vec())?;
        assert_eq!(
            pack.pack(b"final payload".to_vec())?,
            (bytes.clone(), meta.clone())
        );
        assert!(pack.pack(vec![]).is_err());
        assert!(pack.pack(vec![1; 4096]).is_err());
        let pins = json!({
            "sha256": meta["archive_sha256"],
            "binary_sha256": meta["binary_sha256"],
        });
        assert_eq!(verified(&bytes, TAG, t, &pins)?, b"final payload");
        for k in ["sha256", "binary_sha256"] {
            let mut wrong = pins.clone();
            wrong[k] = json!(sha("changed"));
            assert!(verified(&bytes, TAG, t, &wrong).is_err());
        }
    }
    Ok(())
}

#[test]
fn manifest_roundtrip_and_action_compatibility() -> Result<()> {
    let temp = tempdir()?;
    let dir = temp.path();
    let mut build = manifest::Build {
        tag: TAG.into(),
        meta: vec![],
        archives_dir: dir.into(),
        extra_checksum_file: vec![],
        repository: "tymm0/boardproof".into(),
        sums_out: dir.join("sums.txt"),
        manifest_out: dir.join("manifest.json"),
    };
    for t in TARGETS {
        let (bytes, meta) = package(t, dir).pack(t.as_bytes().to_vec())?;
        let path = dir.join(format!("{t}.json"));
        write(dir.join(archive_name(TAG, t)), bytes)?;
        write(&path, pretty(&meta)?)?;
        build.meta.push(path);
    }
    let extra = dir.join("editor.zip");
    write(&extra, "editor")?;
    build.extra_checksum_file.push(extra.clone());
    build.run()?;
    let manifest: Value = load(&build.manifest_out)?;
    assert_eq!(manifest["aliases"]["v1"], TAG);
    let sums = fs::read_to_string(&build.sums_out)?;
    assert_eq!(sums.lines().count(), 7);
    assert!(sums.contains("  editor.zip"));
    let target = dir.join("action.json");
    manifest::sync(&build.manifest_out, std::slice::from_ref(&target))?;
    assert_eq!(load::<Value>(&target)?, manifest);
    if Command::new("node").arg("--version").output().is_ok() {
        let script = r###"
import fs from 'node:fs';
import { parseSha256Sums, verifyFileSha256, resolveTarget, archiveFileName } from './action/scripts/checksum.mjs';
import { resolveVersion } from './action/scripts/install.mjs';
const manifest = JSON.parse(fs.readFileSync(process.argv[1], 'utf8'));
const sums = parseSha256Sums(fs.readFileSync(process.argv[2], 'utf8'));
const distDir = process.argv[3];
const ver = resolveVersion('v1', manifest);
if (ver !== 'v1.0.0') throw new Error('bad alias resolution: ' + ver);
for (const [osName, archName] of [['Linux','X64'],['Linux','ARM64'],['macOS','X64'],['macOS','ARM64'],['Windows','X64'],['Windows','ARM64']]) {
  const target = resolveTarget(osName, archName);
  const asset = archiveFileName(ver, target);
  const pinned = manifest.releases[ver][target.triple].sha256;
  if (sums.get(asset) !== pinned) throw new Error('checksum mismatch for ' + asset);
  verifyFileSha256(`${distDir}/${asset}`, pinned, asset);
}
"###;
        output(
            Command::new("node")
                .current_dir(ROOT)
                .args(["--input-type=module", "-e", script])
                .arg(&target)
                .arg(&build.sums_out)
                .arg(dir),
        )?;
    }
    let public = manifest::formula(&manifest, TAG, None)?;
    let local = manifest::formula(&manifest, TAG, Some(dir))?;
    for cpu in ["on_intel do", "on_arm do"] {
        assert!(public.contains(cpu));
    }
    assert!(local.contains("file:///"));
    assert!(manifest::formula(&manifest, "v1.0.0-rc", None).is_err());
    build.extra_checksum_file.push(extra);
    assert!(build.run().is_err());
    build.extra_checksum_file.pop();
    let path = build.meta.pop().unwrap();
    assert!(build.run().is_err());
    build.meta.push(path.clone());
    build.meta.push(path.clone());
    assert!(build.run().is_err());
    build.meta.pop();
    let original: Value = load(&path)?;
    for field in [
        "signature",
        "version",
        "archive",
        "target",
        "archive_sha256",
        "binary_sha256",
    ] {
        let mut bad = original.clone();
        bad[field] = json!("invalid");
        write(&path, pretty(&bad)?)?;
        assert!(build.run().is_err());
    }
    write(&path, pretty(&original)?)?;
    write(
        dir.join(archive_name(TAG, "x86_64-apple-darwin")),
        "damaged",
    )?;
    assert!(manifest::formula(&manifest, TAG, Some(dir)).is_err());
    assert!(build.run().is_err());
    for key in ["sha256", "binary_sha256"] {
        let mut bad = manifest.clone();
        bad["releases"][TAG][TARGETS[0]][key] = json!("invalid");
        write(&build.manifest_out, pretty(&bad)?)?;
        assert!(manifest::sync(&build.manifest_out, std::slice::from_ref(&target)).is_err());
        assert_eq!(load::<Value>(&target)?, manifest);
    }
    Ok(())
}

fn executable(os: &str, cpu: u32) -> Vec<u8> {
    let mut bytes = vec![0; 256];
    match os {
        "windows" => {
            bytes[..2].copy_from_slice(b"MZ");
            bytes[60] = 64;
            bytes[64..68].copy_from_slice(b"PE\0\0");
            bytes[68..70].copy_from_slice(&(cpu as u16).to_le_bytes());
            bytes[84] = 112;
            bytes[86] = 2;
            bytes[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        }
        "linux" => {
            bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            bytes[16] = 3;
            bytes[18..20].copy_from_slice(&(cpu as u16).to_le_bytes());
            bytes[24] = 1;
        }
        "macos" => {
            bytes[..4].copy_from_slice(b"\xcf\xfa\xed\xfe");
            bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
            bytes[12] = 2;
        }
        _ => unreachable!(),
    }
    bytes
}

#[test]
fn native_target_headers_and_stable_identifiers() -> Result<()> {
    let mut ids = BTreeSet::new();
    for &(t, os, _, cpu) in native::TARGETS {
        let header = executable(os, cpu);
        assert_eq!(native::header(&header)?, (os, cpu));
        let (meta, plugin) = native::manifests(t, "1.0.0")?;
        assert!(ids.insert(meta["identifier"].clone().to_string()));
        assert_eq!(meta["identifier"], plugin["identifier"]);
        for v in ["v1.0.0", "1.0.1", "0.9.0"] {
            assert_eq!(native::manifests(t, v)?.0["identifier"], meta["identifier"]);
        }
        for v in ["latest", "1.0", "1.0.0-rc1", "vv1.0.0"] {
            assert!(native::manifests(t, v).is_err());
        }
    }
    for bytes in [&b""[..], b"MZ", b"\x7fELF", &[0xff; 100]] {
        assert!(native::header(bytes).is_err());
    }
    assert!(native::platform("x86_64-unknown-linux-musl").is_err());
    Ok(())
}

#[test]
fn staging_requires_one_harness_and_protects_design_files() -> Result<()> {
    let dir = tempdir()?;
    let executable = dir.path().join("harness");
    let messages = dir.path().join("cargo.jsonl");
    let out = dir.path().join("ipc-acceptance");
    write(&executable, b"binary")?;
    let stage = |out| {
        super::Task::StageHarness {
            messages: messages.clone(),
            out,
        }
        .run()
    };
    let line = json!({"target": {"name": "boardproof-kicad"}, "executable": executable});
    write(&messages, "{}\n")?;
    assert!(stage(out.clone()).is_err());
    write(&messages, format!("{line}\n{line}\n"))?;
    assert!(stage(out.clone()).is_err());
    write(&messages, format!("{{}}\n{line}\n"))?;
    assert!(stage(out.with_extension("KICAD_PCB")).is_err());
    stage(out.clone())?;
    assert_eq!(read(out)?, b"binary");
    Ok(())
}

#[test]
fn editor_must_reject_wrong_versions() -> Result<()> {
    native::identity("1.0.0", |v| Ok(if v == "1.0.0" { 0 } else { 2 }))?;
    for code in [0, 1, 2] {
        assert!(native::identity("1.0.0", |_| Ok(code)).is_err());
    }
    Ok(())
}

#[test]
fn native_assembly_checks_matrix_and_payloads() -> Result<()> {
    let temp = tempdir()?;
    let app = native::Assembly {
        input: temp.path().join("input"),
        out: temp.path().join("output"),
        version: "1.0.0".into(),
        repository: "owner/repo".into(),
    };
    fs::create_dir(&app.input)?;
    assert!(app.run().is_err());
    let mut candidate = None;
    for &(target, os, _, cpu) in native::TARGETS {
        let dir = app.input.join(format!("native-pcm-{target}"));
        let (meta, plugin) = native::manifests(target, &app.version)?;
        let entry = field(&plugin["actions"][0], "entrypoint")?;
        let payload = executable(os, cpu);
        let files = native::contents(
            &meta,
            &plugin,
            b"third-party attribution".to_vec(),
            payload.clone(),
        )?;
        let archive = zip(&files, &format!("plugins/{entry}"), 0)?;
        let pins = json!({
            "target": target,
            "version": app.version,
            "identifier": meta["identifier"],
            "entrypoint": entry,
            "binary_sha256": sha(&payload),
            "sha256": sha(&archive),
            "size": archive.len(),
        });
        let path = dir.join("checksums.json");
        write(&path, pretty(&pins)?)?;
        let stem = format!("boardproof-kicad-1.0.0-{target}");
        write(dir.join(format!("{stem}.zip")), archive)?;
        candidate = Some((path, pins, stem));
    }
    app.run()?;
    let (path, pins, stem) = candidate.unwrap();
    let meta: Value = load(app.out.join(format!("{stem}-metadata.json")))?;
    assert_eq!(meta["versions"][0]["download_sha256"], pins["sha256"]);
    for k in [
        "entrypoint",
        "target",
        "identifier",
        "sha256",
        "binary_sha256",
        "size",
        "version",
    ] {
        let mut bad = pins.clone();
        bad[k] = Value::Null;
        write(&path, pretty(&bad)?)?;
        assert!(app.run().is_err());
    }
    Ok(())
}
