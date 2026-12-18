//! The Settings page: a navigation of its sections on the left, the settings of the chosen section as rows on the right and a bar
//! with the state of the changes and the Save button at the bottom. What the settings mean is kept in `PersistedSettings`.

use super::engine::Engine;
use super::{
    data_table_rows, framed_card, list_backups, muted_text, nav_item, next_selection, placeholder_color, setting_row, settings_group, storage, symbol_combo,
    text_primary, time_picker, toggle_switch, ui_mode_name, write_backup, App, Color32, Lang, PathBuf, PersistedSettings, RichText, SettingsTab, SymbolConfig,
    TableCell, TableColumn, ACCENT_BLUE, ORANGE_WARN, STATUS_ERROR, STATUS_OK,
};
use crate::setting_numbers::{smtp_port_problem, NumberField};
use crate::storage::{AlertKind, LongStrikeReuse, MaintainConnection};
use broker::{parse_client_id, parse_tws_endpoint};
use eframe::egui;
use std::sync::mpsc::{Receiver, TryRecvError};

enum FolderTarget {
    Data,
    Logs { live: bool },
}

pub(super) struct FolderPick {
    target: FolderTarget,
    receiver: Receiver<Option<PathBuf>>,
}

/// The switch of each warning reason on Settings > Notifications > Alerts: its title in English and German.
const ALERT_ROWS: [(AlertKind, &str, &str); 12] = [
    (AlertKind::PositionMissing, "Trade Position Missing", "Trade-Position fehlt in der TWS"),
    (AlertKind::QuotesMissing, "Trade Quotes Missing or Outdated", "Kurse eines Trades fehlen oder sind veraltet"),
    (AlertKind::BeyondStop, "Price Beyond the Stop", "Preis jenseits des Stops"),
    (AlertKind::DailyProfitTarget, "Daily Profit Target Reached", "Tages-Gewinnziel erreicht"),
    (AlertKind::IbLinkLost, "TWS Without Connection to IB", "TWS ohne Verbindung zu IB"),
    (AlertKind::TwsConnectionLost, "TWS Connection Lost", "Verbindung zur TWS verloren"),
    (AlertKind::ShortExpiringToday, "Short Options Expire Today", "Short-Optionen verfallen heute"),
    (AlertKind::OverFill, "Exit Filled After the Trade Was Closed", "Exit-Order nach dem Schließen ausgeführt"),
    (AlertKind::MarginRejection, "Order Rejected for Margin", "Order wegen Margin abgelehnt"),
    (AlertKind::OrderProblem, "Order Problem on an Open Trade", "Order-Problem bei einem offenen Trade"),
    (AlertKind::TimedCloseFailed, "Timed Close Not Completed", "Zeitgesteuertes Schließen nicht abgeschlossen"),
    (AlertKind::ScheduleExpired, "Scheduled Run Expired", "Zeitplan-Lauf ohne Einstieg abgelaufen"),
];

/// Whether `kind` has its own switch in `ALERT_ROWS`.
#[cfg(test)]
pub(super) fn alert_row_exists(kind: AlertKind) -> bool {
    ALERT_ROWS.iter().any(|(row, _, _)| *row == kind)
}

impl App {
    /// One switch per warning reason (`ALERT_ROWS`): off keeps the warning in the log but sends no email or webhook for it.
    fn alert_reason_rows(&mut self, ui: &mut egui::Ui) {
        for (kind, en, de) in ALERT_ROWS {
            let mut on = self.engine.alert_on(kind);
            setting_row(ui, self.tr(en, de), "", |ui| {
                toggle_switch(ui, &mut on);
            });
            let off = &mut self.engine.settings.alerts_off;
            if on {
                off.retain(|key| key != kind.key());
            } else if !off.iter().any(|key| key == kind.key()) {
                off.push(kind.key().to_string());
            }
        }
    }

