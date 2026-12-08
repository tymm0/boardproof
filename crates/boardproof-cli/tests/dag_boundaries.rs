//! Architectural invariant test verifying the strict workspace crate dependency DAG.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

#[test]
fn workspace_crate_dependency_dag_matches_architecture() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse cargo metadata json");

    let pure_allowlists: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("boardproof-sexpr", &["thiserror"][..]),
        (
            "boardproof-ir",
            &["i_overlay", "libm", "petgraph", "rstar", "serde"][..],
        ),
        (
            "boardproof-rules",
            &[
                "boardproof-config",
                "boardproof-ir",
                "libm",
                "petgraph",
                "rayon",
                "rstar",
                "serde",
                "sha2",
            ][..],
        ),
    ]);
    let mut normal_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for pkg in meta["packages"].as_array().expect("packages array") {
        let name = pkg["name"].as_str().expect("package name").to_owned();
        let mut deps = BTreeSet::new();
        for dep in pkg["dependencies"].as_array().expect("dependencies array") {
            let dependency = dep["name"].as_str().expect("dependency package name");
            match dep["kind"].as_str() {
                None => {
                    if let Some(allowed) = pure_allowlists.get(name.as_str()) {
                        assert!(
                            allowed.contains(&dependency),
                            "{name} has unapproved dependency {dependency}"
                        );
                    }
                    deps.insert(dependency.to_owned());
                }
                Some("build") => assert!(
                    !pure_allowlists.contains_key(name.as_str()),
                    "{name} has unapproved build dependency {dependency}"
                ),
                Some("dev") => {}
                Some(kind) => panic!("unexpected dependency kind {kind} on {name}"),
            }
        }
        normal_deps.insert(name, deps);
    }

    // 1. All 7 workspace crates exist.
    let expected_crates = [
        "boardproof-sexpr",
        "boardproof-ir",
        "boardproof-kicad",
        "boardproof-config",
        "boardproof-rules",
        "boardproof-report",
        "boardproof-cli",
    ];
    for krate in expected_crates {
        assert!(
            normal_deps.contains_key(krate),
            "missing workspace crate: {krate}"
        );
    }

    // 2. Strict internal workspace DAG edges.
    let expected_internal: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("boardproof-sexpr", &[][..]),
        ("boardproof-ir", &[][..]),
        (
            "boardproof-kicad",
            &["boardproof-ir", "boardproof-sexpr"][..],
        ),
        ("boardproof-config", &[][..]),
        (
            "boardproof-rules",
            &["boardproof-config", "boardproof-ir"][..],
        ),
        (
            "boardproof-report",
            &["boardproof-ir", "boardproof-rules"][..],
        ),
        (
            "boardproof-cli",
            &[
                "boardproof-config",
                "boardproof-kicad",
                "boardproof-report",
                "boardproof-rules",
            ][..],
        ),
    ]);

    for (krate, expected) in expected_internal {
        let actual_internal: BTreeSet<&str> = normal_deps[krate]
            .iter()
            .map(String::as_str)
            .filter(|d| d.starts_with("boardproof-"))
            .collect();
        let expected_set: BTreeSet<&str> = expected.iter().copied().collect();
        assert_eq!(
            actual_internal, expected_set,
            "crate {krate} internal DAG mismatch"
        );
    }
}
