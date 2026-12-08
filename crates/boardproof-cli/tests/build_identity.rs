use std::{fs, path::Path, process::Command};

fn fixture_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    // A Git hook or IDE may have exported the caller's worktree or index.
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    cmd
}

fn git(dir: &Path, args: &[&str]) -> String {
    let result = fixture_command("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=hooks-disabled",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().into()
}

#[test]
fn build_identity_tracks_refs_in_normal_and_linked_worktrees() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    let package = root.join("crates/probe");
    fs::create_dir_all(package.join("src")).unwrap();
    fs::write(
        package.join("Cargo.toml"),
        "[package]\nname='identity-probe'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(
        package.join("src/main.rs"),
        "fn main(){println!(\"{}\",env!(\"BOARDPROOF_GIT_SHA\"));}",
    )
    .unwrap();
    fs::write(package.join("build.rs"), include_str!("../build.rs")).unwrap();
    let version = |dir: &Path, over: Option<&str>| {
        let mut cmd = fixture_command(env!("CARGO"));
        cmd.env("GIT_CEILING_DIRECTORIES", tmp.path());
        cmd.current_dir(dir.join("crates/probe"))
            .args(["run", "--offline", "--quiet", "--", "--version"])
            .env("CARGO_TARGET_DIR", tmp.path().join("build"))
            .env_remove("BOARDPROOF_GIT_SHA");
        if let Some(value) = over {
            cmd.env("BOARDPROOF_GIT_SHA", value);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    assert_eq!(version(&root, None), "unknown");
    assert_eq!(version(&root, Some("override")), "override");
    git(&root, &["init", "-b", "main"]);
    git(
        &root,
        &[
            "add",
            "crates/probe/Cargo.toml",
            "crates/probe/src/main.rs",
            "crates/probe/build.rs",
        ],
    );
    git(&root, &["commit", "-m", "initial"]);
    let head = |dir: &Path| git(dir, &["rev-parse", "--short=7", "HEAD"]);
    assert_eq!(version(&root, None), head(&root));
    git(&root, &["commit", "--allow-empty", "-m", "advance"]);
    assert_eq!(version(&root, None), head(&root));
    let linked = tmp.path().join("linked");
    git(
        &root,
        &["worktree", "add", "-b", "topic", linked.to_str().unwrap()],
    );
    assert_eq!(version(&linked, None), head(&linked));
    git(&linked, &["pack-refs", "--all"]);
    assert_eq!(version(&linked, None), head(&linked));
    git(&linked, &["commit", "--allow-empty", "-m", "linked"]);
    assert_eq!(version(&linked, None), head(&linked));
    git(&linked, &["checkout", "--detach", "HEAD^"]);
    assert_eq!(version(&linked, None), head(&linked));
    git(&linked, &["checkout", "--detach", "main^"]);
    assert_eq!(version(&linked, None), head(&linked));
}
