//! Release-only acceptance against a disposable editor on a hosted runner.
//! Nothing in this module is compiled into the distributed executable.
use super::{Editor, transport};
use boardproof_cli::pipeline::{CheckRequest, verify};
use std::{env, fs, path::PathBuf, process::Command, thread::sleep, time::Duration};

#[test]
#[ignore = "requires a disposable hosted runner with a live PCB Editor"]
fn packaged_editor() {
    assert_eq!(env::var("RUNNER_ENVIRONMENT").unwrap(), "github-hosted");
    assert_eq!(env::var("RUNNER_OS").unwrap(), "macOS");
    let project = PathBuf::from(env::var_os("RUNNER_TEMP").unwrap()).join("project");
    let board = project.join("Plant1337.kicad_pcb").canonicalize().unwrap();
    let original = fs::read(&board).unwrap();
    let uri = "ipc:///tmp/kicad/api.sock";
    let (mut editor, token, snapshot) = (0..40)
        .find_map(|_| {
            sleep(Duration::from_secs(2));
            let token = transport::launch_token(uri).ok()?;
            let mut editor = Editor::open(uri, token.clone(), Duration::from_secs(5)).ok()?;
            let snapshot = editor.snapshot().ok()?;
            Some((editor, token, snapshot))
        })
        .expect("PCB Editor did not expose the saved board");
    assert_eq!(snapshot.path, board);
    assert_eq!(snapshot.version, env::var("KVER").unwrap());
    println!(
        "Connected to KiCad {}, saved-file prompt required: {}",
        snapshot.version, snapshot.dirty
    );

    // Launch the signed, extracted executable with the same environment as a toolbar action.
    let mut app = Command::new(env::var_os("PLUGIN_BINARY").unwrap())
        .env("KICAD_API_TOKEN", token)
        .env("KICAD_API_SOCKET", uri)
        .spawn()
        .unwrap();
    let visible = Command::new("swift")
        .arg("scripts/release/macos/window.swift")
        .arg(app.id().to_string())
        .status()
        .unwrap();
    let running = app.try_wait().unwrap().is_none();
    if running {
        app.kill().unwrap();
        app.wait().unwrap();
    }
    assert!(
        running && visible.success(),
        "packaged window failed to open"
    );

    // Exercise saved-file verification and selection readback without saving edits.
    let result = verify(CheckRequest {
        board: board.clone(),
        fab: Some(boardproof_config::Fab::Jlcpcb),
        fab_profile: None,
        silkscreen: Some(boardproof_config::Silkscreen::Standard),
    })
    .unwrap();
    let diagnostics = &result.report.diagnostics;
    assert_eq!(diagnostics.len(), 367);
    assert!(result.html.contains("Plant1337"));
    let track = diagnostics
        .iter()
        .find(|d| d.nets.iter().any(|r| r == "SDA1") && !d.kicad_uuids.is_empty())
        .expect("fixture track");
    let footprint = diagnostics
        .iter()
        .find(|d| d.refs.iter().any(|r| r == "R_cc2") && d.kicad_uuids.is_empty())
        .expect("fixture footprint");
    for item in [track, footprint] {
        let status = editor.highlight(&board, item).unwrap();
        println!("{} findings, {}: {status}", diagnostics.len(), item.rule_id);
        assert!(status.starts_with("Selected "), "{status}");
    }
    assert_eq!(editor.active_path().unwrap(), board);
    assert!(fs::read(board).unwrap() == original, "board modified");
}