    pub(super) fn settings_page(&mut self, ui: &mut egui::Ui) {
        self.poll_folder_pick();
        // The bar with the save button sits at the bottom, the navigation at the left; the chosen section fills the rest.
        // The status bar and the navigation each sit in a metal frame, like the rest of the page.
        egui::TopBottomPanel::bottom("settings_status_bar")
            .frame(egui::Frame::none().inner_margin(egui::Margin { top: 10.0, ..egui::Margin::ZERO }))
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                framed_card(ui, |ui| self.settings_status_bar(ui));
            });
        egui::SidePanel::left("settings_navigation").exact_width(230.0).resizable(false).frame(egui::Frame::none()).show_separator_line(false).show_inside(
            ui,
            |ui| {
                framed_card(ui, |ui| {
                    ui.set_min_height((ui.available_height() - 8.0).max(0.0));
                    ui.heading(RichText::new(self.tr("Settings", "Einstellungen")).color(self.engine.heading_color()));
                    ui.add_space(8.0);
                    self.settings_nav(ui);
                });
            },
        );
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin { left: 12.0, ..egui::Margin::ZERO })).show_inside(ui, |ui| {
            self.settings_mode_note(ui);
            ui.add_space(8.0);
            // The sections scroll inside one metal frame that stays put, so no card is ever cut off at its edge; the
            // sections inside it are groups of their own (frames are not nested).
            framed_card(ui, |ui| {
                ui.set_min_height((ui.available_height() - 8.0).max(0.0));
                egui::ScrollArea::vertical().auto_shrink([false, false]).max_height((ui.available_height() - 8.0).max(0.0)).show(ui, |ui| {
                    ui.set_max_width(820.0_f32.min(ui.available_width() - 14.0));
                    match self.settings_tab {
                        SettingsTab::General => self.settings_general_tab(ui),
                        SettingsTab::Notifications => self.notifications_tab(ui),
                        SettingsTab::TradingFeatures => self.trading_features_tab(ui),
                        SettingsTab::MarketData => self.market_data_tab(ui),
                        SettingsTab::SafetyFeatures => self.safety_features_tab(ui),
                        SettingsTab::DatabaseBackup => self.database_backup_tab(ui),
                    }
                    ui.add_space(8.0);
                });
            });
        });
        self.settings_help_window(ui.ctx());
    }

    /// The help window of the setting whose "?" was clicked: what it is for and the background, in the language of the screens. It
    /// closes with its button, with Escape, or when another "?" is clicked.
    fn settings_help_window(&mut self, ctx: &egui::Context) {
        let Some(entry) = crate::widgets::open_help(ctx).and_then(|name| crate::settings_help::help_for(&name)) else { return };
        let lang = self.engine.settings.lang;
        let mut close = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let kicker = format!("{} \u{b7} {}", self.tr("Settings", "Einstellungen"), self.engine.settings_tab_name(self.settings_tab));
        let got_it = self.tr("Got it", "Verstanden");
        crate::widgets::centered_window("settings_help").id(egui::Id::new("settings_help_window")).title_bar(false).frame(egui::Frame::none()).show(
            ctx,
            |ui| {
                close |= crate::widgets::help_card(ui, &kicker, entry.title(lang), entry.text(lang), got_it);
            },
        );
        if close {
            crate::widgets::close_help(ctx);
        }
    }

    /// The line under the title: a coloured chip with the mode (Live or Paper) the settings belong to, and what that means.
    fn settings_mode_note(&mut self, ui: &mut egui::Ui) {
        let live = self.engine.link.trading_live;
        let (chip, color) = if live { (self.tr("LIVE", "LIVE"), ORANGE_WARN) } else { (self.tr("PAPER", "PAPER"), ACCENT_BLUE) };
        let text = if live {
            self.tr("These settings apply to your Live account.", "Diese Einstellungen gelten für dein Live-Konto.")
        } else {
            self.tr("These settings apply to your Test (paper money) account.", "Diese Einstellungen gelten für dein Test-Konto (Papiergeld).")
        };
        ui.horizontal(|ui| {
            egui::Frame::none().fill(color.gamma_multiply(0.22)).rounding(10.0).inner_margin(egui::vec2(8.0, 2.0)).show(ui, |ui| {
                ui.label(RichText::new(chip).small().strong().color(color));
            });
            ui.label(RichText::new(text).color(muted_text()));
        });
    }

    /// The navigation of the Settings page: one entry per section, each with its symbol.
    fn settings_nav(&mut self, ui: &mut egui::Ui) {
        let entries = [
            (SettingsTab::General, "\u{2699}"),
            (SettingsTab::Notifications, "\u{2709}"),
            (SettingsTab::TradingFeatures, "\u{26a1}"),
            (SettingsTab::MarketData, "\u{1f4ca}"),
            (SettingsTab::SafetyFeatures, "\u{1f6e1}"),
            (SettingsTab::DatabaseBackup, "\u{1f4be}"),
        ];
        for (tab, symbol) in entries {
            let label = self.engine.settings_tab_name(tab);
            if nav_item(ui, symbol, label, self.settings_tab == tab).clicked() {
                self.settings_tab = tab;
            }
            ui.add_space(2.0);
        }
    }

    /// The bar at the bottom of the Settings page: whether there are unsaved changes, the version and the Save button.
    fn settings_status_bar(&mut self, ui: &mut egui::Ui) {
        let dirty = self.settings_dirty();
        let validation_problem = self.engine.settings_input_problem();
        let problem = self.engine.settings_problem.clone().or(validation_problem).or(self.smtp_secret_problem.clone());
        let can_save = dirty || problem.is_some();
        ui.horizontal(|ui| {
            let (dot, text) = if dirty {
                (ORANGE_WARN, self.tr("Unsaved changes", "Nicht gespeicherte Änderungen"))
            } else {
                (STATUS_OK, self.tr("All changes saved", "Alle Änderungen gespeichert"))
            };
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.0, dot);
            ui.label(RichText::new(text).color(text_primary()));
            if dirty {
                ui.label(RichText::new(self.tr("You will be asked when you close the app.", "Beim Beenden wirst du gefragt.")).small().color(muted_text()));
            }
            if let Some(problem) = problem {
                ui.colored_label(STATUS_ERROR, problem);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let save_label = self.tr("Save Settings", "Einstellungen speichern");
                let button = if can_save {
                    crate::widgets::MetalButton::new(RichText::new(save_label).strong().color(Color32::WHITE)).fill(ACCENT_BLUE)
                } else {
                    crate::widgets::MetalButton::new(save_label)
                };
                if ui.add_enabled_ui(can_save, |ui| ui.add_sized([180.0, 30.0], button.rounding(8.0))).inner.clicked() {
                    self.save_settings();
                }
            });
        });
    }

    /// The General / Broker Settings section: its groups one below the other.
    fn settings_general_tab(&mut self, ui: &mut egui::Ui) {
        self.broker_setup_card(ui);
        ui.add_space(14.0);
        self.market_time_card(ui);
        ui.add_space(14.0);
        self.accounts_card(ui);
        ui.add_space(14.0);
        self.logs_card(ui);
        ui.add_space(14.0);
        self.appearance_card(ui);
        ui.add_space(14.0);
        self.news_card(ui);
        ui.add_space(14.0);
        settings_group(ui, self.tr("Data location", "Datenablage"), |ui| {
            self.storage_location_section(ui);
        });
    }

    /// The Broker Setup group: host, port, client id, how the connection is maintained, and the language of the screens.
    fn broker_setup_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Broker Setup", "Broker-Einrichtung"), |ui| {
            setting_row(ui, self.tr("IBKR TWS Host", "IBKR TWS Host"), "", |ui| {
                crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.tws_host).desired_width(160.0));
            });
            setting_row(ui, self.tr("IBKR TWS Port", "IBKR TWS Port"), "", |ui| {
                let host = self.engine.settings.tws_host.clone();
                checked_input(ui, &mut self.engine.settings.tws_port, 80.0, |text| parse_tws_endpoint(&host, text).err());
            });
            setting_row(ui, self.tr("IBKR Client ID", "IBKR Client-ID"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.settings_client_id, 80.0, |text| parse_client_id(text).err());
            });
            let maintain_label = |app: &Self, choice: MaintainConnection| -> &'static str {
                match choice {
                    MaintainConnection::Always => app.tr("Always", "Immer"),
                    MaintainConnection::MarketHours => app.tr("Market Hours", "Während der Handelszeit"),
                    MaintainConnection::Disabled => app.tr("Disabled", "Deaktiviert"),
                }
            };
            setting_row(ui, self.tr("Maintain Connection", "Verbindung aufrechterhalten"), "", |ui| {
                crate::widgets::metal_combo(ui, |ui| {
                    egui::ComboBox::from_id_salt("maintain_connection")
                        .width(180.0)
                        .selected_text(maintain_label(self, self.engine.settings.maintain_connection()))
                        .show_ui(ui, |ui| {
                            for choice in MaintainConnection::ALL {
                                let label = maintain_label(self, choice);
                                ui.selectable_value(&mut self.engine.settings.settings_maintain_connection, choice.as_str().to_string(), label);
                            }
                        })
                });
            });
            setting_row(ui, self.tr("Language", "Sprache"), "", |ui| {
                ui.horizontal(|ui| {
                    if ui.selectable_label(self.engine.settings.lang == Lang::En, "EN").clicked() {
                        self.engine.settings.lang = Lang::En;
                    }
                    if ui.selectable_label(self.engine.settings.lang == Lang::De, "DE").clicked() {
                        self.engine.settings.lang = Lang::De;
                    }
                });
            });
        });
    }

    /// The Market Time group: the 0-DTE conversion time and the market close, both shown and typed in this computer's own
    /// time zone and converted to/from New York time for storage (`local_time_picker`) - every other reader of these two
    /// settings (`StopConversion`, `market_close_hour_24`, an imported template's exit-time shift) still gets New York
    /// time, unchanged.
    fn market_time_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Market Time", "Marktzeit"), |ui| {
            setting_row(ui, self.tr("Convert 0 DTE Stops to Short", "0-DTE-Stops in Short umwandeln"), "", |ui| {
                // The row is laid out from the right: the time first, the switch to its left. While the switch is off,
                // the time cannot be changed.
                let enabled = self.engine.settings.time_flags.convert_0dte_enabled;
                ui.add_enabled_ui(enabled, |ui| {
                    self.local_time_picker(ui, "convert_0dte_time", |settings| {
                        (&mut settings.convert_0dte_hour, &mut settings.convert_0dte_minute, &mut settings.time_flags.convert_0dte_pm)
                    });
                });
                ui.add_space(8.0);
                toggle_switch(ui, &mut self.engine.settings.time_flags.convert_0dte_enabled);
            });
            setting_row(ui, self.tr("Market Close", "Marktschluss"), "", |ui| {
                self.local_time_picker(ui, "market_close_time", |settings| {
                    (&mut settings.market_close_hour, &mut settings.market_close_minute, &mut settings.time_flags.market_close_pm)
                });
            });
        });
    }

    /// A `time_picker` for a time `pick` names on `self.engine.settings` (New York time, what everything else in the app reads):
    /// shown and edited in this computer's own time zone instead, converted with `clock::convert_wall_clock` on today's
    /// date in each zone (so the daylight saving of both New York and here, as it is today, applies) right before showing
    /// it and right after an "OK" changes it - the stored value itself is New York time at every other moment.
    fn local_time_picker(&mut self, ui: &mut egui::Ui, id_salt: &str, pick: impl Fn(&mut PersistedSettings) -> (&mut String, &mut String, &mut bool)) {
        let (ny_hour, ny_minute, ny_pm) = pick(&mut self.engine.settings);
        let today_ny = self.engine.clock.new_york().date();
        let local_now = crate::widgets::hour_24(ny_hour, *ny_pm)
            .zip(ny_minute.parse::<u32>().ok())
            .and_then(|(h, m)| crate::clock::convert_wall_clock(today_ny, h, m, &chrono_tz::America::New_York, &chrono::Local));
        let (mut local_hour, mut local_minute, mut local_pm) = match local_now {
            Some((h24, m)) => {
                let (h12, pm) = crate::widgets::hour_12(h24);
                (h12, format!("{m:02}"), pm)
            }
            None => (String::new(), String::new(), false),
        };
        let before = (local_hour.clone(), local_minute.clone(), local_pm);
        time_picker(ui, id_salt, &mut local_hour, &mut local_minute, &mut local_pm);
        if (local_hour.as_str(), local_minute.as_str(), local_pm) == (before.0.as_str(), before.1.as_str(), before.2) {
            return;
        }
        let Some(converted) = crate::widgets::hour_24(&local_hour, local_pm)
            .zip(local_minute.parse::<u32>().ok())
            .and_then(|(h, m)| crate::clock::convert_wall_clock(self.engine.clock.local().date_naive(), h, m, &chrono::Local, &chrono_tz::America::New_York))
        else {
            return;
        };
        let (h12, pm) = crate::widgets::hour_12(converted.0);
        let (ny_hour, ny_minute, ny_pm) = pick(&mut self.engine.settings);
        *ny_hour = h12;
        *ny_minute = format!("{:02}", converted.1);
        *ny_pm = pm;
    }

    /// The News group: the countries whose news are loaded, and the optional address that raises the daily limit of the free
    /// translation service.
    fn news_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("News", "Nachrichten"), |ui| {
            setting_row(
                ui,
                self.tr("News from", "Nachrichten aus"),
                self.tr("The countries whose news are loaded.", "Die Länder, deren Nachrichten geladen werden."),
                |ui| {
                    ui.horizontal(|ui| {
                        for region in crate::news::Region::ALL {
                            let mut on = self.engine.news_regions().contains(&region);
                            crate::widgets::metal_checkbox(ui, &mut on, region.label());
                            self.set_news_region(region, on);
                            ui.add_space(12.0);
                        }
                    });
                },
            );
            setting_row(
                ui,
                self.tr("Contact address for the translation service (optional)", "Kontaktadresse für den Übersetzungsdienst (optional)"),
                self.tr(
                    "News that are not in the language of the screens are translated by the free service MyMemory; the text of those news is sent to it. An address of its own (not your private one) raises its daily limit and is sent to it as well. Empty: none is sent.",
                    "Nachrichten, die nicht in der Sprache der Oberfläche sind, übersetzt der kostenlose Dienst MyMemory; der Text dieser Nachrichten wird an ihn gesendet. Eine eigene Adresse (nicht deine private) erhöht sein Tageslimit und wird ebenfalls gesendet. Leer: es wird keine gesendet.",
                ),
                |ui| {
                    crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.translation_contact_email).desired_width(260.0));
                },
            );
        });
    }

    /// The Accounts group: a checkbox per account TWS has ever reported, to leave one out everywhere.
    fn accounts_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Accounts", "Konten"), |ui| {
            if self.engine.settings.known_accounts.is_empty() {
                ui.label(
                    RichText::new(self.tr("Connect to TWS once to see your accounts here.", "Einmal mit der TWS verbinden, um deine Konten hier zu sehen."))
                        .color(muted_text()),
                );
                return;
            }
            setting_row(
                ui,
                self.tr("Accounts to use", "Zu verwendende Konten"),
                self.tr(
                    "Unticked accounts are left out everywhere: the account list of Instant Order and of the schedules.",
                    "Nicht angehakte Konten erscheinen nirgends: nicht in der Kontoauswahl der Sofortorder, nicht in der der Zeitpläne.",
                ),
                |ui| {
                    ui.vertical(|ui| {
                        let mut ignored: Vec<String> =
                            self.engine.settings.settings_ignore_accounts.split(',').map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect();
                        let mut changed = false;
                        for account in self.engine.settings.known_accounts.clone() {
                            let mut used = !ignored.contains(&account);
                            if ui.checkbox(&mut used, &account).changed() {
                                changed = true;
                                if used {
                                    ignored.retain(|a| a != &account);
                                } else {
                                    ignored.push(account.clone());
                                }
                            }
                        }
                        if changed {
                            self.engine.settings.settings_ignore_accounts = ignored.join(",");
                        }
                    });
                },
            );
        });
    }

    fn open_folder_picker(&mut self, ui: &egui::Ui, target: FolderTarget, start: Option<PathBuf>, title: &'static str) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let ctx = ui.ctx().clone();
        // Keep the dialog wait off the app loop. The backend handles platform-specific UI dispatch.
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title(title);
            if let Some(dir) = start.filter(|dir| dir.is_dir()) {
                dialog = dialog.set_directory(dir);
            }
            let _ = sender.send(dialog.pick_folder());
            ctx.request_repaint();
        });
        self.folder_pick = Some(FolderPick { target, receiver });
    }

    fn poll_folder_pick(&mut self) {
        let Some(pick) = &self.folder_pick else { return };
        let chosen = match pick.receiver.try_recv() {
            Ok(chosen) => chosen,
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => return,
        };
        let Some(pick) = self.folder_pick.take() else { return };
        let Some(path) = chosen else { return };
        let Some(folder) = path.to_str() else {
            let message = self.tr("This folder path cannot be stored as text.", "Dieser Ordnerpfad kann nicht als Text gespeichert werden.").to_string();
            match pick.target {
                FolderTarget::Data => self.storage_form.dir_status = Some(message),
                FolderTarget::Logs { live } if live == self.engine.link.trading_live => self.engine.settings_problem = Some(message),
                FolderTarget::Logs { .. } => {}
            }
            return;
        };
        match pick.target {
            FolderTarget::Data => folder.clone_into(&mut self.storage_form.dir_input),
            FolderTarget::Logs { live } if live == self.engine.link.trading_live => folder.clone_into(&mut self.engine.settings.log_directory),
            FolderTarget::Logs { .. } => {}
        }
    }

    /// The Logs group: logging level, clearing and the cleanup of old log files.
    fn logs_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Logs", "Protokolle"), |ui| {
            let hint = self.tr("Blank uses the default log folder", "Leer verwendet den Standardordner");
            setting_row(ui, self.tr("Log folder", "Protokollordner"), hint, |ui| {
                let button = crate::widgets::MetalButton::new(self.tr("Choose folder...", "Ordner wählen..."));
                if ui.add_enabled(self.folder_pick.is_none(), button).clicked() {
                    let start =
                        storage::log_directory(&self.engine.settings.log_directory).ok().filter(|dir| dir.is_dir()).or_else(|| storage::app_data_dir().ok());
                    let target = FolderTarget::Logs { live: self.engine.link.trading_live };
                    self.open_folder_picker(ui, target, start, self.tr("Choose log folder", "Protokollordner auswählen"));
                }
                crate::widgets::metal_field(
                    ui,
                    egui::TextEdit::singleline(&mut self.engine.settings.log_directory).desired_width(ui.available_width().clamp(0.0, 230.0)),
                );
            });
            let (info, debug) = (self.tr("Info", "Info"), self.tr("Debug (also what TWS answered)", "Debug (auch die Antworten der TWS)"));
            setting_row(ui, self.tr("Logging Level", "Protokollierungsstufe"), "", |ui| {
                let debug_on = &mut self.engine.settings.view_flags.settings_logging_debug;
                crate::widgets::metal_combo(ui, |ui| {
                    egui::ComboBox::from_id_salt("settings_logging_level").width(260.0).selected_text(if *debug_on { debug } else { info }).show_ui(ui, |ui| {
                        ui.selectable_value(debug_on, false, info);
                        ui.selectable_value(debug_on, true, debug);
                    })
                });
            });
            setting_row(ui, self.tr("Clear Logs", "Protokolle löschen"), "", |ui| {
                if ui.add(crate::widgets::MetalButton::new(self.tr("Clear Logs", "Protokolle löschen"))).clicked() {
                    self.ui_state.confirm_clear_logs = true;
                }
            });
            setting_row(ui, self.tr("Clean up old log files", "Alte Protokolldateien bereinigen"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.view_flags.settings_clean_logs);
            });
            setting_row(ui, self.tr("Cleanup Interval (days)", "Bereinigungsintervall (Tage)"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.settings_cleanup_interval, 70.0, |text| NumberField::CleanupDays.parse(text).err());
            });
        });
    }

    /// The Appearance group: grid font size, mobile grid and UI mode.
    fn appearance_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Appearance", "Darstellung"), |ui| {
            setting_row(ui, self.tr("Grid Font Size", "Schriftgröße (Tabellen)"), "", |ui| {
                crate::widgets::metal_combo(ui, |ui| {
                    egui::ComboBox::from_id_salt("grid_font_size").width(80.0).selected_text(self.engine.settings.settings_grid_font.clone()).show_ui(
                        ui,
                        |ui| {
                            for size in ["12", "13", "14", "16", "18"] {
                                ui.selectable_value(&mut self.engine.settings.settings_grid_font, size.to_string(), size);
                            }
                        },
                    )
                });
            });
            setting_row(ui, self.tr("Mobile Friendly Grid", "Mobilfreundliche Tabellen"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.misc_flags.settings_mobile_grid);
            });
            setting_row(
                ui,
                self.tr("UI mode", "Oberflächenmodus"),
                self.tr(
                    "Light shows only the most important pages: Dashboard, Instant Order, Trade Templates, Schedules, News, Logs and Settings.",
                    "Light zeigt nur die wichtigsten Seiten: Übersicht, Sofortorder, Trade-Vorlagen, Zeitpläne, Nachrichten, Protokolle und Einstellungen.",
                ),
                |ui| {
                    let light = self.engine.settings.light_mode;
                    crate::widgets::metal_combo(ui, |ui| {
                        egui::ComboBox::from_id_salt("ui_mode").width(120.0).selected_text(ui_mode_name(light)).show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.engine.settings.light_mode, true, ui_mode_name(true));
                            ui.selectable_value(&mut self.engine.settings.light_mode, false, ui_mode_name(false));
                        })
                    });
                },
            );
        });
    }

    /// The folder of the database, the logs and everything else: shows the folder in use and lets
    /// the user pick another one (typed, or with the system's folder dialog). The new folder takes
    /// effect at the next start; the current data can be copied into it.
    fn storage_location_section(&mut self, ui: &mut egui::Ui) {
        ui.label(self.tr("Database and log file storage location:", "Speicherort für Datenbank und Protokolldateien:"));
        let location = storage::data_location().ok();
        let in_use = location.as_ref().map(|l| l.dir.display().to_string()).unwrap_or_default();
        ui.monospace(&in_use);
        if storage::portable_dir().is_some() {
            ui.label(
                RichText::new(self.tr(
                    "Portable mode: the data lies next to the program (portable.txt).",
                    "Portabler Modus: die Daten liegen neben dem Programm (portable.txt).",
                ))
                .small()
                .color(muted_text()),
            );
        }
        if let Some(reason) = location.as_ref().and_then(|l| l.fallback.clone()) {
            ui.colored_label(ORANGE_WARN, reason);
        }
        if self.storage_form.dir_input.is_empty() && self.folder_pick.is_none() && self.storage_form.dir_status.is_none() {
            self.storage_form.dir_input.clone_from(&in_use);
        }
        ui.add_space(4.0);
        ui.label(self.tr("New folder (takes effect at the next start):", "Neuer Ordner (gilt ab dem nächsten Start):"));
        ui.horizontal(|ui| {
            crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.storage_form.dir_input).desired_width(380.0));
            let picking = self.folder_pick.is_some();
            if ui.add_enabled(!picking, crate::widgets::MetalButton::new(self.tr("Choose folder...", "Ordner wählen..."))).clicked() {
                let start = PathBuf::from(self.storage_form.dir_input.trim());
                self.open_folder_picker(ui, FolderTarget::Data, Some(start), self.tr("Choose data folder", "Datenordner auswählen"));
            }
        });
        let copy_label = self.tr("Copy the current data into the new folder", "Aktuelle Daten in den neuen Ordner kopieren");
        crate::widgets::metal_checkbox(ui, &mut self.storage_form.copy_data, copy_label);
        ui.horizontal(|ui| {
            if ui.add(crate::widgets::MetalButton::new(self.tr("Use this folder", "Diesen Ordner verwenden"))).clicked() {
                self.apply_storage_folder(Some(PathBuf::from(self.storage_form.dir_input.trim())));
            }
            if ui.add(crate::widgets::MetalButton::new(self.tr("Back to the default folder", "Zurück zum Standardordner"))).clicked() {
                self.apply_storage_folder(None);
            }
        });
        if let Some(status) = &self.storage_form.dir_status {
            ui.label(status);
        }
    }

    /// Remembers `folder` (`None` = the default) as the storage folder for the next start, after
    /// copying the current data into it when asked. The running session keeps using its folder.
    #[allow(clippy::needless_pass_by_value)] // the caller builds the path from a field of `self`
    fn apply_storage_folder(&mut self, folder: Option<PathBuf>) {
        let de = self.engine.german();
        let Some(current) = storage::data_location().ok() else {
            self.storage_form.dir_status = Some(self.tr("The current storage folder is unknown.", "Der aktuelle Speicherordner ist unbekannt.").to_string());
            return;
        };
        let target = folder.clone().unwrap_or_else(|| current.default_dir.clone());
        let result = (|| -> std::io::Result<usize> {
            storage::check_data_dir(&target)?;
            let copied = if self.storage_form.copy_data && target != current.dir { storage::copy_data(&current.dir, &target)? } else { 0 };
            storage::choose_data_dir(folder.as_deref())?;
            Ok(copied)
        })();
        self.storage_form.dir_status = Some(match result {
            Ok(copied) => {
                let message = format!(
                    "{} {}{}",
                    if de { "Gespeichert. Ab dem nächsten Start gilt:" } else { "Saved. From the next start on:" },
                    target.display(),
                    if copied > 0 { format!(" ({copied} {})", if de { "Dateien kopiert" } else { "files copied" }) } else { String::new() }
                );
                self.log(&message);
                message
            }
            Err(error) => {
                let message = format!("{} {}: {error}", if de { "Nicht geändert -" } else { "Not changed -" }, target.display());
                self.log(&message);
                message
            }
        });
    }

    /// The SMTP part of the notification settings: the server, the login, the STARTTLS switch, the sample email and its outcome.
    fn smtp_settings_row(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(RichText::new(self.tr("SMTP (for sending)", "SMTP (zum Versenden)")).strong());
        setting_row(ui, self.tr("Host", "Host"), "", |ui| {
            crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.smtp_host).desired_width(200.0));
        });
        setting_row(ui, self.tr("Port", "Port"), "", |ui| {
            let host = self.engine.settings.smtp_host.clone();
            checked_input(ui, &mut self.engine.settings.smtp_port, 80.0, |text| smtp_port_problem(&host, text));
        });
        setting_row(ui, self.tr("Username", "Benutzername"), "", |ui| {
            crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.smtp_username).desired_width(220.0));
        });
        setting_row(ui, self.tr("Password", "Passwort"), "", |ui| {
            crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.smtp_password).password(true).desired_width(220.0));
        });
        setting_row(ui, self.tr("STARTTLS", "STARTTLS"), "", |ui| {
            toggle_switch(ui, &mut self.engine.settings.mail_flags.smtp_use_tls);
        });
        ui.add_space(10.0);
        if ui.add(crate::widgets::MetalButton::new(self.tr("Send Sample Notification Email", "Beispiel-Benachrichtigung per E-Mail senden"))).clicked() {
            self.engine.notify_trade_event(
                "sample",
                self.tr("This is a sample notification from TradePilot.", "Dies ist eine Beispiel-Benachrichtigung von TradePilot."),
                true,
                false,
            );
        }
        if let Some(status) = &self.ui_state.mail_status {
            ui.colored_label(
                if status.starts_with("Notification email sent") {
                    STATUS_OK
                } else if status.starts_with("Sending") {
                    muted_text()
                } else {
                    STATUS_ERROR
                },
                status.as_str(),
            );
        }
    }

    /// Settings > Notifications. "Send Sample" sends at once with what is in the fields at the moment of the click; Save Settings keeps
    /// it. "Entry filled" fires when TWS reports an order of this app filled, "Stop filled / closed" when a trade ends by its stop, its
    /// profit target or a close order.
    fn notifications_tab(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Email", "E-Mail"), |ui| {
            setting_row(ui, self.tr("Notification Email Address", "Benachrichtigungs-E-Mail-Adresse"), "", |ui| {
                crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.notification_email).desired_width(260.0));
            });
            setting_row(ui, self.tr("Entry filled", "Trade eröffnet"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.notify_flags.notify_trade_opened_email);
            });
            setting_row(ui, self.tr("Stop filled / closed", "Trade gestoppt/geschlossen"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.notify_flags.notify_trade_stopped_email);
            });
            self.smtp_settings_row(ui);
        });
        ui.add_space(14.0);

        settings_group(ui, self.tr("Webhook", "Webhook"), |ui| {
            setting_row(ui, self.tr("Notification Webhook URL", "Benachrichtigungs-Webhook-URL"), "", |ui| {
                crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.notification_webhook_url).desired_width(320.0));
            });
            if crate::http_error::plain_text_to_another_computer(&self.engine.settings.notification_webhook_url) {
                ui.label(
                    RichText::new(self.tr(
                        "http:// sends the trade messages unencrypted to the other computer. Use https:// if the receiver supports it.",
                        "http:// sendet die Trade-Meldungen unverschl\u{fc}sselt an den anderen Rechner. Unterst\u{fc}tzt der Empf\u{e4}nger https://, besser das verwenden.",
                    ))
                    .small()
                    .color(ORANGE_WARN),
                );
            }
            setting_row(ui, self.tr("Entry filled", "Trade eröffnet"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.notify_flags.notify_trade_opened_webhook);
            });
            setting_row(ui, self.tr("Stop filled / closed", "Trade gestoppt/geschlossen"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.mail_flags.notify_trade_stopped_webhook);
            });
            ui.add_space(10.0);
            if ui.add(crate::widgets::MetalButton::new(self.tr("Send Sample Notification Webhook", "Beispiel-Benachrichtigung per Webhook senden"))).clicked() {
                self.engine.notify_trade_event(
                    "sample",
                    self.tr("This is a sample notification from TradePilot.", "Dies ist eine Beispiel-Benachrichtigung von TradePilot."),
                    false,
                    true,
                );
            }
        });
        ui.add_space(14.0);

        // Alerts go out by email and by webhook alike, each channel as set up above.
        settings_group(ui, self.tr("Alerts", "Warnmeldungen"), |ui| {
            setting_row(ui, self.tr("Missing Stop Notifications", "Benachrichtigungen bei fehlendem Stop"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.alert_flags.missing_stop_notifications_enabled);
            });
            setting_row(ui, self.tr("High Slippage Notifications", "Benachrichtigungen bei hoher Slippage"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.alert_flags.high_slippage_notifications_enabled);
            });
            setting_row(ui, self.tr("% Slippage to Notify", "% Slippage f\u{fc}r Benachrichtigung"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.high_slippage_pct, 80.0, |text| NumberField::HighSlippage.parse(text).err());
            });
            self.alert_reason_rows(ui);
        });
    }

    /// Settings > Trading Features. The stop conversions act through `stop_conversion`, the full stop split through `stop_split`, the
    /// daily profit target through `alerts`.
    fn trading_features_tab(&mut self, ui: &mut egui::Ui) {
        self.webhook_settings_card(ui);
        ui.add_space(14.0);

        settings_group(ui, self.tr("Leftover Long Behavior", "Verhalten bei übrigen Longs"), |ui| {
            setting_row(
                ui,
                self.tr("Default for new templates", "Vorgabe für neue Templates"),
                self.tr(
                    "After a stop that buys back only the shorts: Ignore leaves the long in the account (a later trade can reuse it), Sell sells it at market if it has a bid. Each template can say otherwise.",
                    "Nach einem Stop, der nur die Shorts zurückkauft: Ignore lässt den Long im Konto (ein späterer Trade kann ihn wiederverwenden), Sell verkauft ihn per Market, wenn er einen Bid hat. Jedes Template kann es anders festlegen.",
                ),
                |ui| {
                    let selected = self.engine.settings.long_strike_reuse().as_str();
                    crate::widgets::metal_combo(ui, |ui| egui::ComboBox::from_id_salt("default_leftover_long").width(120.0).selected_text(selected).show_ui(ui, |ui| {
                        for choice in LongStrikeReuse::ALL {
                            ui.selectable_value(&mut self.engine.settings.long_strike_reuse, choice.as_str().to_string(), choice.as_str());
                        }
                    }));
                },
            );
        });
        ui.add_space(14.0);

        settings_group(ui, self.tr("IronFly/IronCondor - Full Stop Split", "IronFly/IronCondor - Full-Stop-Split"), |ui| {
            setting_row(
                ui,
                self.tr("Split short stops on IF and IC-Full", "Short-Stops bei IF und IC-Full aufteilen"),
                self.tr(
                    "IronFly, IronCondor-Full and ShortStrangle with a Short stop: once the bid of a short is at the price set here or below (market open), the trade becomes one trade per side, each with its own stop and target",
                    "IronFly, IronCondor-Full und ShortStrangle mit Short-Stop: sobald der Bid eines Shorts beim hier eingestellten Preis oder darunter liegt (Markt offen), wird der Trade zu einem Trade je Seite, jeder mit eigenem Stop und Ziel",
                ),
                |ui| {
                    toggle_switch(ui, &mut self.engine.settings.convert_flags.iron_fly_stop_split_enabled);
                },
            );
            setting_row(ui, self.tr("Bid price to trigger split", "Bid-Preis zum Ausl\u{f6}sen des Splits"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.iron_fly_stop_split_price, 80.0, |text| NumberField::SplitPrice.parse(text).err());
            });
        });
        ui.add_space(14.0);

        self.stop_management_card(ui);
        ui.add_space(14.0);

        settings_group(ui, self.tr("Daily Profit Target", "T\u{e4}gliches Gewinnziel"), |ui| {
            ui.label(
                RichText::new(self.tr(
                    "Cancel the waiting entries and send a notification when today's profit reaches the target (0 = off)",
                    "Wartende Eintr\u{e4}ge stornieren und eine Meldung senden, wenn der Tagesgewinn das Ziel erreicht (0 = aus)",
                ))
                .color(muted_text()),
            );
            setting_row(ui, self.tr("Target Profit", "Zielgewinn"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.daily_profit_target, 100.0, |text| NumberField::DailyProfitTarget.parse(text).err());
            });
            setting_row(ui, self.tr("Delay Seconds", "Verz\u{f6}gerung (Sek.)"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.daily_profit_target_delay_seconds, 80.0, |text| NumberField::ProfitTargetDelay.parse(text).err());
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(self.tr(
                    "The open trades are not closed by this: they keep their stops and profit targets. Please review them yourself.",
                    "Offene Trades werden dabei nicht geschlossen: sie behalten Stop und Profit Target. Bitte pr\u{fc}fe sie selbst.",
                ))
                .small()
                .color(muted_text()),
            );
        });
        ui.add_space(14.0);

        settings_group(ui, self.tr("Net Liquidity Override", "Net-Liquidity-\u{dc}berschreibung"), |ui| {
            setting_row(
                ui,
                self.tr("Amount", "Betrag"),
                self.tr(
                    "The account value TradePilot uses for a schedule sized as a percent of the account, instead of the value TWS reports. 0 or empty: use what TWS reports.",
                    "Der Kontowert, den TradePilot f\u{fc}r einen Zeitplan verwendet, der als Prozentsatz des Kontos bemessen ist, statt des von der TWS gemeldeten Werts. 0 oder leer: den von der TWS gemeldeten Wert verwenden.",
                ),
                |ui| {
                    checked_input(ui, &mut self.engine.settings.net_liquidity_override, 100.0, |text| NumberField::NetLiquidityOverride.parse(text).err());
                },
            );
        });
    }

    /// The Stop Management group of the Trading Features section.
    fn stop_management_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Stop Management", "Stop-Verwaltung"), |ui| {
            setting_row(ui, self.tr("Convert Short Stop to Vertical", "Short-Stop in Vertical umwandeln"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.convert_flags.convert_short_to_vertical_enabled);
            });
            setting_row(ui, self.tr("Convert Vertical Stop to Short", "Vertical-Stop in Short umwandeln"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.convert_flags.convert_vertical_to_short_enabled);
            });
            setting_row(ui, self.tr("Convert Vertical to Short bid price", "Bid-Preis f\u{fc}r Vertical-zu-Short"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.convert_vertical_to_short_price, 80.0, |text| NumberField::VerticalToShortPrice.parse(text).err());
                if self.engine.settings.convert_flags.convert_vertical_to_short_enabled
                    && NumberField::VerticalToShortPrice.value(&self.engine.settings).is_err()
                {
                    ui.label(
                        RichText::new(self.tr("Not a number of 0 or more - no conversion", "Keine Zahl ab 0 - keine Umwandlung"))
                            .small()
                            .color(crate::widgets::STATUS_ERROR),
                    );
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(self.tr(
                    "Credit trades only. The stop keeps its price; it is cancelled and placed again on the new legs. Vertical to Short: a long without a bid, or with one at the price or below, leaves the stop. Short to Vertical: the long comes back at a bid of 0.10 or more and at least 0.05 above the price, before the 0-DTE time. A conversion after which the stop would fire at once is held back.",
                    "Nur Credit-Trades. Der Stop beh\u{e4}lt seinen Preis; er wird storniert und auf den neuen Beinen neu platziert. Vertical zu Short: ein Long ohne Bid oder mit Bid zum Preis oder darunter verl\u{e4}sst den Stop. Short zu Vertical: der Long kommt ab einem Bid von 0,10 und mindestens 0,05 \u{fc}ber dem Preis zur\u{fc}ck, vor der 0-DTE-Zeit. Eine Umwandlung, nach der der Stop sofort ausl\u{f6}sen w\u{fc}rde, unterbleibt.",
                ))
                .small()
                .color(muted_text()),
            );
        });
    }

    /// Settings > Market Data. TWS is the sole source; there is no vendor-hosted feed.
    /// Configure Symbols is a real, user-maintained list (starts empty - no row is ever
    /// invented), and the Dashboard Ticker Display dropdowns only offer symbols actually in it.
    fn market_data_tab(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Market Data Settings - Source", "Marktdaten-Einstellungen - Quelle"), |ui| {
            ui.label(
                RichText::new(self.tr(
                    "Prices are provided by TWS; the required Interactive Brokers market data subscriptions must be active.",
                    "Die Kurse kommen von der TWS; die erforderlichen Marktdaten-Abonnements bei Interactive Brokers müssen aktiv sein.",
                ))
                .color(muted_text()),
            );
        });
        ui.add_space(14.0);

        self.symbol_configs_card(ui);
        ui.add_space(14.0);

        settings_group(ui, self.tr("Dashboard Ticker Display", "Dashboard-Ticker-Anzeige"), |ui| {
            if self.engine.settings.symbol_configs.is_empty() {
                ui.label(
                    egui::RichText::new(self.tr(
                        "Configure symbols first - the dropdowns only offer configured symbols.",
                        "Zuerst Symbole konfigurieren - die Auswahl bietet nur konfigurierte Symbole an.",
                    ))
                    .small()
                    .color(placeholder_color()),
                );
            }
            let configs = &self.engine.settings.symbol_configs;
            setting_row(ui, self.tr("Price Symbol", "Preis-Symbol"), "", |ui| {
                symbol_combo(ui, "ticker_price_symbol", &mut self.engine.settings.ticker_price_symbol, "-", configs);
            });
            setting_row(ui, self.tr("Delta Symbol", "Delta-Symbol"), "", |ui| {
                // Same fallback the dashboard uses when no delta symbol is chosen.
                symbol_combo(ui, "ticker_delta_symbol", &mut self.engine.settings.ticker_delta_symbol, "SPX", configs);
            });
        });
    }

    /// The configured symbols as a list: a click selects one, Edit (or a double-click) loads it into the
    /// fields below, Delete removes it.
    fn symbol_configs_list(&mut self, ui: &mut egui::Ui) {
        let configs = self.engine.settings.symbol_configs.clone();
        let position = self.settings_selection.symbol.as_ref().and_then(|symbol| configs.iter().position(|c| &c.symbol == symbol));
        let selected = position.and_then(|index| configs.get(index)).cloned();
        if ui.add_enabled(selected.is_some(), crate::widgets::MetalButton::new(self.tr("Delete", "L\u{f6}schen"))).clicked() {
            if let Some(config) = &selected {
                self.engine.settings.symbol_configs.retain(|c| c.symbol != config.symbol);
                self.settings_selection.symbol = None;
                self.save_symbol_configs();
            }
        }
        ui.add_space(4.0);
        let columns = [TableColumn::new("Symbol", 1.0, false)];
        let rows: Vec<Vec<TableCell>> = configs.iter().map(|c| vec![TableCell::new(c.symbol.clone())]).collect();
        let clicks = data_table_rows(ui, "symbol_configs_table", &columns, &rows, position);
        self.settings_selection.symbol = next_selection(self.settings_selection.symbol.take(), clicks, |index| configs.get(index).map(|c| c.symbol.clone()));
    }

    /// The backups as a list: a click selects one, Restore loads its settings.
    fn backups_list(&mut self, ui: &mut egui::Ui, backups: &[crate::storage::BackupInfo]) {
        let position = self.settings_selection.backup.as_ref().and_then(|name| backups.iter().position(|b| &b.file_name == name));
        let selected = position.and_then(|index| backups.get(index));
        ui.horizontal(|ui| {
            if ui.add_enabled(selected.is_some(), crate::widgets::MetalButton::new(self.tr("Restore", "Wiederherstellen"))).clicked() {
                if let Some(backup) = selected {
                    self.restore_backup_file(backup);
                }
            }
            if ui.add_enabled(selected.is_some(), crate::widgets::MetalButton::new(self.tr("Delete", "L\u{f6}schen"))).clicked() {
                self.ui_state.confirm_delete_backup = selected.map(|b| b.file_name.clone());
            }
        });
        if let Some(name) = self.ui_state.confirm_delete_backup.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} {name}?", self.tr("Really delete the backup", "Backup wirklich l\u{f6}schen:"))).color(ORANGE_WARN));
                if ui.add(crate::widgets::MetalButton::new(self.tr("Yes, delete", "Ja, l\u{f6}schen"))).clicked() {
                    if let Some(backup) = backups.iter().find(|b| b.file_name == name) {
                        self.delete_backup_file(backup);
                    }
                    self.ui_state.confirm_delete_backup = None;
                }
                if ui.add(crate::widgets::MetalButton::new(self.tr("Cancel", "Abbrechen"))).clicked() {
                    self.ui_state.confirm_delete_backup = None;
                }
            });
        }
        if let Some((text, problem)) = &self.ui_state.backup_status {
            ui.add_space(4.0);
            ui.label(RichText::new(text).color(if *problem { ORANGE_WARN } else { STATUS_OK }));
        }
        ui.add_space(4.0);
        let columns = [TableColumn::new("File", 3.0, false), TableColumn::new("Backup Date", 2.0, false), TableColumn::new("Size", 1.0, true)];
        let rows: Vec<Vec<TableCell>> = backups
            .iter()
            .map(|b| vec![TableCell::new(b.file_name.clone()), TableCell::new(b.modified.clone()), TableCell::new(format!("{} KB", b.size_bytes / 1024))])
            .collect();
        let clicks = data_table_rows(ui, "backups_table", &columns, &rows, position);
        self.settings_selection.backup = next_selection(self.settings_selection.backup.take(), clicks, |index| backups.get(index).map(|b| b.file_name.clone()));
    }

    /// "Restore": lays the backup over the settings in use and says how it went, also where the backup does not fit this version.
    fn restore_backup_file(&mut self, backup: &crate::storage::BackupInfo) {
        let current = self.engine.current_settings();
        let status = match storage::restore_backup(&backup.path, &current) {
            Ok(restored) => {
                let (text, problem) = restore_message(&backup.file_name, &restored, self.engine.german());
                self.log(&format!(
                    "Restored settings from {} (missing: {:?}, unknown: {:?}, unusable: {:?})",
                    backup.file_name, restored.missing, restored.unknown, restored.unusable
                ));
                self.engine.apply_settings(restored.settings);
                (text, problem)
            }
            Err(error) => {
                self.log(&format!("Could not restore backup {}: {error}", backup.file_name));
                let text = if self.engine.german() {
                    format!("Backup {} NICHT wiederhergestellt: {error}. Die Einstellungen sind unver\u{e4}ndert.", backup.file_name)
                } else {
                    format!("Backup {} NOT restored: {error}. The settings are unchanged.", backup.file_name)
                };
                (text, true)
            }
        };
        self.ui_state.backup_status = Some(status);
    }

    /// Deletes a backup after its confirmation and says so.
    fn delete_backup_file(&mut self, backup: &crate::storage::BackupInfo) {
        let de = self.engine.german();
        let status = match storage::delete_backup(&backup.path) {
            Ok(()) => {
                self.log(&format!("Backup deleted: {}", backup.file_name));
                self.settings_selection.backup = None;
                (if de { format!("Backup {} gel\u{f6}scht.", backup.file_name) } else { format!("Backup {} deleted.", backup.file_name) }, false)
            }
            Err(error) => {
                self.log(&format!("Could not delete backup {}: {error}", backup.file_name));
                (
                    if de {
                        format!("Backup {} NICHT gel\u{f6}scht: {error}", backup.file_name)
                    } else {
                        format!("Backup {} NOT deleted: {error}", backup.file_name)
                    },
                    true,
                )
            }
        };
        self.ui_state.backup_status = Some(status);
    }

    /// The card to configure the symbols of the market data.
    fn symbol_configs_card(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Market Data Settings - Configure Symbols", "Marktdaten-Einstellungen - Symbole konfigurieren"), |ui| {
            ui.colored_label(
                muted_text(),
                self.tr(
                    "The option chains of these symbols are followed; SPX always. Expiries and strikes are chosen on the Quotes page.",
                    "Die Optionsketten dieser Symbole werden verfolgt, SPX immer. Verfallstag und Strikes w\u{e4}hlst du auf der Kursseite.",
                ),
            );
            if !self.engine.settings.symbol_configs.is_empty() {
                self.symbol_configs_list(ui);
            }
            ui.add_space(12.0);
            setting_row(ui, self.tr("Symbol", "Symbol"), "", |ui| {
                crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.new_symbol).desired_width(100.0));
            });
            ui.add_space(10.0);
            if ui.add(crate::widgets::MetalButton::new(self.tr("Add Symbol", "Symbol hinzuf\u{fc}gen"))).clicked() {
                let symbol = self.new_symbol.trim().to_uppercase();
                if !symbol.is_empty() && !self.engine.settings.symbol_configs.iter().any(|s| s.symbol == symbol) {
                    self.engine.settings.symbol_configs.push(SymbolConfig { symbol });
                    self.save_symbol_configs();
                }
                self.new_symbol.clear();
            }
        });
    }

    /// Settings > Safety Features. The "Trade Beyond Stop" warning (`alerts.rs`) is always sent after 60 seconds; closing the trade
    /// beyond its stop is an extra step with its own percent and wait.
    fn safety_features_tab(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Safety Features", "Sicherheitsfunktionen"), |ui| {
            setting_row(
                ui,
                self.tr("Close trade on stop margin rejection", "Trade bei Margin-Ablehnung des Stops schlie\u{df}en"),
                self.tr(
                    "TWS refused the stop for margin: the trade is closed at market",
                    "Die TWS lehnt den Stop wegen Margin ab: der Trade wird per Market geschlossen",
                ),
                |ui| {
                    toggle_switch(ui, &mut self.engine.settings.stop_flags.close_on_stop_margin_rejection);
                },
            );
            setting_row(
                ui,
                self.tr("Close trade beyond stop price", "Trade jenseits des Stop-Preises schlie\u{df}en"),
                self.tr(
                    "Off = warning only (always sent after 60 seconds). On = also closed once the cost to close stays the percent above the stop for the wait",
                    "Aus = nur Warnung (kommt immer nach 60 Sekunden). An = zus\u{e4}tzlich geschlossen, wenn der Schlie\u{df}preis die Wartezeit lang um den Prozentsatz \u{fc}ber dem Stop liegt",
                ),
                |ui| {
                    toggle_switch(ui, &mut self.engine.settings.stop_flags.close_beyond_stop_enabled);
                },
            );
            setting_row(ui, self.tr("% Beyond Stop", "% jenseits des Stops"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.close_beyond_stop_pct, 80.0, |text| NumberField::BeyondStopPercent.parse(text).err());
            });
            setting_row(ui, self.tr("Wait (seconds)", "Warten (Sek.)"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.close_beyond_stop_wait_seconds, 80.0, |text| NumberField::BeyondStopWait.parse(text).err());
            });
            setting_row(ui, self.tr("Close Order Type", "Order-Typ zum Schlie\u{df}en"), "", |ui| {
                let market = self.engine.settings.stop_flags.close_beyond_stop_market_order;
                ui.label(if market { self.tr("Market", "Market") } else { self.tr("Limit", "Limit") });
                toggle_switch(ui, &mut self.engine.settings.stop_flags.close_beyond_stop_market_order);
            });
            setting_row(
                ui,
                self.tr("Retry trade entry on margin rejection", "Trade-Eintrag bei Margin-Ablehnung wiederholen"),
                self.tr(
                    "On = sent again up to 3 times, 20 seconds apart. Off = cancel the trade",
                    "An = bis zu 3-mal erneut gesendet, im Abstand von 20 Sekunden. Aus = Trade abbrechen",
                ),
                |ui| {
                    toggle_switch(ui, &mut self.engine.settings.alert_flags.retry_on_margin_rejection);
                },
            );
        });
        ui.add_space(14.0);
        settings_group(ui, self.tr("Risk Limits", "Risikogrenzen"), |ui| {
            ui.label(
                RichText::new(self.tr(
                    "Checked for every order that opens a position; orders that close or protect one are never held up. 0 or empty = no limit.",
                    "Geprüft bei jeder Order, die eine Position eröffnet; Orders, die schließen oder absichern, werden nie aufgehalten. 0 oder leer = keine Grenze.",
                ))
                .small()
                .color(muted_text()),
            );
            setting_row(ui, self.tr("Max. open contracts per symbol", "Max. offene Kontrakte je Symbol"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.risk_max_contracts_per_symbol, 80.0, |text| NumberField::MaxContractsPerSymbol.parse(text).err());
            });
            setting_row(ui, self.tr("Daily loss limit ($)", "Tagesverlust-Grenze ($)"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.risk_max_daily_loss, 100.0, |text| NumberField::MaxDailyLoss.parse(text).err());
            });
            setting_row(ui, self.tr("Max. new orders per minute", "Max. neue Orders pro Minute"), "", |ui| {
                checked_input(ui, &mut self.engine.settings.risk_max_orders_per_minute, 80.0, |text| NumberField::MaxOrdersPerMinute.parse(text).err());
            });
            setting_row(
                ui,
                self.tr("Max. contracts per order (live account)", "Max. Kontrakte je Order (Live-Konto)"),
                self.tr(
                    "The hard cap for a live account, regardless of the limit above; a paper account is not affected.",
                    "Die feste Obergrenze für ein Live-Konto, unabhängig von der Grenze oben; ein Paper-Konto ist davon nicht betroffen.",
                ),
                |ui| {
                    crate::widgets::metal_slider(ui, &mut self.engine.settings.risk_max_contracts_live, 1..=10);
                },
            );
        });
    }

    /// Settings > Database Backup: the daily backup and the CSV export, "Backup Now", and the backups in the backups folder with
    /// Restore and Delete.
    fn database_backup_tab(&mut self, ui: &mut egui::Ui) {
        settings_group(ui, self.tr("Daily Database Backup", "T\u{e4}gliches Datenbank-Backup"), |ui| {
            setting_row(ui, self.tr("Daily Backups Enabled", "T\u{e4}gliche Backups aktiviert"), "", |ui| {
                toggle_switch(ui, &mut self.engine.settings.misc_flags.daily_backup_enabled);
            });
            setting_row(ui, self.tr("Computer Name", "Computername"), "", |ui| {
                crate::widgets::metal_field(ui, egui::TextEdit::singleline(&mut self.engine.settings.backup_machine_name).desired_width(200.0));
            });
        });
        ui.add_space(14.0);

        settings_group(ui, self.tr("Daily CSV Export", "Täglicher CSV-Export"), |ui| {
            setting_row(
                ui,
                self.tr("Export the trades of the day after the market close", "Trades des Tages nach Handelsschluss exportieren"),
                self.tr(
                    "Writes TradePilot-Trades-<date>.csv to the exports folder of the mode (the same columns as Export to CSV on the Reports page).",
                    "Schreibt TradePilot-Trades-<Datum>.csv in den Ordner exports des Modus (dieselben Spalten wie Als CSV exportieren bei den Berichten).",
                ),
                |ui| {
                    toggle_switch(ui, &mut self.engine.settings.daily_csv_export);
                },
            );
        });
        ui.add_space(14.0);

        settings_group(ui, self.tr("Instant Database Backup", "Sofortiges Datenbank-Backup"), |ui| {
            setting_row(ui, self.tr("One-time instant backup.", "Einmaliges Sofort-Backup."), "", |ui| {
                if ui.add(crate::widgets::MetalButton::new(self.tr("Backup Now", "Jetzt sichern"))).clicked() {
                    let settings = self.engine.current_settings();
                    match write_backup(&settings) {
                        Ok(path) => self.log(&format!("Backup written to {}", path.display())),
                        Err(error) => self.log(&format!("Could not write backup: {error}")),
                    }
                }
            });
        });
        ui.add_space(14.0);

        settings_group(ui, self.tr("Available Backups", "Verf\u{fc}gbare Backups"), |ui| match list_backups() {
            Ok(backups) if backups.is_empty() => {
                ui.colored_label(muted_text(), self.tr("No backups yet.", "Noch keine Backups."));
            }
            Ok(backups) => self.backups_list(ui, &backups),
            Err(error) => {
                ui.colored_label(crate::theme::negative_text(), format!("Could not list backups: {error}"));
            }
        });
    }
}

