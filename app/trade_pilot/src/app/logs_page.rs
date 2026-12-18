//! The Logs page: the lines of the log with the debug lines marked, clearing and the export.

use super::engine::Engine;
use super::{card_bg, debug_log_color, fs, text_primary, App, RichText};
use eframe::egui;

impl App {
    pub(super) fn clear_logs_dialog(&mut self, ctx: &egui::Context) {
        if !self.ui_state.confirm_clear_logs {
            return;
        }
        let text = self.tr(
            "The log view will be cleared. Entries already written stay in the log files.",
            "Die Protokollansicht wird geleert. Bereits geschriebene Einträge bleiben in den Protokolldateien erhalten.",
        );
        let answer = crate::widgets::confirm_dialog(
            ctx,
            self.tr("Clear the log view?", "Protokollansicht leeren?"),
            |ui| {
                ui.label(text);
            },
            crate::widgets::MetalButton::new(self.tr("Yes, clear the view", "Ja, Ansicht leeren")).fill(crate::theme::RED),
            crate::widgets::MetalButton::new(self.tr("No, keep them", "Nein, behalten")),
        );
        if answer == Some(true) {
            self.engine.clear_logs();
        }
        if answer.is_some() {
            self.ui_state.confirm_clear_logs = false;
        }
    }

    pub(super) fn logs_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new(self.tr("Logs", "Protokolle")).color(self.engine.heading_color()));
            ui.add_space(10.0);
            if ui.add(crate::widgets::MetalButton::new(self.tr("Refresh", "Aktualisieren"))).clicked() {
                self.log("Log view refreshed");
            }
            if ui.add(crate::widgets::MetalButton::new(self.tr("Clear Log", "Protokoll leeren"))).clicked() {
                self.ui_state.confirm_clear_logs = true;
            }
            if ui.add(crate::widgets::MetalButton::new(self.tr("Export to .TXT file", "Als .TXT-Datei exportieren"))).clicked() {
                if let Some(path) = self.engine.log_book.dir.clone() {
                    let export_path = path.join("app-export.txt");
                    let contents: String = self.engine.log_book.file_lines.iter().rev().cloned().collect::<Vec<_>>().join("\n");
                    match fs::write(&export_path, contents) {
                        Ok(()) => self.log(&format!("Exported logs to {}", export_path.display())),
                        Err(error) => self.log(&format!("Could not export logs: {error}")),
                    }
                }
            }
            if let Some(dir) = &self.engine.log_book.dir {
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let path = dir.to_string_lossy();
                    let title = self.tr("Log folder", "Protokollordner");
                    let label = RichText::new(format!("{title}: {path}")).small().color(egui::Color32::from_gray(160));
                    crate::widgets::truncated_label(ui, label, Some(path.as_ref()));
                });
            }
        });
        ui.add_space(10.0);
        if let Some(error) = &self.engine.log_book.error {
            ui.colored_label(crate::theme::negative_text(), error);
        }
        // The text of the log is put together only when a line came in, not on every frame.
        let book = &self.engine.log_book;
        if self.ui_state.log_view.as_ref().is_none_or(|(version, _)| *version != book.version) {
            self.ui_state.log_view = Some((book.version, book.lines.iter().rev().map(String::as_str).collect::<Vec<_>>().join("\n")));
        }
        let log_view = self.ui_state.log_view.as_ref().map_or("", |(_, text)| text.as_str());
        egui::Frame::none().fill(card_bg()).inner_margin(10.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                // A plain `Label` has no keyboard shortcuts at all. A read-only `TextEdit` (over a `&str`, so nothing can be typed
                // into it) gets real Ctrl+A/Ctrl+C support for free; a right click copies its selection like everywhere else
                // (`widgets::copy_on_right_click`).
                let mut log_text: &str = log_view;
                // The debug lines get a soft yellow; the layouter colours each line by its content.
                let (normal, debug) = (text_primary(), debug_log_color());
                let mut layouter = |ui: &egui::Ui, text: &str, wrap_width: f32| {
                    let font = egui::TextStyle::Monospace.resolve(ui.style());
                    let mut job = egui::text::LayoutJob::default();
                    for line in text.split_inclusive('\n') {
                        let color = if line.contains(" DEBUG ") { debug } else { normal };
                        job.append(line, 0.0, egui::TextFormat::simple(font.clone(), color));
                    }
                    job.wrap.max_width = wrap_width;
                    ui.fonts(|fonts| fonts.layout_job(job))
                };
                egui::TextEdit::multiline(&mut log_text).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).layouter(&mut layouter).show(ui);
            });
        });
    }
}

impl Engine {
    /// Clears the on-screen log.
    pub(super) fn clear_logs(&mut self) {
        self.log_book.clear_shown();
    }
}
