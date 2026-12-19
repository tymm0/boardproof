//! All IPC, file I/O and verification run serially off the window thread.
use crate::{
    Command, Event, Options, VerifyFn,
    ipc::{Editor, Snapshot},
};
use boardproof_cli::pipeline::{self, CheckRequest};
use boardproof_rules::Diagnostic;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, Sender, TryRecvError},
    },
};
use tempfile::TempDir;

#[derive(Debug, PartialEq)]
struct Board {
    path: PathBuf,
    digest: [u8; 32],
}

impl From<Snapshot> for Board {
    fn from(snapshot: Snapshot) -> Self {
        Self {
            path: snapshot.path,
            digest: snapshot.digest,
        }
    }
}

impl Board {
    fn read(path: PathBuf) -> Result<Self, String> {
        let mut file =
            fs::File::open(&path).map_err(|e| format!("Cannot open saved board: {e}"))?;
        let mut hasher = Sha256::new();
        std::io::copy(&mut file, &mut hasher)
            .map_err(|e| format!("Cannot read saved board: {e}"))?;
        Ok(Self {
            path,
            digest: hasher.finalize().into(),
        })
    }

    fn ensure_current(&self, active: PathBuf) -> Result<(), String> {
        if self.path != active || *self != Self::read(active)? {
            return Err("The active board or saved file changed. Run a new check.".into());
        }
        Ok(())
    }
}

struct Results {
    board: Board,
    items: Vec<Diagnostic>,
    html: String,
    folder: Option<TempDir>,
}

impl Results {
    fn report_path(&mut self) -> std::io::Result<PathBuf> {
        if let Some(dir) = &self.folder {
            return Ok(dir.path().join("report.html"));
        }
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        builder.permissions(fs::Permissions::from_mode(0o700));
        let dir = builder.prefix("boardproof-kicad-").tempdir()?;
        let path = dir.path().join("report.html");
        let mut file = fs::File::options();
        #[cfg(unix)]
        file.mode(0o600);
        file.create_new(true)
            .write(true)
            .open(&path)?
            .write_all(self.html.as_bytes())?;
        self.folder = Some(dir);
        Ok(path)
    }

    fn open(&mut self) -> std::io::Result<()> {
        let path = self.report_path()?;
        let mut failure = std::io::Error::other("No local browser handler found");
        for mut cmd in open::commands(path) {
            cmd.env_remove("KICAD_API_SOCKET")
                .env_remove("KICAD_API_TOKEN");
            match cmd.spawn() {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                Err(e) => failure = e,
            }
        }
        Err(failure)
    }
}

enum Pending {
    Choice(Board),
    DiskOnly(Board),
}

struct Session {
    editor: Option<Editor>,
    queued: std::collections::VecDeque<Command>,
    options: Options,
    pending: Option<Pending>,
    results: Option<Results>,
    verify_fn: VerifyFn,
}

impl Default for Session {
    fn default() -> Self {
        Self::with_verify(Arc::new(pipeline::verify))
    }
}

impl Session {
    fn with_verify(verify_fn: VerifyFn) -> Self {
        Self {
            editor: None,
            queued: std::collections::VecDeque::new(),
            options: Options::default(),
            pending: None,
            results: None,
            verify_fn,
        }
    }
}

const CANCELLED: &str = "Check cancelled.";
const MISSING: &str = "Run a new check before using this action.";

impl Session {
    // Cancellation is cooperative. Preserve any queued actions in order instead
    // of interpreting a second click as permission to discard a result.
    fn cancelled(&mut self, rx: &Receiver<Command>) -> bool {
        loop {
            match rx.try_recv() {
                Ok(Command::Cancel) | Err(TryRecvError::Disconnected) => return true,
                Ok(command) => self.queued.push_back(command),
                Err(TryRecvError::Empty) => return false,
            }
        }
    }

    fn editor(&mut self) -> Result<&mut Editor, String> {
        if self.editor.is_none() {
            self.editor = Some(Editor::connect()?);
        }
        self.editor.as_mut().ok_or_else(|| MISSING.into())
    }

    fn begin_check(&mut self, options: Options, reconnect: bool, tx: &Sender<Event>) {
        self.pending = None;
        self.options = options;
        if reconnect {
            self.editor = None;
            self.results = None;
            let _ = tx.send(Event::Reset("Reconnecting…".into()));
        }
    }