/// What the page says after a restore, and whether it is a warning: restored, and - if the backup is of another version - which
/// settings kept their current value and which entries were left out. The restored settings still have to be saved.
fn restore_message(file: &str, restored: &crate::storage::Restored, de: bool) -> (String, bool) {
    use std::fmt::Write as _;
    let mut text = if de {
        format!("Backup {file} wiederhergestellt. Mit \u{201e}Einstellungen speichern\u{201c} behalten, sonst gilt es nur bis zum Beenden.")
    } else {
        format!("Backup {file} restored. Click \"Save Settings\" to keep it, else it lasts only until the app is closed.")
    };
    if restored.exact() {
        return (text, false);
    }
    text.push_str(if de {
        " Das Backup stammt von einer anderen Version, die Einstellungen haben sich seither ge\u{e4}ndert:"
    } else {
        " The backup is from another version; the settings have changed since:"
    });
    let parts = [
        (&restored.missing, "not in the backup, they keep their current value", "nicht im Backup, sie behalten ihren aktuellen Wert"),
        (&restored.unusable, "do not fit any more, they keep their current value", "passen nicht mehr, sie behalten ihren aktuellen Wert"),
        (&restored.unknown, "unknown to this version, left out", "dieser Version unbekannt, weggelassen"),
    ];
    for (names, en, german) in parts {
        if !names.is_empty() {
            let _ = write!(text, " {} {} ({}).", names.len(), if de { german } else { en }, names.join(", "));
        }
    }
    (text, true)
}

