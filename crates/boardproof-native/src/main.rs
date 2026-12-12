#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod ipc;
mod ui;
mod worker;

use boardproof_config::{Fab, Silkscreen};
use boardproof_report::ReportV1;
use std::{ffi::OsString, path::PathBuf, process::ExitCode};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub fab: Option<Fab>,
    pub fab_profile: Option<String>,
    pub silkscreen: Option<Silkscreen>,
}

pub enum Command {
    Check(Options),
    Save,
    Disk,
    Cancel,
    Highlight(usize),
    OpenHtml,
    Reconnect(Options),
}

pub enum Event {
    Busy(String),
    Reset(String),
    Prompt(PathBuf),
    SaveUnconfirmed(PathBuf),
    Results(Box<ReportV1>, Vec<String>),
    Status(String),
    Error(String),
    VerificationFailed(String),
    Stale(String),
}

// The Windows GUI subsystem does not guarantee a console. A successful exit
// confirms the exact editor version without initializing IPC or a graphics backend.
fn version_probe(args: &[OsString]) -> Option<ExitCode> {
    if !args.iter().any(|a| a == "--verify-plugin-version") {
        return None;
    }
    Some(match args {
        [flag, version]
            if flag == "--verify-plugin-version" && version == env!("CARGO_PKG_VERSION") =>
        {
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    })
}

fn main() -> eframe::Result<ExitCode> {
    if let Some(code) = version_probe(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        return Ok(code);
    }
    let (commands, rx) = std::sync::mpsc::channel();
    let (tx, events) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || worker::run(rx, tx));
    let result = ui::run(commands, events, Options::default());
    // Let the worker dispose of its private report directory on window close.
    let _ = worker.join();
    result.map(|()| ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_probe_only_accepts_exact_editor_build() {
        let flag = "--verify-plugin-version";
        let version = env!("CARGO_PKG_VERSION");
        let probe =
            |args: &[&str]| version_probe(&args.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(probe(&[]), None);
        assert_eq!(probe(&[flag, version]), Some(ExitCode::SUCCESS));
        for args in [
            &[flag][..],
            &[flag, "stale"],
            &[flag, version, "extra"],
            &["extra", flag],
        ] {
            assert_eq!(probe(args), Some(ExitCode::from(2)));
        }
    }
}