    fn handle(
        &mut self,
        command: Command,
        rx: &Receiver<Command>,
        tx: &Sender<Event>,
    ) -> Result<Event, String> {
        let send = |msg| {
            let _ = tx.send(Event::Busy(msg));
        };
        let reconnect = matches!(command, Command::Reconnect(_));
        match command {
            Command::Check(options) | Command::Reconnect(options) => {
                self.begin_check(options, reconnect, tx);
                send("Reading the active board…".into());
                let snapshot = self.editor()?.snapshot()?;
                let dirty = snapshot.dirty;
                let version = snapshot.version.clone();
                let board = Board::from(snapshot);
                if self.results.as_ref().is_some_and(|r| r.board != board) {
                    self.results = None;
                    let _ = tx.send(Event::Reset(
                        "The board changed. Previous findings cleared.".into(),
                    ));
                }
                if self.cancelled(rx) {
                    return Ok(Event::Status(CANCELLED.into()));
                }
                if dirty {
                    let path = board.path.clone();
                    self.pending = Some(Pending::Choice(board));
                    return Ok(Event::Prompt(path));
                }
                send(format!("Checking saved project with KiCad {version}…"));
                self.check(board, rx)
            }
            Command::Cancel => {
                self.pending = None;
                Ok(Event::Status(CANCELLED.into()))
            }
            Command::Disk | Command::Save => {
                let mut board = match self.pending.take().ok_or(MISSING)? {
                    Pending::Choice(board) => board,
                    Pending::DiskOnly(board) if matches!(command, Command::Disk) => board,
                    Pending::DiskOnly(_) => return Err(MISSING.into()),
                };
                send("Confirming the active board…".into());
                board.ensure_current(self.editor()?.active_path()?)?;
                if self.cancelled(rx) {
                    return Ok(Event::Status(CANCELLED.into()));
                }
                if matches!(command, Command::Save) {
                    self.results = None;
                    let _ = tx.send(Event::Reset(
                        "Asking KiCad to save and verifying the file…".into(),
                    ));
                    let snapshot = self.editor()?.save(&board.path)?;
                    if self.cancelled(rx) {
                        return Ok(Event::Status(CANCELLED.into()));
                    }
                    if snapshot.dirty {
                        let path = snapshot.path.clone();
                        self.pending = Some(Pending::DiskOnly(snapshot.into()));
                        return Ok(Event::SaveUnconfirmed(path));
                    }
                    board = snapshot.into();
                }
                send("Checking saved project…".into());
                self.check(board, rx)
            }
            Command::Highlight(_) | Command::OpenHtml => {
                let active = self.editor()?.active_path()?;
                let results = self.results.as_mut().ok_or(MISSING)?;
                results.board.ensure_current(active)?;
                if let Command::Highlight(index) = command {
                    let item = results.items.get(index).ok_or(MISSING)?;
                    self.editor
                        .as_mut()
                        .ok_or(MISSING)?
                        .highlight(&results.board.path, item)
                        .map(Event::Status)
                } else {
                    Ok(match results.open() {
                        Ok(()) => {
                            Event::Status("Requested the offline report in your browser.".into())
                        }
                        Err(e) => Event::Error(format!("Could not open the report: {e}")),
                    })
                }
            }
        }
    }

    fn check(&mut self, board: Board, rx: &Receiver<Command>) -> Result<Event, String> {
        let outcome = (self.verify_fn)(CheckRequest {
            board: board.path.clone(),
            fab: self.options.fab,
            fab_profile: self.options.fab_profile.clone(),
            silkscreen: self.options.silkscreen,
        });
        if self.cancelled(rx) {
            return Ok(Event::Status(CANCELLED.into()));
        }
        board.ensure_current(self.editor()?.active_path()?)?;
        if self.cancelled(rx) {
            return Ok(Event::Status(CANCELLED.into()));
        }
        let output = match outcome {
            Ok(result) => result,
            Err(e) => {
                self.results = None;
                return Ok(Event::VerificationFailed(format!(
                    "Verification failed: {e}"
                )));
            }
        };
        let report = Box::new(output.report);
        let items = report
            .diagnostics
            .iter()
            .chain(&report.waived_diagnostics)
            .cloned()
            .collect();
        self.results = Some(Results {
            board,
            items,
            html: output.html,
            folder: None,
        });
        Ok(Event::Results(report, output.warnings))
    }
}

