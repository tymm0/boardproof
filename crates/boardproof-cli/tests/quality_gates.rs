//! Phase-level quality gates:
//! - 33-rule catalog, CLI (`list-rules` / `explain`), fixture, and waiver completeness
//! - `boardproof schema` JSON Schema Draft 2020-12 structural validity
//! - Public repository hygiene (no tracked local-only docs or references)

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn boardproof_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_boardproof"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn all_33_core_rules_have_catalog_cli_fixture_and_waiver_coverage() {
    let core_rules: BTreeSet<String> = (1..=4)
        .map(|n| format!("RP-{n:03}"))
        .chain((1..=12).map(|n| format!("DFM-{n:03}")))
        .chain((1..=5).map(|n| format!("THM-{n:03}")))
        .chain((1..=12).map(|n| format!("EE-{n:03}")))
        .collect();
    assert_eq!(core_rules.len(), 33);

    let mut expected_catalog = core_rules.clone();
    expected_catalog.extend([
        "DFM-PROFILE".to_owned(),
        "WAIVER-EXPIRED".to_owned(),
        "WAIVER-UNUSED".to_owned(),
    ]);

    // 1. In-process catalog completeness (33 core rules + 3 meta rules) and explain prose quality.
    let catalog = boardproof_rules::all_rule_catalog();
    let catalog_ids: BTreeSet<String> = catalog.iter().map(|r| r.id.to_owned()).collect();
    assert_eq!(catalog_ids, expected_catalog);

    for entry in catalog {
        assert!(
            entry.summary.trim().len() >= 10 && entry.summary.len() < 100,
            "{}: summary length out of bounds: {:?}",
            entry.id,
            entry.summary
        );
        assert!(
            entry.rationale.trim().len() >= 30,
            "{}: rationale too short",
            entry.id
        );
        assert!(
            entry.detection.trim().len() >= 30,
            "{}: detection too short",
            entry.id
        );
        assert_ne!(
            entry.rationale.trim(),
            entry.detection.trim(),
            "{}: rationale and detection must not be identical",
            entry.id
        );
        assert!(
            entry.thresholds_and_equations.trim().len() >= 20,
            "{}: thresholds_and_equations too short",
            entry.id
        );
        assert!(
            entry.remediation.trim().len() >= 20,
            "{}: remediation too short",
            entry.id
        );
        assert!(
            !entry.config_example.trim().is_empty(),
            "{}: config_example must be non-empty",
            entry.id
        );

        let snippet = format!("schema_version = 1\n\n{}\n", entry.config_example);
        boardproof_config::load_config_from_str(entry.id, &snippet).unwrap_or_else(|err| {
            panic!(
                "{}: config_example failed boardproof.toml validation: {err}\n---\n{snippet}",
                entry.id
            )
        });
    }

    // 2. CLI `list-rules --json` and `explain <RULE_ID>` completeness.
    let list_out = boardproof_bin()
        .args(["list-rules", "--json"])
        .output()
        .expect("run list-rules");
    assert_eq!(list_out.status.code(), Some(0));
    let listed: Vec<Value> = serde_json::from_slice(&list_out.stdout).expect("parse list-rules");
    let listed_ids: BTreeSet<String> = listed
        .iter()
        .map(|r| r["id"].as_str().expect("id").to_owned())
        .collect();
    assert_eq!(listed_ids, expected_catalog);

    for rule_id in &expected_catalog {
        let explain = boardproof_bin()
            .args(["explain", rule_id])
            .output()
            .expect("run explain");
        assert_eq!(
            explain.status.code(),
            Some(0),
            "boardproof explain {rule_id} failed"
        );
        let text = String::from_utf8(explain.stdout).expect("utf-8 explain");
        for heading in [
            rule_id.as_str(),
            "Engineering Rationale",
            "Detection Algorithm",
            "Thresholds & Equations",
            "Remediation",
            "Configuration Example (boardproof.toml)",
        ] {
            assert!(
                text.contains(heading),
                "explain output for {rule_id} missing section `{heading}`"
            );
        }
    }

    // 3. Dedicated snapshot + waiver coverage across all 33 core rules.
    let snapshots_dir = repo_root().join("crates/boardproof-cli/tests/snapshots");
    let mut snapshot_corpus = String::new();
    for entry in fs::read_dir(&snapshots_dir).expect("read snapshots dir") {
        let path = entry.expect("snapshot entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("snap") {
            snapshot_corpus.push_str(&fs::read_to_string(&path).expect("read snap"));
            snapshot_corpus.push('\n');
        }
    }

    let mut waiver_corpus = String::new();
    for rel in [
        "tests/fixtures/dfm/waived.toml",
        "tests/fixtures/thm/waivers.toml",
        "tests/fixtures/ee/waivers.toml",
        "tests/fixtures/waivers/nearby_clearance_no_collision/boardproof.toml",
        "tests/fixtures/waivers/pair_inline/board.kicad_pcb",
        "tests/fixtures/waivers/variant_scoped_waiver/boardproof.toml",
        "crates/boardproof-cli/tests/phase5.rs",
    ] {
        waiver_corpus.push_str(&fs::read_to_string(repo_root().join(rel)).expect(rel));
        waiver_corpus.push('\n');
    }

    for rule_id in &core_rules {
        let slug = rule_id.to_ascii_lowercase().replace('-', "");
        let slug_prefix = format!("{slug}_");
        assert!(
            snapshot_corpus.contains(rule_id.as_str()) || snapshot_corpus.contains(&slug_prefix),
            "missing snapshot coverage for {rule_id}"
        );
        assert!(
            waiver_corpus.contains(rule_id.as_str()),
            "missing waiver coverage for {rule_id}"
        );
    }
}

