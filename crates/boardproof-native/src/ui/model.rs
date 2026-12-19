//! Presentation state. Row numbers always index the worker's original report.
use super::{Command, Event, Options};
use boardproof_config::{Fab, Silkscreen, WaiverRule};
use boardproof_report::{ReportV1, filterable_engines};
use boardproof_rules::{Diagnostic, Severity};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Level {
    Active(Severity),
    Waived,
}

impl Level {
    pub fn of(d: &Diagnostic) -> Self {
        if d.waiver.is_some() {
            Self::Waived
        } else {
            Self::Active(d.severity)
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Active(Severity::Error) => "Error",
            Self::Active(Severity::Warning) => "Warning",
            Self::Active(Severity::Info) => "Info",
            Self::Waived => "Waived",
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct Filters {
    pub engine: Option<String>,
    pub level: Option<Level>,
    pub query: String,
}

impl Filters {
    fn matches(&self, d: &Diagnostic, needle: &str) -> bool {
        if self.engine.as_deref().is_some_and(|e| e != d.engine)
            || self.level.is_some_and(|s| s != Level::of(d))
        {
            return false;
        }
        needle.is_empty()
            || [
                &d.rule_id,
                &d.subtype,
                &d.engine,
                &d.title,
                &d.message,
                &d.location.file,
                &d.location.scope,
                &d.fingerprint,
                &d.remediation,
            ]
            .into_iter()
            .chain(d.refs.iter())
            .chain(d.nets.iter())
            .any(|s| s.to_lowercase().contains(needle))
    }
}

pub(super) fn schematic(d: &Diagnostic) -> bool {
    d.location.file.to_ascii_lowercase().ends_with(".kicad_sch")
        && d.kicad_uuids.is_empty()
        && d.location.x_mm.is_none()
        && d.location.y_mm.is_none()
}

pub(super) fn waiver(d: &Diagnostic, variant: &str) -> Result<String, toml::ser::Error> {
    #[derive(serde::Serialize)]
    struct Template {
        waivers: [WaiverRule; 1],
    }
    let scope = d.location.scope.as_str();
    let rule = WaiverRule {
        rule: d.rule_id.clone(),
        refs: d.refs.clone(),
        nets: d.nets.clone(),
        fingerprint: Some(d.fingerprint.clone()),
        layer: (!schematic(d) && !matches!(scope, "" | "board")).then(|| scope.to_owned()),
        variants: (!matches!(variant, "" | "default")).then(|| vec![variant.to_owned()]),
        reason: "TODO: explain engineering justification for waiving this finding".to_owned(),
        author: None,
        expires: None,
    };
    toml::to_string(&Template { waivers: [rule] })
}

#[derive(Default)]
pub(super) struct Findings {
    pub report: Option<Box<ReportV1>>,
    pub warnings: Vec<String>,
    pub waiver_fallback: Option<String>,
    pub filters: Filters,
    pub rows: Vec<usize>,
    pub selected: Option<usize>,
    pub reveal: bool,
}

impl Findings {
    pub fn available_engines(&self) -> Vec<String> {
        self.report
            .as_deref()
            .map(|report| filterable_engines(report, &[]))
            .unwrap_or_default()
    }

    pub fn rebuild(&mut self) {
        self.rows.clear();
        if let Some(report) = &self.report {
            let engines = filterable_engines(report, &[]);
            if let Some(selected_engine) = self.filters.engine.as_deref() {
                if !engines.iter().any(|e| e == selected_engine) {
                    self.filters.engine = None;
                }
            }
            let needle = self.filters.query.trim().to_lowercase();
            let mut grouped: Vec<Vec<usize>> = vec![Vec::new(); engines.len() + 1];
            for (index, d) in report
                .diagnostics
                .iter()
                .chain(&report.waived_diagnostics)
                .enumerate()
            {
                if self.filters.matches(d, &needle) {
                    let group = engines
                        .iter()
                        .position(|e| e == &d.engine)
                        .unwrap_or(engines.len());
                    grouped[group].push(index);
                }
            }
            self.rows.extend(grouped.into_iter().flatten());
        }
        self.selected = self.rows.first().copied();
        self.reveal = true;
    }

    pub fn at(&self, index: usize) -> &Diagnostic {
        let report = self
            .report
            .as_ref()
            .expect("rows are rebuilt with their report");
        report
            .diagnostics
            .get(index)
            .unwrap_or_else(|| &report.waived_diagnostics[index - report.diagnostics.len()])
    }

    pub fn navigate(&mut self, reverse: bool) -> Option<usize> {
        let position = self.rows.iter().position(|&i| self.selected == Some(i))?;
        let next = if reverse {
            position.checked_sub(1).unwrap_or(self.rows.len() - 1)
        } else {
            (position + 1) % self.rows.len()
        };
        self.reveal = true;
        Some(self.rows[next])
    }
}

pub(super) enum SavePrompt {
    Unsaved(PathBuf),
    Unconfirmed(PathBuf),
}

#[derive(Default)]
pub(super) struct Session {
    pub findings: Findings,
    pub busy: bool,
    pub cancellable: bool,
    pub prompt: Option<SavePrompt>,
    pub status: String,
    pub error: bool,
    pub reconnect: bool,
    pub disconnected: bool,
}

impl Session {
    pub fn ready(&self) -> bool {
        !self.busy
            && !self.disconnected
            && self.prompt.is_none()
            && self.findings.waiver_fallback.is_none()
    }

    pub fn accept(&mut self, event: Event) {
        self.busy = matches!(event, Event::Busy(_) | Event::Reset(_));
        self.cancellable &= self.busy;
        self.reconnect = matches!(event, Event::Stale(_)) && !self.disconnected;
        self.error = matches!(
            event,
            Event::Error(_)
                | Event::Stale(_)
                | Event::VerificationFailed(_)
                | Event::SaveUnconfirmed(_)
        );
        self.prompt = None;
        self.status = match event {
            Event::Busy(msg) | Event::Status(msg) | Event::Error(msg) => msg,
            Event::Prompt(path) => {
                self.prompt = Some(SavePrompt::Unsaved(path));
                "Waiting for your choice".into()
            }
            Event::SaveUnconfirmed(path) => {
                self.findings = Findings::default();
                self.prompt = Some(SavePrompt::Unconfirmed(path));
                "Could not confirm the save.".into()
            }
            Event::Stale(msg) | Event::Reset(msg) | Event::VerificationFailed(msg) => {
                self.findings = Findings::default();
                msg
            }
            Event::Results(report, warnings) => {
                self.findings.report = Some(report);
                self.findings.warnings = warnings;
                self.findings.waiver_fallback = None;
                self.findings.rebuild();
                "Select a PCB finding to highlight it in KiCad.".into()
            }
        };
    }

    pub fn copy_waiver(
        &mut self,
        index: usize,
        write: impl FnOnce(&str) -> Result<(), arboard::Error>,
    ) {
        let Some(report) = &self.findings.report else {
            return;
        };
        let snippet = match waiver(self.findings.at(index), &report.project.variant) {
            Ok(text) => text,
            Err(err) => return self.accept(Event::Error(err.to_string())),
        };
        match write(&snippet) {
            Ok(()) => {
                self.findings.waiver_fallback = None;
                self.accept(Event::Status(
                    "Copied waiver template. Add a reason before saving it in boardproof.toml."
                        .into(),
                ));
            }
            Err(_) => {
                self.findings.waiver_fallback = Some(snippet);
                self.accept(Event::Error(
                    "Could not copy the waiver to the system clipboard.".into(),
                ));
            }
        }
    }

    pub fn command_for_row(&mut self, index: usize) -> Option<Command> {
        self.findings.selected = Some(index);
        if schematic(self.findings.at(index)) {
            self.status = "Schematic finding. PCB selection unchanged.".into();
            self.error = false;
            None
        } else {
            Some(Command::Highlight(index))
        }
    }
}

pub(super) fn select_manufacturer(
    options: &mut Options,
    fab: Option<Fab>,
    profile: Option<String>,
) {
    options.fab = fab;
    options.fab_profile = profile;
    options.silkscreen =
        (options.fab.is_some() || options.fab_profile.is_some()).then_some(Silkscreen::Standard);
}

pub(super) fn supports_precision(options: &Options) -> bool {
    options.fab.is_none_or(|fab| fab == Fab::Jlcpcb)
        && options
            .fab_profile
            .as_deref()
            .is_none_or(|id| id.starts_with("jlcpcb-"))
}
