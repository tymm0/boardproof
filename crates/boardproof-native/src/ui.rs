//! Native editor window. The UI thread owns only presentation and interaction.
mod model;
mod results;
#[cfg(test)]
mod tests;

use crate::{Command, Event, NativeAppConfig, Options};
use boardproof_config::{Fab, Silkscreen};
use eframe::egui::{
    self, Align, Button, Color32, ComboBox, FontId, Frame, Key, Layout, Margin, Modifiers,
    RichText, TextStyle, Ui, vec2,
};
use model::{SavePrompt, Session, select_manufacturer, supports_precision};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;

const BASE: Color32 = Color32::from_rgb(18, 25, 35);
const PANEL: Color32 = Color32::from_rgb(26, 36, 49);
const RAISED: Color32 = Color32::from_rgb(38, 52, 68);
const MINT: Color32 = Color32::from_rgb(104, 224, 196);
const TEXT: Color32 = Color32::from_rgb(236, 242, 249);
const MUTED: Color32 = Color32::from_rgb(172, 191, 210);
const RED: Color32 = Color32::from_rgb(255, 144, 142);
const AMBER: Color32 = Color32::from_rgb(255, 201, 107);
const BLUE: Color32 = Color32::from_rgb(133, 192, 255);

#[allow(dead_code)]
pub fn run(tx: Sender<Command>, rx: Receiver<Event>, initial: Options) -> eframe::Result {
    run_with_config(tx, rx, initial, &NativeAppConfig::default())
}

pub fn run_with_config(
    tx: Sender<Command>,
    rx: Receiver<Event>,
    initial: Options,
    config: &NativeAppConfig,
) -> eframe::Result {
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1152., 760.])
            .with_min_inner_size([830., 540.]),
        ..Default::default()
    };
    let brand_name = config.brand_name.clone();
    let fab_profile_ids = config.fab_profile_ids.clone();
    eframe::run_native(
        &config.window_title,
        native,
        Box::new(move |cc| {
            theme(&cc.egui_ctx);
            let mut app = Window {
                tx,
                rx,
                clipboard: None,
                options: initial,
                state: Session::default(),
                brand_name,
                fab_profile_ids,
            };
            app.send(Command::Check(app.options.clone()));
            Ok(Box::new(app))
        }),
    )
}

fn theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut(|style| {
        style.visuals.panel_fill = BASE;
        style.visuals.window_fill = PANEL;
        style.visuals.extreme_bg_color = BASE;
        style.visuals.widgets.inactive.weak_bg_fill = RAISED;
        style.visuals.widgets.inactive.bg_fill = RAISED;
        style.visuals.widgets.inactive.fg_stroke.color = TEXT;
        style.visuals.widgets.noninteractive.fg_stroke.color = TEXT;
        style.visuals.widgets.noninteractive.bg_stroke.color = RAISED;
        style.visuals.selection.bg_fill = Color32::from_rgb(25, 77, 79);
        style.visuals.selection.stroke.color = MINT;
        style.spacing.item_spacing = vec2(9., 7.);
        style.spacing.button_padding = vec2(11., 7.);
        style.spacing.interact_size.y = 31.;
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(15.));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
    });
}

struct Window {
    tx: Sender<Command>,
    rx: Receiver<Event>,
    // Retain the owner while the window is open so other Linux apps can paste.
    clipboard: Option<arboard::Clipboard>,
    options: Options,
    state: Session,
    brand_name: String,
    fab_profile_ids: Vec<String>,
}

impl Window {
    fn reconnect(&mut self) {
        self.send(Command::Reconnect(self.options.clone()));
    }

    fn disconnected(&mut self) {
        self.state.disconnected = true;
        self.state.accept(Event::Stale(format!(
            "Verification stopped. Close this window and launch {} again from KiCad.",
            self.brand_name
        )));
    }

    fn send(&mut self, cmd: Command) {
        // Suppress duplicate submissions, including repeat cancellation while
        // the worker finishes its current IPC request or geometry operation.
        if self.state.busy && !(self.state.cancellable && matches!(cmd, Command::Cancel)) {
            return;
        }
        self.state.cancellable = matches!(
            cmd,
            Command::Check(_) | Command::Disk | Command::Reconnect(_) | Command::Save
        );
        let message = match cmd {
            Command::Check(_) => "Checking active board…",
            Command::Save => "Waiting for KiCad to save…",
            Command::Disk => "Checking saved project…",
            Command::Cancel => "Cancelling…",
            Command::Highlight(_) => "Locating selection in KiCad…",
            Command::OpenHtml => "Opening report…",
            Command::Reconnect(_) => "Reconnecting to KiCad…",
        };
        if self.tx.send(cmd).is_err() {
            self.disconnected();
        } else {
            self.state.accept(Event::Busy(message.to_owned()));
        }
    }

    fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(&self.brand_name)
                    .strong()
                    .size(22.)
                    .color(MINT),
            );
            if let Some(report) = &self.state.findings.report {
                ui.separator();
                let entry = &report.project.entry;
                ui.add(
                    egui::Label::new(
                        RichText::new(entry.rsplit('/').next().unwrap_or(entry)).size(17.),
                    )
                    .truncate(),
                )
                .on_hover_text(entry);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(self.state.ready(), |ui| {
                manufacturer(ui, &mut self.options, &self.fab_profile_ids);
                silkscreen(ui, &mut self.options);
                if ui
                    .add(primary("Re-run check"))
                    .on_hover_text("Check with these settings (Ctrl/Cmd+R)")
                    .clicked()
                {
                    self.send(Command::Check(self.options.clone()));
                }
                if ui
                    .add_enabled(
                        self.state.findings.report.is_some(),
                        Button::new("Open HTML report"),
                    )
                    .on_hover_text("Open the offline HTML/SVG report in your browser")
                    .clicked()
                {
                    self.send(Command::OpenHtml);
                }
            });
        });
        if let Some(report) = &self.state.findings.report {
            results::summary(ui, report);
            if !self.state.findings.warnings.is_empty() {
                egui::ScrollArea::vertical().max_height(65.).show(ui, |ui| {
                    for warning in &self.state.findings.warnings {
                        ui.colored_label(AMBER, warning);
                    }
                });
            }
        }
    }

    fn footer(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if self.state.busy {
                ui.spinner();
                if self.state.cancellable && ui.button("Cancel").clicked() {
                    self.send(Command::Cancel);
                }
            }
            let color = if self.state.error { RED } else { TEXT };
            ui.add(egui::Label::new(RichText::new(&self.state.status).color(color)).truncate())
                .on_hover_text(&self.state.status);
        });
        if let Some(report) = &self.state.findings.report {
            ui.label(RichText::new(&report.disclaimer).size(13.).color(MUTED));
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if !self.state.ready() {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::R)) {
            self.send(Command::Check(self.options.clone()));
            return;
        }
        let reverse = ctx.input(|i| i.modifiers.shift);
        if ctx.input(|i| i.key_pressed(Key::F3)) {
            if let Some(index) = self.state.findings.navigate(reverse) {
                if let Some(cmd) = self.state.command_for_row(index) {
                    self.send(cmd);
                }
            }
        }
    }

    fn paint(&mut self, ctx: &egui::Context) {
        self.shortcuts(ctx);
        egui::TopBottomPanel::top("controls")
            .frame(bar_frame())
            .show(ctx, |ui| {
                self.controls(ui);
            });
        egui::TopBottomPanel::bottom("status")
            .frame(bar_frame())
            .show(ctx, |ui| {
                self.footer(ui);
            });
        if self.state.findings.report.is_some() {
            if let Some(command) = results::show(ctx, &mut self.state, &mut self.clipboard) {
                self.send(command);
            }
        } else {
            egui::CentralPanel::default().show(ctx, |ui| {
                if self.state.prompt.is_some() {
                    return;
                }
                ui.add_space(ui.available_height() * 0.24);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.set_max_width(550.);
                        if self.state.busy {
                            ui.add(egui::Spinner::new().size(36.).color(MINT));
                        }
                        ui.heading(if self.state.error {
                            "Check unavailable"
                        } else {
                            "Board verification"
                        });
                        ui.label(&self.state.status);
                        if self.state.reconnect {
                            ui.label(format!(
                                "Open a saved board and enable the KiCad API under Preferences → Plugins. \
                                 If the editor restarted, launch {} again from its toolbar.",
                                self.brand_name
                            ));
                            if ui.add(primary("Reconnect to KiCad")).clicked() {
                                self.reconnect();
                            }
                        }
                    });
                });
            });
        }
        if let Some(prompt) = &self.state.prompt {
            if let Some(choice) = save_prompt(ctx, prompt, &self.brand_name) {
                self.send(choice);
            }
        }
    }
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if !self.state.disconnected {
            loop {
                match self.rx.try_recv() {
                    Ok(event) => self.state.accept(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.disconnected();
                        break;
                    }
                }
            }
        }
        self.paint(ctx);
        // A worker message must be observed even with the mouse outside the window.
        if !self.state.disconnected {
            ctx.request_repaint_after(Duration::from_millis(if self.state.busy {
                60
            } else {
                500
            }));
        }
    }
}

fn bar_frame() -> Frame {
    Frame::new()
        .fill(PANEL)
        .inner_margin(Margin::symmetric(18, 11))
}

