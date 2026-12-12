use crate::util::output;
use anyhow::{Result, ensure};
use regex::Regex;
use std::{fs, path::Path, process::Command};

fn private(path: &str) -> bool {
    matches!(path, "CONCEPT.md" | "AGENTS.md") || path.starts_with("docs/")
}

fn allowed(path: &str, text: &str, re: &Regex) -> bool {
    if matches!(
        path,
        ".gitignore" | "crates/boardproof-cli/tests/quality_gates.rs" | "xtask/src/hygiene.rs"
    ) {
        return true;
    }
    !re.is_match(text)
        && ![
            "CONCEPT.md",
            "AGENTS.md",
            "PAID_FEATURES",
            "Commercial Edition",
            "Pro Edition",
            "Enterprise Edition",
        ]
        .iter()
        .any(|needle| text.contains(needle))
}

fn local_links() -> Regex {
    Regex::new(r#"(?m)(?:^|[\s(`"'<\[=])[./\\]*docs[/\\]"#).unwrap()
}

pub fn check() -> Result<()> {
    let listing = output(Command::new("git").args(["ls-files", "-z"]))?;
    for name in ["LICENSE", "NOTICE"] {
        ensure!(
            listing.split('\0').any(|p| p == name) && Path::new(name).is_file(),
            "missing tracked {name}"
        );
    }
    let license = fs::read_to_string("LICENSE")?;
    ensure!(
        license.contains("Apache License") && license.contains("Version 2.0"),
        "incorrect license"
    );
    let re = local_links();
    for path in listing.split_terminator('\0') {
        ensure!(!private(path), "private path tracked: {path}");
        let file = Path::new(path);
        if !file.is_file()
            || path.starts_with("tests/corpus/smoke/") && !path.ends_with("README.md")
            || matches!(
                file.extension().and_then(|s| s.to_str()),
                Some(
                    "png" | "jpg" | "jpeg" | "gif" | "ico" | "pdf" | "zip" | "gz" | "wasm" | "exe"
                )
            )
        {
            continue;
        }
        if let Ok(text) = String::from_utf8(fs::read(file)?) {
            ensure!(allowed(path, &text, &re), "private reference in {path}");
        }
    }
    Ok(())
}

#[test]
fn private_references_are_rejected() {
    let re = local_links();
    for s in [
        "CONCEPT.md",
        "AGENTS.md",
        "../docs/plan",
        "[x](./docs/a)",
        r"..\docs\a",
        "Pro Edition",
    ] {
        assert!(!allowed("README.md", s, &re));
    }
    assert!(allowed("README.md", "https://example.org/docs/help", &re));
    assert!(private("docs/hidden"));
}
