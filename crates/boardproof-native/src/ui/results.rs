//! Filtered report and live cross-probing.
use super::model::{Filters, Findings, Level, Session, schematic};
use super::{AMBER, BASE, BLUE, Command, MINT, MUTED, PANEL, RAISED, RED, TEXT};
use boardproof_report::{EngineCoverage, ReportV1, RunStatus};
use boardproof_rules::{Diagnostic, Location, MetricValue, Severity};
use eframe::egui::{
    self, Align, Align2, Color32, ComboBox, FontId, Frame, Key, Layout, Modifiers, Response,
    RichText, ScrollArea, Sense, Ui, WidgetInfo, WidgetType, vec2,
};

const LEVELS: [Level; 4] = [
    Level::Active(Severity::Error),
    Level::Active(Severity::Warning),
    Level::Active(Severity::Info),
    Level::Waived,
];

fn color(level: Level) -> Color32 {
    match level {
        Level::Active(Severity::Error) => RED,
        Level::Active(Severity::Warning) => AMBER,
        Level::Active(Severity::Info) => BLUE,
        Level::Waived => MUTED,
    }
}

pub(super) fn summary(ui: &mut Ui, report: &ReportV1) {
    let s = &report.summary;
    let p = &report.project;
    let incomplete = p.fab_profiles.is_empty()
        || p.engine_coverage
            .get("dfm")
            .is_some_and(|coverage| *coverage != EngineCoverage::Executed);
    ui.horizontal_wrapped(|ui| {
        let (label, tint) = match s.status {
            RunStatus::Fail => ("FAIL", RED),
            RunStatus::Pass if incomplete => ("INCOMPLETE", AMBER),
            RunStatus::Pass => ("PASS", MINT),
        };
        ui.label(RichText::new(label).strong().color(tint));
        for (level, count) in LEVELS
            .into_iter()
            .zip([s.errors, s.warnings, s.info, s.waived])
        {
            ui.colored_label(color(level), format!("{}  {count}", level.name()));
        }
        ui.separator();
        ui.colored_label(
            MUTED,
            format!(
                "KiCad {}   ·   {} layers   ·   {}",
                p.kicad_version_detected, p.copper_layers, p.variant
            ),
        );
        ui.colored_label(MINT, p.fab_profiles.join(", "));
        if let Some(silk) = &p.silkscreen {
            ui.colored_label(MUTED, format!("{silk} silkscreen"));
        }
    });
    if p.fab.is_none() && p.fab_profiles.is_empty() {
        ui.colored_label(AMBER, "Choose a manufacturer from the menu above and re-run the check to include fabrication limits.");
    } else if let Some(note) = &p.fab_note {
        ui.colored_label(AMBER, note);
    } else if incomplete {
        ui.colored_label(
            AMBER,
            "Fabrication checks are incomplete. Check the selected profile and project settings.",
        );
    }
    if !p.unfilled_zones.is_empty() || !p.stale_zones.is_empty() {
        ui.colored_label(
            AMBER,
            format!(
                "{} unfilled zones    {} stale zones",
                p.unfilled_zones.len(),
                p.stale_zones.len()
            ),
        );
    }
}

fn filters(ui: &mut Ui, findings: &mut Findings) {
    let available_engines = findings.available_engines();
    let filter = &mut findings.filters;
    let before = filter.clone();
    ui.horizontal(|ui| {
        ui.heading(format!("Findings  {}", findings.rows.len()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(
                    *filter != Filters::default(),
                    egui::Button::new("Clear filters"),
                )
                .clicked()
            {
                *filter = Filters::default();
            }
            ui.colored_label(MUTED, "F3 next   ·   Shift+F3 previous");
        });
    });
    ui.horizontal(|ui| {
        ComboBox::from_id_salt("engine")
            .width(104.)
            .selected_text(
                filter
                    .engine
                    .as_deref()
                    .map_or_else(|| "All engines".into(), str::to_uppercase),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut filter.engine, None, "All engines");
                for eng in &available_engines {
                    ui.selectable_value(&mut filter.engine, Some(eng.clone()), eng.to_uppercase());
                }
            })
            .response
            .on_hover_text("Filter by engine");
        ComboBox::from_id_salt("level")
            .width(112.)
            .selected_text(filter.level.map_or("All severities", Level::name))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut filter.level, None, "All severities");
                for level in LEVELS {
                    ui.selectable_value(&mut filter.level, Some(level), level.name());
                }
            })
            .response
            .on_hover_text("Filter by severity");
        let search = ui.add(
            egui::TextEdit::singleline(&mut filter.query)
                .desired_width(ui.available_width())
                .hint_text("Search findings")
                .margin(egui::Margin::symmetric(8, 6)),
        );
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            search.request_focus();
        }
        search.on_hover_text("Search rules, references, nets and locations (Ctrl/Cmd+F)");
    });
    if before != *filter {
        findings.rebuild();
    }
}

