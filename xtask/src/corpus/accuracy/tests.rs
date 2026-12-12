use super::*;
struct Audit {
    labels: Value,
    reports: Reports,
    catalog: Vec<Value>,
}

impl Audit {
    fn new() -> Self {
        Self {
            labels: json!({
                "schema": 1,
                "manifest_sha256": "digest",
                "production": {},
                "cases": [],
            }),
            reports: Reports::from([("host".into(), json!({"diagnostics": []}))]),
            catalog: core()
                .iter()
                .map(|id| json!({"id": id, "default_severity": "warning", "confidence": "high"}))
                .collect(),
        }
    }

    fn production(&mut self) {
        self.labels["production"]["host"] = json!({"reviewer": "review", "evidence": "build"});
    }

    fn label(&mut self, i: usize, kind: &str, severity: &str) {
        let fp = format!("{i:016x}");
        self.labels["cases"].as_array_mut().unwrap().push(json!({
            "repository": "host",
            "rule": "DFM-001",
            "defect": i.to_string(),
            "kind": kind,
            "fingerprints": [fp],
            "evidence": "source",
            "reviewer": "review",
        }));
        self.reports.get_mut("host").unwrap()["diagnostics"]
            .as_array_mut()
            .unwrap()
            .push(json!({"rule_id": "DFM-001", "severity": severity, "fingerprint": fp}));
    }

    fn score(&self, seeds: &[Value]) -> Result<Value> {
        score(&self.catalog, &self.reports, &self.labels, "digest", seeds)
    }
}

#[test]
fn physical_defects_count_once() -> Result<()> {
    let mut a = Audit::new();
    a.production();
    a.label(1, "real_issue", "error");
    a.label(2, "real_issue", "warning");
    a.label(3, "clean", "warning");
    let cases = a.labels["cases"].as_array_mut().unwrap();
    let second = cases.remove(1);
    cases[0]["fingerprints"]
        .as_array_mut()
        .unwrap()
        .push(second["fingerprints"][0].clone());
    let result = a.score(&[])?;
    assert_eq!(
        result["production_summary"],
        json!({
            "boards": 1,
            "findings": 3,
            "unreviewed": 0,
            "tp": 1,
            "fp": 1,
            "tn": 0,
            "fn": 0,
        })
    );
    assert_eq!(result["production"]["error"]["tp"], 1);
    for d in a.reports.get_mut("host").unwrap()["diagnostics"]
        .as_array_mut()
        .unwrap()
    {
        d["severity"] = json!("info");
    }
    assert_eq!(
        a.score(&[])?["production_summary"],
        json!({
            "boards": 1,
            "findings": 0,
            "unreviewed": 0,
            "tp": 0,
            "fp": 0,
            "tn": 1,
            "fn": 1,
        })
    );
    a.labels["cases"].as_array_mut().unwrap().push(second);
    assert!(a.score(&[]).is_err());
    a.labels["manifest_sha256"] = json!("stale");
    assert!(a.score(&[]).unwrap_err().to_string().contains("revision"));
    Ok(())
}

#[test]
fn seeds_never_mask_zero_recall() -> Result<()> {
    let mut a = Audit::new();
    a.label(1, "real_issue", "warning");
    a.reports.insert("host".into(), json!({"diagnostics": []}));
    let mut seeds: Vec<_> = (2..5)
        .map(|i| {
            json!({
                "rule": "DFM-001",
                "repository": "host",
                "feature": i.to_string(),
                "kind": "seeded_real_board",
                "detected": true,
                "hits": ["fp"],
            })
        })
        .collect();
    let result = a.score(&seeds)?;
    assert_eq!(result["rules"]["DFM-001"]["fn"], 1);
    assert!(
        result["blockers"]
            .to_string()
            .contains("DFM-001 recall below threshold")
    );
    assert!(result["blockers"].to_string().contains("0/25"));
    assert!(result["production"]["warning"]["false_fraction"].is_null());
    seeds.push(seeds[0].clone());
    assert!(a.score(&seeds).is_err());
    Ok(())
}

