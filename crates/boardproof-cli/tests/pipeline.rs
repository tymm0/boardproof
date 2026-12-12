//! Prove that the in-process editor facade and the CLI use identical saved inputs.

use std::{fs, path::Path, process::Command};

use boardproof_cli::pipeline::{CheckError, CheckRequest, verify};
use boardproof_config::{Fab, Silkscreen};
use boardproof_report::render_json;

#[test]
fn editor_matches_cli_including_schematics_fab_selection_and_report_bytes() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/smoke/plant133");
    let project = tempfile::Builder::new()
        .prefix("Saved project ")
        .tempdir()
        .unwrap();
    let files = [
        "Plant1337.kicad_pcb",
        "Plant1337.kicad_pro",
        "Plant1337.kicad_sch",
        "cl33mos.kicad_sch",
    ];
    for file in files {
        fs::copy(source.join(file), project.path().join(file)).unwrap();
    }
    let board = project.path().join(files[0]);
    fs::write(
        project.path().join("boardproof.toml"),
        "[project]\nentry='other.kicad_pcb'\n[dfm]\nfab='jlcpcb'\n",
    )
    .unwrap();
    let html = project.path().join("report.html");
    for (fab, silkscreen, expected) in [
        (None, None, 369),
        (Some(Fab::Jlcpcb), Some(Silkscreen::HighPrecision), 61),
    ] {
        let editor = verify(CheckRequest {
            board: board.clone(),
            fab,
            fab_profile: None,
            silkscreen,
        })
        .unwrap();
        assert_eq!(editor.report.project.fab_profiles, ["jlcpcb-4l-1oz"]);
        assert!(editor.warnings.is_empty());
        assert_eq!(editor.report.diagnostics.len(), expected);
        assert_eq!(
            editor
                .report
                .diagnostics
                .iter()
                .filter(|d| d.rule_id == "EE-004")
                .count(),
            2
        );
        let mut cli = Command::new(env!("CARGO_BIN_EXE_boardproof"));
        cli.arg("check")
            .arg(&board)
            .args(["--format", "json", "--html-out"])
            .arg(&html);
        if let Some(process) = silkscreen {
            cli.args(["--fab", "jlcpcb", "--silkscreen", process.as_str()]);
        }
        let result = cli.output().unwrap();
        assert_eq!(result.status.code(), Some(1), "{:?}", result.stderr);
        assert!(result.stdout == render_json(&editor.report).unwrap().as_bytes());
        assert!(fs::read(&html).unwrap() == editor.html.as_bytes());
    }
    for file in files {
        assert!(
            fs::read(source.join(file)).unwrap() == fs::read(project.path().join(file)).unwrap()
        );
    }
}

#[test]
fn editor_preserves_the_clis_best_effort_warnings_for_older_saved_designs() {
    let project = tempfile::tempdir().unwrap();
    let board = project.path().join("older.kicad_pcb");
    fs::write(
        &board,
        r#"(kicad_pcb (version 20221018) (layers (0 "F.Cu" signal) (31 "B.Cu" signal)))"#,
    )
    .unwrap();
    let result = verify(CheckRequest {
        board: board.clone(),
        fab: None,
        fab_profile: None,
        silkscreen: None,
    })
    .unwrap();
    let cli = Command::new(env!("CARGO_BIN_EXE_boardproof"))
        .arg("check")
        .arg(board)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert_eq!(result.warnings.len(), 1);
    assert!(result.warnings[0].contains("KiCad 7 file format (best effort)"));
    assert_eq!(
        String::from_utf8(cli.stderr).unwrap().trim(),
        format!("warning: {}", result.warnings[0])
    );
}

#[test]
fn editor_returns_typed_usage_and_input_errors() {
    let project = tempfile::tempdir().unwrap();
    let mut request = CheckRequest {
        board: project.path().join("missing.kicad_pcb"),
        fab: Some(Fab::Jlcpcb),
        fab_profile: Some("jlcpcb-4l-1oz".into()),
        silkscreen: None,
    };
    assert!(matches!(
        verify(request.clone()),
        Err(CheckError::ConflictingFab)
    ));
    request.fab = None;
    assert!(matches!(
        verify(request.clone()),
        Err(CheckError::Design(_))
    ));
    fs::write(project.path().join("boardproof.toml"), "not a toml file").unwrap();
    assert!(matches!(verify(request), Err(CheckError::Config(_))));
}