#[test]
fn cli_schema_emits_valid_json_schema_2020_12() {
    let out = boardproof_bin().arg("schema").output().expect("run schema");
    assert_eq!(out.status.code(), Some(0));
    let schema: Value = serde_json::from_slice(&out.stdout).expect("valid JSON schema");
    let draft = schema["$schema"].as_str().expect("$schema field");
    assert!(
        draft.contains("2020-12"),
        "expected JSON Schema Draft 2020-12, got {draft}"
    );
    let props = schema["properties"].as_object().expect("root properties");
    for section in [
        "schema_version",
        "project",
        "dfm",
        "thermal",
        "return_path",
        "nets",
        "net_classes",
        "components",
        "rules",
        "waivers",
    ] {
        assert!(
            props.contains_key(section),
            "boardproof schema missing top-level section `{section}`"
        );
    }
}

fn references_local_docs(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || "(`\"'<[=".contains(c))
        .any(|word| {
            let path = word.trim_start_matches(['.', '/', '\\']);
            path.starts_with("docs/") || path.starts_with("docs\\")
        })
}

#[test]
fn local_document_links_include_parent_relative_paths() {
    for link in [
        "docs/plan.md",
        "[plan](../../docs/plan.md)",
        r"..\docs\plan.md",
    ] {
        assert!(references_local_docs(link));
    }
    assert!(!references_local_docs("https://example.com/docs/reference"));
}

#[test]
fn public_repository_hygiene_blocks_local_docs_and_references() {
    let root = repo_root();
    if !root.join(".git").exists() {
        return;
    }
    let out = Command::new("git")
        .current_dir(&root)
        .args(["ls-files", "-z"])
        .output()
        .expect("run git ls-files");
    assert!(out.status.success(), "git ls-files failed");

    let forbidden_paths = ["CONCEPT.md", "AGENTS.md", "docs/"];
    let forbidden_refs = [
        "CONCEPT.md",
        "AGENTS.md",
        "PAID_FEATURES",
        "Commercial Edition",
        "Pro Edition",
        "Enterprise Edition",
    ];
    let self_allowlist = [
        "crates/boardproof-cli/tests/quality_gates.rs",
        "plugins/kicad-ipc/tests/test_manifests_and_assets.py",
        "scripts/release/check_public_hygiene.py",
        "scripts/release/package_pcm.py",
        "scripts/release/test_release_tools.py",
    ];

    for raw in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let rel = String::from_utf8_lossy(raw);
        for prefix in forbidden_paths {
            assert!(
                rel != prefix && !rel.starts_with(prefix),
                "local-only path must never be tracked in git: {rel}"
            );
        }
        if self_allowlist.contains(&rel.as_ref()) {
            continue;
        }
        let check_file = matches!(
            rel.as_ref(),
            "README.md" | "CHANGELOG.md" | "CONTRIBUTING.md"
        ) || rel.starts_with("guides/")
            || rel.starts_with("action/")
            || rel.starts_with("plugins/")
            || rel.starts_with("scripts/")
            || rel.starts_with(".github/")
            || (rel.starts_with("crates/") && rel.ends_with(".rs"))
            || rel == "tests/corpus/smoke/README.md";
        if check_file && !rel.ends_with(".png") {
            let text = fs::read_to_string(root.join(rel.as_ref())).expect("read tracked file");
            assert!(
                !references_local_docs(&text),
                "local documentation link in {rel}"
            );
            for needle in forbidden_refs {
                assert!(
                    !text.contains(needle),
                    "tracked public file {rel} references forbidden token `{needle}`"
                );
            }
        }
    }
}

#[test]
fn corpus_reviews_pin_permissive_hardware_grants() {
    let path = repo_root().join("tests/corpus/license-review.json");
    let raw = fs::read_to_string(path).expect("read license reviews");
    let reviews: Value = serde_json::from_str(&raw).expect("parse reviews");
    let rows = reviews["projects"].as_array().expect("project reviews");
    assert!(rows.len() >= 150);

    const PERMISSIVE_SPDX: &[&str] = &[
        "MIT",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "ISC",
        "CC0-1.0",
        "CERN-OHL-P-2.0",
    ];

    for row in rows {
        let repo = row["repository"].as_str().expect("repository");
        let rev = row["revision"].as_str().expect("revision");
        let license = row["hardware_license"].as_str().expect("hardware SPDX");
        let grant = row["grant"].as_str().expect("hardware grant");
        assert_eq!(
            row["files"][grant].as_str().expect("grant digest").len(),
            64
        );
        assert!(
            PERMISSIVE_SPDX.contains(&license),
            "corpus entry {repo} uses non-permissive or unapproved license `{license}`"
        );
        assert!(
            rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()),
            "corpus entry {repo} must pin a full 40-char commit SHA, got `{rev}`"
        );
    }
}