#[allow(dead_code)]
pub fn run(rx: Receiver<Command>, tx: Sender<Event>) {
    run_with(rx, tx, Arc::new(pipeline::verify));
}

pub fn run_with(rx: Receiver<Command>, tx: Sender<Event>, verify_fn: VerifyFn) {
    let mut session = Session::with_verify(verify_fn);
    while let Some(command) = session.queued.pop_front().or_else(|| rx.recv().ok()) {
        let event = session.handle(command, &rx, &tx).unwrap_or_else(|message| {
            session.editor = None;
            session.pending = None;
            session.results = None;
            Event::Stale(message)
        });
        if tx.send(event).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::tests::with_unsaved_changes;
    use boardproof_config::{Fab, Silkscreen};
    use std::sync::mpsc::channel;

    #[test]
    fn board_identity_includes_both_path_and_saved_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board with spaces");
        let other = dir.path().join("other");
        fs::write(&path, b"saved").unwrap();
        fs::write(&other, b"saved").unwrap();
        let board = Board::read(path.clone()).unwrap();
        assert!(board.ensure_current(other).is_err());
        board.ensure_current(path.clone()).unwrap();
        fs::write(&path, b"other").unwrap();
        assert!(board.ensure_current(path).is_err());
    }

    #[test]
    fn local_report_is_private_reused_and_cleaned_up() {
        let mut result = Results {
            board: Board {
                path: PathBuf::from("unused"),
                digest: [0; 32],
            },
            items: vec![],
            html: "<html>offline</html>".into(),
            folder: None,
        };
        let path = result.report_path().unwrap();
        assert_eq!(path, result.report_path().unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), result.html);
        #[cfg(unix)]
        {
            let mode =
                |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(path.parent().unwrap()), 0o700);
            assert_eq!(mode(&path), 0o600);
        }
        drop(result);
        assert!(!path.parent().unwrap().exists());
    }

    #[test]
    fn unchanged_disk_after_save_needs_a_fresh_disk_choice() {
        with_unsaved_changes(|editor| {
            let (_tx, rx) = channel();
            let (events, _) = channel();
            let mut session = Session {
                editor: Some(editor),
                ..Default::default()
            };
            let Event::Prompt(path) = session
                .handle(Command::Check(Options::default()), &rx, &events)
                .unwrap()
            else {
                panic!("expected a prompt for unsaved edits");
            };
            assert!(matches!(
                session.handle(Command::Save, &rx, &events),
                Ok(Event::SaveUnconfirmed(p)) if p == path
            ));
            assert!(session.results.is_none());
            assert!(matches!(session.pending, Some(Pending::DiskOnly(_))));
            assert!(session.handle(Command::Save, &rx, &events).is_err());
        });
    }

    #[test]
    fn failed_recheck_invalidates_previous_results_but_keeps_editor() {
        with_unsaved_changes(|mut editor| {
            let board = Board::read(editor.active_path().unwrap()).unwrap();
            let mut session = Session {
                editor: Some(editor),
                results: Some(Results {
                    board,
                    items: Vec::new(),
                    html: "previous report".into(),
                    folder: None,
                }),
                ..Default::default()
            };
            let (_tx, rx) = channel();
            let (events, _) = channel();
            // Conflicting overrides make verification fail without changing the board.
            let invalid = Options {
                fab: Some(Fab::Jlcpcb),
                fab_profile: Some("jlcpcb-4l-1oz".into()),
                ..Default::default()
            };
            assert!(matches!(
                session.handle(Command::Check(invalid), &rx, &events),
                Ok(Event::Prompt(_))
            ));
            assert!(session.results.is_some());
            assert!(matches!(
                session.handle(Command::Disk, &rx, &events),
                Ok(Event::VerificationFailed(_))
            ));
            assert!(session.results.is_none());
            assert!(session.editor().unwrap().active_path().is_ok());
            assert!(session.handle(Command::OpenHtml, &rx, &events).is_err());
        });
    }

    #[test]
    fn reconnect_uses_current_settings_and_clears_pending_choice() {
        let (events, updates) = channel();
        let selected = Options {
            fab: Some(Fab::Jlcpcb),
            silkscreen: Some(Silkscreen::HighPrecision),
            ..Default::default()
        };
        let mut session = Session {
            pending: Some(Pending::Choice(Board {
                path: "previous".into(),
                digest: [0; 32],
            })),
            ..Default::default()
        };
        session.begin_check(selected.clone(), true, &events);
        assert_eq!(session.options, selected);
        assert!(session.pending.is_none());
        assert!(matches!(updates.try_recv(), Ok(Event::Reset(_))));
    }

    #[test]
    fn cancel_consumes_permission_and_close_discards_work() {
        let (tx, rx) = channel();
        let (events, _) = channel();
        let mut session = Session {
            pending: Some(Pending::Choice(Board {
                path: PathBuf::from("unused"),
                digest: [0; 32],
            })),
            ..Default::default()
        };
        assert!(matches!(
            session.handle(Command::Cancel, &rx, &events),
            Ok(Event::Status(_))
        ));
        for action in [Command::Save, Command::Disk] {
            assert!(session.handle(action, &rx, &events).is_err());
        }
        tx.send(Command::Reconnect(Options::default())).unwrap();
        assert!(!session.cancelled(&rx));
        assert!(matches!(
            session.queued.pop_front(),
            Some(Command::Reconnect(_))
        ));
        tx.send(Command::Cancel).unwrap();
        assert!(session.cancelled(&rx));
        drop(tx);
        assert!(session.cancelled(&rx));
    }

    #[test]
    fn custom_verify_callback_is_invoked_by_worker_session() {
        use boardproof_cli::pipeline::CheckResult;
        use boardproof_report::{
            EngineCoverage, FailThreshold, ProjectSummary, ReportBuildOptions, ToolInfo,
            build_report_v1_with_options,
        };
        use boardproof_rules::{Confidence, Location, Severity};
        use std::sync::atomic::{AtomicUsize, Ordering};

        with_unsaved_changes(|editor| {
            let calls = Arc::new(AtomicUsize::new(0));
            let calls_cb = Arc::clone(&calls);
            let verify_fn: VerifyFn = Arc::new(move |req| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                let mut project: ProjectSummary = serde_json::from_value(serde_json::json!({
                    "entry": req.board.to_string_lossy(),
                    "variant": "default",
                    "kicad_version_detected": "9",
                    "copper_layers": 2,
                    "fab_profiles": [],
                    "stackup_inferred": false,
                    "unfilled_zones": [],
                    "stale_zones": [],
                    "zone_fills_cached_unverified": false
                }))
                .unwrap();
                project
                    .engine_coverage
                    .insert("alpha".to_owned(), EngineCoverage::Executed);
                let diag = Diagnostic {
                    fingerprint: "0011223344556677".into(),
                    rule_id: "ALP-001".into(),
                    subtype: "synthetic".into(),
                    engine: "alpha".into(),
                    severity: Severity::Warning,
                    confidence: Confidence::Exact,
                    title: "Custom callback finding".into(),
                    message: "Produced by injected verify_fn".into(),
                    remediation: "Review".into(),
                    location: Location::from_nm(
                        req.board.to_string_lossy(),
                        Some(1),
                        "F.Cu",
                        Some(1_000_000),
                        Some(2_000_000),
                    ),
                    related_locations: vec![],
                    overlay_geometry: vec![],
                    kicad_uuids: vec!["c6472e4f-8b0a-45b5-a115-5ab168118d0a".into()],
                    metrics: Default::default(),
                    refs: vec![],
                    nets: vec![],
                    waiver: None,
                };
                let report = build_report_v1_with_options(
                    project,
                    vec![diag],
                    &ReportBuildOptions {
                        tool: ToolInfo::default(),
                        engine_ids: vec!["alpha".into()],
                        fail_on: FailThreshold::Error,
                    },
                );
                Ok(CheckResult {
                    report,
                    html: "<html>custom</html>".into(),
                    warnings: vec!["custom notice".into()],
                })
            });

            let mut session = Session::with_verify(verify_fn);
            session.editor = Some(editor);
            let (_tx, rx) = channel();
            let (events, _) = channel();
            assert!(matches!(
                session.handle(Command::Check(Options::default()), &rx, &events),
                Ok(Event::Prompt(_))
            ));
            let Event::Results(report, warnings) =
                session.handle(Command::Disk, &rx, &events).unwrap()
            else {
                panic!("expected Event::Results from custom verify_fn");
            };
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(warnings, vec!["custom notice"]);
            assert_eq!(report.diagnostics.len(), 1);
            assert_eq!(report.diagnostics[0].rule_id, "ALP-001");
        });
    }
}