fn primary(label: &str) -> Button<'_> {
    Button::new(RichText::new(label).strong().color(BASE)).fill(MINT)
}

fn save_prompt(ctx: &egui::Context, prompt: &SavePrompt, brand_name: &str) -> Option<Command> {
    let frame = Frame::popup(&ctx.style()).inner_margin(18);
    let modal = egui::Modal::new("save-prompt".into()).frame(frame).show(ctx, |ui| {
        ui.set_width(480.);
        let path = match prompt {
            SavePrompt::Unsaved(path) => {
                ui.heading(format!("Save board before running {brand_name}?"));
                ui.label("KiCad may have unsaved edits or may have converted the board to a newer file format.");
                path
            }
            SavePrompt::Unconfirmed(path) => {
                ui.heading("Could not confirm the save");
                ui.colored_label(
                    AMBER,
                    format!(
                        "{brand_name} could not verify that KiCad saved the latest edits. \
                         Cancel to check the file in KiCad, or run on the saved file even if it is out of date."
                    ),
                );
                path
            }
        };
        let path = path.to_string_lossy();
        let display = if cfg!(windows) {
            path.strip_prefix(r"\\?\")
                .filter(|p| p.as_bytes().get(1) == Some(&b':'))
                .unwrap_or(&path)
        } else {
            &path
        };
        egui::ScrollArea::vertical().max_height(88.).show(ui, |ui| {
            ui.colored_label(MINT, display);
        });
        if matches!(prompt, SavePrompt::Unsaved(_)) {
            ui.label("Run on the saved file to leave edits untouched, or ask KiCad to save the board first.");
        }
        ui.label(format!("{brand_name} always reads schematics from disk."));
        ui.add_space(5.);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            if ui.button("Cancel").clicked() {
                return Some(Command::Cancel);
            }
            if ui.add(primary("Run on Saved Disk File")).on_hover_text("Ctrl/Cmd+D").clicked()
                || ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::D))
            {
                return Some(Command::Disk);
            }
            if matches!(prompt, SavePrompt::Unsaved(_)) && ui.button("Save and Run").clicked() {
                return Some(Command::Save);
            }
            None
        }).inner
    });
    if modal.should_close() {
        Some(Command::Cancel)
    } else {
        modal.inner
    }
}

const FABS: [(Fab, &str); 4] = [
    (Fab::Jlcpcb, "JLCPCB"),
    (Fab::Pcbway, "PCBWay"),
    (Fab::Oshpark, "OSH Park"),
    (Fab::Eurocircuits, "Eurocircuits"),
];

fn manufacturer(ui: &mut Ui, options: &mut Options, fab_profile_ids: &[String]) {
    let label = ui.colored_label(MUTED, "Manufacturer");
    let current = options
        .fab_profile
        .as_deref()
        .or_else(|| {
            FABS.iter()
                .find(|(fab, _)| options.fab == Some(*fab))
                .map(|(_, name)| *name)
        })
        .unwrap_or("Project settings");
    ComboBox::from_id_salt("manufacturer")
        .width(172.)
        .selected_text(current)
        .truncate()
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(
                    options.fab.is_none() && options.fab_profile.is_none(),
                    "Project settings",
                )
                .clicked()
            {
                select_manufacturer(options, None, None);
            }
            for (fab, name) in FABS {
                if ui
                    .selectable_label(options.fab == Some(fab), name)
                    .clicked()
                {
                    select_manufacturer(options, Some(fab), None);
                }
            }
            ui.separator();
            ui.weak("Explicit profiles");
            for id in fab_profile_ids {
                if ui
                    .selectable_label(options.fab_profile.as_deref() == Some(id.as_str()), id)
                    .clicked()
                {
                    select_manufacturer(options, None, Some(id.clone()));
                }
            }
        })
        .response
        .labelled_by(label.id);
}

fn silkscreen(ui: &mut Ui, options: &mut Options) {
    let label = ui.colored_label(MUTED, "Silkscreen");
    let precision = supports_precision(options);
    let current = match options.silkscreen {
        None => "Project settings",
        Some(Silkscreen::Standard) => "Standard",
        Some(Silkscreen::HighPrecision) => "High precision",
    };
    ui.add_enabled_ui(precision, |ui| {
        ComboBox::from_id_salt("process")
            .width(145.)
            .selected_text(current)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut options.silkscreen, None, "Project settings");
                ui.selectable_value(
                    &mut options.silkscreen,
                    Some(Silkscreen::Standard),
                    "Standard",
                );
                ui.selectable_value(
                    &mut options.silkscreen,
                    Some(Silkscreen::HighPrecision),
                    "High precision",
                );
            })
            .response
            .labelled_by(label.id);
    })
    .response
    .on_disabled_hover_text("High precision is available with JLCPCB.");
}