fn location(loc: &Location) -> String {
    if let (Some(x), Some(y)) = (loc.x_mm, loc.y_mm) {
        format!("{}   {x:.3}, {y:.3} mm", loc.scope)
    } else {
        loc.scope.clone()
    }
}

fn row(ui: &mut Ui, d: &Diagnostic, selected: bool) -> Response {
    // Virtualized, two-line rows still expose a complete text label to AccessKit.
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let level = Level::of(d);
    let label = format!(
        "{}   {}   {}   {}",
        level.name(),
        d.rule_id,
        d.refs.join(", "),
        d.nets.join(", ")
    );
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            format!("{label}   {}", d.title),
        )
    });
    let painter = ui.painter_at(rect);
    let fill = if selected {
        ui.visuals().selection.bg_fill
    } else if response.hovered() || response.has_focus() {
        RAISED
    } else {
        PANEL
    };
    painter.rect_filled(rect, 6., fill);
    if response.has_focus() {
        painter.rect_stroke(rect, 6., (2., MINT), egui::StrokeKind::Inside);
    }
    let start = rect.min + vec2(12., 9.);
    painter.text(
        start,
        Align2::LEFT_TOP,
        format!("{}   {}", d.engine.to_uppercase(), d.rule_id),
        FontId::monospace(13.),
        TEXT,
    );
    painter.text(
        start + vec2(128., 0.),
        Align2::LEFT_TOP,
        level.name(),
        FontId::proportional(13.),
        color(level),
    );
    let context = d
        .refs
        .iter()
        .chain(&d.nets)
        .cloned()
        .collect::<Vec<_>>()
        .join("   ");
    let source = if schematic(d) {
        let filename = d
            .location
            .file
            .rsplit('/')
            .next()
            .unwrap_or(&d.location.file);
        d.location
            .line
            .map_or_else(|| filename.to_owned(), |line| format!("{filename}:{line}"))
    } else {
        location(&d.location)
    };
    let line = |origin: egui::Pos2, text, size, color| {
        let mut layout =
            egui::text::LayoutJob::simple_singleline(text, FontId::proportional(size), color);
        layout.wrap =
            egui::text::TextWrapping::truncate_at_width((rect.right() - origin.x - 12.).max(0.));
        painter.galley(origin, painter.layout_job(layout), color);
    };
    line(
        start + vec2(205., 0.),
        format!("{context}   {source}"),
        13.,
        MUTED,
    );
    line(start + vec2(0., 22.), d.title.clone(), 15., TEXT);
    response.on_hover_text(format!("{label}\n{}", d.title))
}

const ROW_HEIGHT: f32 = 59.;

fn list(ui: &mut Ui, findings: &mut Findings, copy: &mut Option<usize>) -> Option<usize> {
    filters(ui, findings);
    if findings.rows.is_empty() {
        ui.add_space(22.);
        ui.label(if findings.filters == Filters::default() {
            "No findings reported."
        } else {
            "No findings match these filters."
        });
        return None;
    }
    let mut scroll = ScrollArea::vertical().id_salt("list");
    if std::mem::take(&mut findings.reveal) {
        let pos = findings
            .rows
            .iter()
            .position(|&i| Some(i) == findings.selected)
            .unwrap_or_default();
        let y = (ROW_HEIGHT + ui.spacing().item_spacing.y) * pos as f32;
        scroll = scroll.vertical_scroll_offset((y - ui.available_height() * 0.4).max(0.));
    }
    let mut clicked = None;
    scroll.show_rows(ui, ROW_HEIGHT, findings.rows.len(), |ui, range| {
        for number in range {
            let index = findings.rows[number];
            let response = row(ui, findings.at(index), findings.selected == Some(index));
            if response.clicked() {
                clicked = Some(index);
            }
            response.context_menu(|ui| {
                if ui.button("Copy boardproof.toml waiver template").clicked() {
                    *copy = Some(index);
                    ui.close_menu();
                }
            });
        }
    });
    clicked
}

