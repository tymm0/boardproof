use super::*;
use serde_json::Value;
use tempfile::tempdir;

#[test]
fn complete_and_portable_manifest() -> Result<()> {
    let (rows, digest) = manifest(Path::new(MANIFEST), true)?;
    let extra = parity(&rows)?;
    let reviews = reviews(load(REVIEW)?)?;
    assert_eq!(
        rows.iter()
            .chain(&extra)
            .map(|p| &p.repository)
            .collect::<BTreeSet<_>>(),
        reviews.keys().collect()
    );
    let labels: Value = load(Path::new(MANIFEST).with_file_name("labels.json"))?;
    assert_eq!(labels["manifest_sha256"], digest);
    let dir = tempdir()?;
    let file = dir.path().join("pins.toml");
    let text = fs::read_to_string(MANIFEST)?.replace("\r\n", "\n");
    fs::write(&file, text.replace('\n', "\r\n"))?;
    assert_eq!(manifest(&file, true)?, (rows.clone(), digest));
    let first = text.split("[[project]]").nth(1).unwrap();
    fs::write(&file, format!("schema=1\n[[project]]{first}"))?;
    assert!(manifest(&file, true).is_err());
    fs::write(
        &file,
        format!("schema=1\n[[project]]{first}[[project]]{first}"),
    )?;
    assert!(manifest(&file, false).is_err());
    for key in ["license", "entry", "revision", "sha256", "repository"] {
        let mut pin = serde_json::json!(rows[0]);
        pin[key] = serde_json::json!("changed");
        assert!(
            serde_json::from_value::<Pin>(pin)?
                .attach(&reviews)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn grants_are_required_and_reviewed() -> Result<()> {
    let data: Reviews = load(REVIEW)?;
    let r = data.projects[0].clone();
    let invalid = |projects| {
        reviews(Reviews {
            schema: 1,
            reviewed_on: "2026-12-11".into(),
            projects,
        })
        .is_err()
    };
    assert!(invalid(vec![r.clone(), r.clone()]));
    assert!(invalid(vec![Review {
        grant: "missing".into(),
        ..r.clone()
    }]));
    assert!(invalid(vec![Review {
        hardware_license: "unreviewed".into(),
        ..r.clone()
    }]));
    for name in ["../LICENSE", "README.kicad_sch", "license"] {
        let mut bad = r.clone();
        bad.files.insert(name.into(), sha("text"));
        assert!(invalid(vec![bad]));
    }
    let all = reviews(data)?;
    let expected = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30";
    assert_eq!(
        sha(include_str!("../../../../LICENSE").replace("\r\n", "\n")),
        expected
    );
    assert_eq!(
        all["anfroholic/wirebond.svg"].files["LICENSE.Apache-2.0.txt"],
        expected
    );
    for (name, license) in [
        ("anfroholic/wirebond.svg", "Apache-2.0"),
        (
            "CalgaryToSpace/CTS-Ground-Station-UHF-Antenna-Switch",
            "CERN-OHL-P-2.0",
        ),
        (
            "gulotmg/fpga-mcu-dac-adc-conversion-pipeline",
            "CERN-OHL-P-2.0",
        ),
        ("ucandevices/UsbServoController", "CERN-OHL-P-2.0"),
    ] {
        assert_eq!(all[name].hardware_license, license);
        assert_ne!(all[name].repository_license, license);
    }
    Ok(())
}

#[test]
fn smoke_boards_and_attributions_match_upstream() -> Result<()> {
    let dir = Path::new(MANIFEST).with_file_name("smoke");
    let rows: Vec<Value> = load(dir.join("MANIFEST.json"))?;
    let reviews = reviews(load(REVIEW)?)?;
    let mut folders = fs::read_dir(&dir)?
        .filter_map(|d| d.ok().filter(|e| e.path().is_dir()).map(|e| e.file_name()))
        .collect::<BTreeSet<_>>();
    for row in rows {
        let r = &reviews[field(&row, "repository")?];
        assert_eq!(row["revision"], r.revision);
        assert_eq!(row["license"], r.hardware_license);
        let entry = Path::new(&r.entry);
        assert_eq!(
            Path::new(field(&row, "entry")?).file_name(),
            entry.file_name()
        );
        let root = dir.join(field(&row, "id")?);
        assert!(folders.remove(root.file_name().unwrap()));
        assert!(root.join("LICENSE.upstream").exists());
        if r.files
            .keys()
            .any(|s| s.contains("Component Search Engine/"))
        {
            assert!(root.join("COMPONENTS.upstream").exists());
        }
        let mut files = BTreeMap::new();
        for item in WalkDir::new(&root) {
            let item = item?;
            assert!(!item.path_is_symlink());
            if item.file_type().is_dir() {
                continue;
            }
            let bytes = fs::read_to_string(item.path())?.replace("\r\n", "\n");
            match item.file_name().to_str().unwrap() {
                "LICENSE.upstream" => assert_eq!(sha(bytes), r.files[&r.grant]),
                "COMPONENTS.upstream" => assert!(r.files.values().any(|v| v == &sha(&bytes))),
                _ => {
                    let key = entry
                        .parent()
                        .unwrap()
                        .join(item.path().strip_prefix(&root)?)
                        .to_string_lossy()
                        .replace('\\', "/");
                    files.insert(key, Sha256::digest(bytes));
                }
            }
        }
        let mut h = Sha256::new();
        for (k, v) in files {
            h.update(k);
            h.update([0]);
            h.update(v);
        }
        assert_eq!(format!("{:x}", h.finalize()), r.sha256);
    }
    assert!(folders.is_empty());
    Ok(())
}

#[test]
fn reject_unsafe_or_ambiguous_paths() {
    for name in [
        "../x",
        "x/./y",
        "/x",
        "C:/x",
        r"x\y",
        "x/a. ",
        "x/AUX.txt",
        "COM9",
        "x//y",
    ] {
        assert!(validate_path(name).is_err());
    }
}

fn snapshot_zip() -> Result<(Pin, Vec<u8>)> {
    let pin = Pin {
        entry: "dir/a.kicad_pro".into(),
        repository: "a/b".into(),
        revision: "a".repeat(40),
        sha256: String::new(),
        parity: false,
        version: 9,
        layers: 2,
        license: "MIT".into(),
        notices: BTreeMap::from([("LICENSE".into(), sha("grant"))]),
    };
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.set_comment(pin.revision.clone())?;
    for ext in ["pro", "pcb", "sch"] {
        zip.start_file(
            format!("repo/dir/a.kicad_{ext}"),
            zip::write::SimpleFileOptions::default(),
        )?;
        zip.write_all(ext.as_bytes())?;
    }
    zip.start_file("repo/LICENSE", zip::write::SimpleFileOptions::default())?;
    zip.write_all(b"grant")?;
    Ok((pin, zip.finish()?.into_inner()))
}

#[test]
fn inconsistent_snapshot_headers_fail_before_any_extraction() -> Result<()> {
    let dir = tempdir()?;
    let (pin, mut data) = snapshot_zip()?;
    // Change the last member's local name so earlier entries would otherwise be written.
    let name = b"repo/LICENSE";
    let offset = data.windows(name.len()).position(|w| w == name).unwrap();
    data[offset] = b'R';
    let err = pin.extract(&data, dir.path()).unwrap_err();
    assert_eq!(err.to_string(), "inconsistent ZIP headers");
    assert!(dir.path().read_dir()?.next().is_none());
    Ok(())
}

#[test]
fn only_verified_snapshots_can_be_reused() -> Result<()> {
    let dir = tempdir()?;
    let (mut pin, data) = snapshot_zip()?;
    assert!(pin.cached(dir.path(), true).is_err());
    let mut wrong = pin.clone();
    wrong.revision = "b".repeat(40);
    assert!(wrong.extract(&data, dir.path()).is_err());
    let folder = pin.folder(dir.path());
    pin.extract(&data, &folder)?;
    pin.sha256 = pin.snapshot(&folder)?;
    pin.cached(dir.path(), true)?;
    wrong = pin.clone();
    wrong.sha256 = sha("stale");
    assert!(wrong.cached(dir.path(), true).is_err());
    let grant = folder.join("LICENSE");
    fs::write(&grant, "tampered")?;
    assert!(pin.cached(dir.path(), true).is_err());
    fs::remove_file(&grant)?;
    assert!(pin.cached(dir.path(), true).is_err());
    fs::write(grant, "grant")?;
    fs::write(folder.join("boardproof.toml"), "[rules]")?;
    assert!(pin.cached(dir.path(), true).is_err());
    Ok(())
}