/// A text field of a setting, framed red with the reason on hover while `problem` finds something wrong with its text.
fn checked_input(ui: &mut egui::Ui, text: &mut String, width: f32, problem: impl FnOnce(&str) -> Option<String>) {
    let response = crate::widgets::metal_field(ui, egui::TextEdit::singleline(text).desired_width(width));
    if let Some(problem) = problem(text) {
        ui.painter().rect_stroke(response.rect, 3.0, egui::Stroke::new(1.5_f32, STATUS_ERROR));
        response.on_hover_text(problem);
    }
}

impl Engine {
    /// The name of a section of the Settings page.
    fn settings_tab_name(&self, tab: SettingsTab) -> &'static str {
        match tab {
            SettingsTab::General => self.tr("General / Broker", "Allgemein / Broker"),
            SettingsTab::Notifications => self.tr("Notifications", "Benachrichtigungen"),
            SettingsTab::TradingFeatures => self.tr("Trading Features", "Handelsfunktionen"),
            SettingsTab::MarketData => self.tr("Market Data", "Marktdaten"),
            SettingsTab::SafetyFeatures => self.tr("Safety Features", "Sicherheitsfunktionen"),
            SettingsTab::DatabaseBackup => self.tr("Database Backup", "Datenbank-Backup"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::restore_message;
    use crate::storage::Restored;

    #[test]
    fn a_restore_says_it_worked_and_names_what_did_not_fit_this_version() {
        let exact = Restored { settings: super::super::default_settings(), missing: Vec::new(), unknown: Vec::new(), unusable: Vec::new() };
        let (text, problem) = restore_message("backup-1.json", &exact, true);
        assert!(text.starts_with("Backup backup-1.json wiederhergestellt.") && !problem, "{text}");
        let older = Restored { missing: vec!["light_mode".into()], unknown: vec!["old_switch".into()], ..exact };
        let (text, problem) = restore_message("backup-1.json", &older, false);
        assert!(problem);
        assert!(text.contains("restored") && text.contains("1 not in the backup") && text.contains("light_mode") && text.contains("old_switch"), "{text}");
    }
}