fn details(ui: &mut Ui, d: &Diagnostic) {
    ui.horizontal_wrapped(|ui| {
        ui.monospace(&d.rule_id);
        ui.colored_label(color(Level::of(d)), Level::of(d).name());
        ui.colored_label(
            MUTED,
            format!("{:?} confidence   ·   {}", d.confidence, d.subtype),
        );
    });
    ui.heading(&d.title);
    ui.label(&d.message);
    ui.add_space(4.);
    ui.colored_label(MINT, "REMEDIATION");
    ui.label(&d.remediation);
    ui.separator();
    let loc = &d.location;
    ui.colored_label(
        MUTED,
        if schematic(d) {
            "SCHEMATIC"
        } else {
            "LOCATION"
        },
    );
    let line = loc
        .line
        .map_or_else(String::new, |n| format!("  ·  line {n}"));
    ui.label(format!("{}{line}", loc.file));
    if schematic(d) {
        ui.label(format!("Sheet {}", loc.scope));
        ui.colored_label(
            MUTED,
            "Open this sheet in the Schematic Editor. PCB selection stays unchanged.",
        );
    } else {
        ui.monospace(location(loc));
    }
    if !d.refs.is_empty() {
        ui.label(format!("References   {}", d.refs.join(", ")));
    }
    if !d.nets.is_empty() {
        ui.label(format!("Nets   {}", d.nets.join(", ")));
    }
    for related in &d.related_locations {
        ui.label(format!(
            "{}   {}   {}",
            related.label,
            related.location.file,
            location(&related.location)
        ));
    }
    if !d.metrics.is_empty() {
        ui.separator();
        ui.colored_label(MUTED, "MEASUREMENTS");
        for (name, value) in &d.metrics {
            let rendered = match value {
                MetricValue::Null => "—".into(),
                MetricValue::Bool(v) => v.to_string(),
                MetricValue::Int(v) => v.to_string(),
                MetricValue::Float(v) => v.to_string(),
                MetricValue::Text(v) => v.clone(),
            };
            ui.monospace(format!("{name}    {rendered}"));
        }
    }
    if let Some(waiver) = &d.waiver {
        ui.separator();
        ui.colored_label(MUTED, format!("WAIVER   {:?}", waiver.source));
        ui.label(&waiver.reason);
        if let Some(author) = &waiver.author {
            ui.label(format!("Author   {author}"));
        }
        if let Some(expires) = &waiver.expires {
            ui.label(format!("Expires   {expires}"));
        }
    }
    ui.separator();
    ui.monospace(format!("Fingerprint   {}", d.fingerprint));
}

fn manual_copy(ctx: &egui::Context, mut snippet: &str) -> bool {
    let modal = egui::Modal::new("manual-waiver".into()).show(ctx, |ui| {
        ui.set_width(510.);
        ui.heading("Clipboard unavailable");
        ui.label(
            "Select and copy the template below. Add a reason before saving it in boardproof.toml.",
        );
        ScrollArea::vertical().max_height(270.).show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut snippet)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace),
            );
        });
        ui.button("Close").clicked()
    });
    modal.inner || modal.should_close()
}

pub(super) fn show(
    ctx: &egui::Context,
    state: &mut Session,
    clipboard: &mut Option<arboard::Clipboard>,
) -> Option<Command> {
    let width = ctx.available_rect().width();
    let mut copy = None;
    let mut action = None;
    let enabled = state.ready();
    egui::SidePanel::left("findings")
        .default_width(width * 0.57)
        .width_range(430. ..=(width - 315.).max(430.))
        .frame(Frame::new().inner_margin(15).fill(BASE))
        .show(ctx, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                if let Some(index) = list(ui, &mut state.findings, &mut copy) {
                    action = state.command_for_row(index);
                }
            });
        });
    egui::CentralPanel::default()
        .frame(Frame::new().inner_margin(16).fill(PANEL))
        .show(ctx, |ui| {
            let Some(index) = state.findings.selected else {
                ui.label("Select a finding to view the details.");
                return;
            };
            let finding = state.findings.at(index);
            ui.horizontal_wrapped(|ui| {
                ui.heading("Details");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(enabled, egui::Button::new("Copy waiver"))
                        .on_hover_text("Copy a boardproof.toml waiver template")
                        .clicked()
                    {
                        copy = Some(index);
                    }
                });
            });
            ui.separator();
            ScrollArea::vertical()
                .id_salt(("detail", &finding.fingerprint))
                .show(ui, |ui| details(ui, finding));
        });
    if let Some(index) = copy.filter(|_| enabled) {
        state.copy_waiver(index, |text| {
            // egui's queued copy command has no acknowledgement from the OS.
            let mut owner = arboard::Clipboard::new()?;
            owner.set_text(text)?;
            *clipboard = Some(owner);
            Ok(())
        });
    }
    if let Some(snippet) = &state.findings.waiver_fallback {
        if manual_copy(ctx, snippet) {
            state.findings.waiver_fallback = None;
        }
    }
    action
}