#[test]
fn production_thresholds_are_strict() -> Result<()> {
    let mut a = Audit::new();
    a.production();
    for i in 0..40 {
        a.label(
            i,
            if matches!(i, 0 | 20..=22) {
                "clean"
            } else {
                "real_issue"
            },
            if i < 20 { "error" } else { "warning" },
        );
    }
    assert_eq!(
        a.score(&[])?["blockers"]
            .to_string()
            .matches("false-positive")
            .count(),
        2
    );
    a.label(40, "real_issue", "error");
    a.label(41, "real_issue", "warning");
    assert!(
        !a.score(&[])?["blockers"]
            .to_string()
            .contains("false-positive")
    );
    a.labels["cases"].as_array_mut().unwrap().pop();
    assert!(
        a.score(&[])?["blockers"]
            .to_string()
            .contains("1 unreviewed production findings")
    );
    Ok(())
}

#[test]
fn recall_depends_on_confidence() -> Result<()> {
    let mut a = Audit::new();
    for i in 0..7 {
        a.label(i, "real_issue", "warning");
    }
    a.reports.get_mut("host").unwrap()["diagnostics"]
        .as_array_mut()
        .unwrap()
        .pop();
    let message = "DFM-001 recall below threshold";
    assert!(a.score(&[])?["blockers"].to_string().contains(message));
    for r in &mut a.catalog {
        r["confidence"] = json!("medium");
    }
    assert!(!a.score(&[])?["blockers"].to_string().contains(message));
    Ok(())
}

#[test]
fn independent_source_measurements() -> Result<()> {
    let id = "12345678-1234-1234-1234-123456789012";
    let source = format!("\t(segment\n\t\t(width 0.126999)\n\t\t(uuid \"{id}\")\n\t)\n");
    let mut report = json!({"project": {"fab_profiles":["jlcpcb-2l-1oz"]}, "diagnostics": []});
    assert_eq!(width_audit(&source, &report)?.unwrap()["fn"], json!([id]));
    report["project"]["fab_profiles"][0] = json!("jlcpcb-4l-1oz");
    assert_eq!(width_audit(&source, &report)?.unwrap()["fn"], json!([]));
    let mut lines = vec![
        "\t(gr_text \"X\"",
        "\t\t(layer \"F.SilkS\")",
        "\t\t(size 0.8 1)",
        "\t)",
    ];
    let d = json!({
        "subtype": "text_height",
        "metrics": {"layer":"F.SilkS","measured_mm":0.8,"limit_mm":1},
    });
    assert!(silk(&lines, 1, &d));
    lines[2] = "\t\t(size 1 0.8)";
    assert!(!silk(&lines, 1, &d));
    lines[2] = "\t\t(size 0.8 1)";
    lines.insert(2, "\t\t(hide yes)");
    assert!(!silk(&lines, 1, &d));
    Ok(())
}

#[test]
fn frozen_production_evidence_is_bound_to_each_board() -> Result<()> {
    let (rows, _) = pins::manifest(Path::new(MANIFEST), true)?;
    let path = Path::new(MANIFEST).with_file_name("labels.json");
    let labels = evidence(&path, &rows)?;
    assert_eq!(object(&labels["production"])?.len(), 25);
    for repo in object(&labels["production"])?.keys() {
        assert!(
            array(&labels["cases"])?
                .iter()
                .any(|c| c["repository"] == *repo)
        );
    }
    let tmp = tempfile::tempdir()?;
    let mut raw: Value = load(&path)?;
    let target = tmp.path().join("labels.json");
    let review = tmp.path().join("review_cohort.json");
    let mut cohort: Value = load(path.with_file_name("review_cohort.json"))?;
    write(&review, pretty(&cohort)?)?;
    let repo = object(&raw["production"])?.keys().next().unwrap().clone();
    for key in [
        "revision",
        "entry",
        "sha256",
        "readme_sha256",
        "readme_line",
    ] {
        let old = raw["production"][&repo][key].take();
        write(&target, pretty(&raw)?)?;
        assert!(evidence(&target, &rows).is_err());
        raw["production"][&repo][key] = old;
    }
    write(&target, pretty(&raw)?)?;
    let first = cohort["boards"][&repo]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap();
    *first = json!({"locator": "invalid"});
    write(&review, pretty(&cohort)?)?;
    assert!(evidence(&target, &rows).is_err());
    cohort["boards"].as_object_mut().unwrap().remove(&repo);
    write(&review, pretty(&cohort)?)?;
    assert!(evidence(&target, &rows).is_err());
    Ok(())
}
