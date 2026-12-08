//! Capture optional git commit short SHA for `boardproof --version`.
use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let text = value.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn watch_git_path(name: &str) {
    if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", name]) {
        // A packed branch may acquire a loose ref on the next commit.
        if let Some(existing) = Path::new(&path).ancestors().find(|p| p.exists()) {
            println!("cargo:rerun-if-changed={}", existing.display());
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=BOARDPROOF_GIT_SHA");
    println!("cargo:rerun-if-changed=build.rs");
    let sha = std::env::var("BOARDPROOF_GIT_SHA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let sha = git(&["rev-parse", "--short=7", "HEAD"])?;
            watch_git_path("HEAD");
            if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
                watch_git_path(&branch);
                if let Some(packed) = git(&[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-path",
                    "packed-refs",
                ]) {
                    if Path::new(&packed).is_file() {
                        println!("cargo:rerun-if-changed={packed}");
                    }
                }
            }
            Some(sha)
        })
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=BOARDPROOF_GIT_SHA={sha}");
}
