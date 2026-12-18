//! The kill switch (`coding_guideline.md` section 8, MUSS). On, it blocks every new order and every change of a working order
//! (`trading_allowed`) and cancels the opening orders of this app that may still be working. The stops, profit targets and close
//! orders of open trades stay working: the switch stops new trading, it does not take the protection off positions that are open.
//!
//! It holds across a restart (`kill_switch.json`). The cancels do not depend on what the app holds in memory alone: every listing
//! of the working orders TWS sends (`reqOpenOrders`, also after each reconnect) is searched for opening orders of this app while
//! the switch is on. TWS's answer to every cancel is followed, and the outcome is said in the log and on the screen.

use super::engine::Engine;
use super::App;
use crate::i18n::Page;
use crate::storage::{data_file, read_json_file, write_json_file};
use crate::widgets::{confirm_dialog, MetalButton};
use broker::OrderState;
use eframe::egui;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// The file in the data folder that keeps the switch over a restart.
const STATE_FILE: &str = "kill_switch.json";
/// How long TWS has to confirm the cancels of the kill switch before the orders still working are named as a warning.
pub(super) const CONFIRM_WAIT: Duration = Duration::from_secs(30);

/// The stored form of the switch.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct StoredKillSwitch {
    on: bool,
}

/// What the kill switch keeps track of besides its on/off state (`Engine::kill_switch`).
#[derive(Default)]
pub(super) struct KillState {
    /// The stored state has been read (once, at the first frame).
    loaded: bool,
    /// The file the switch is kept in (`None` in tests that do not set one: they write no files).
    pub(super) file: Option<std::path::PathBuf>,
    /// The cancels sent by the kill switch that TWS has not answered yet, with when they were sent.
    pending: BTreeMap<i32, Instant>,
    /// The cancels of this round that TWS confirmed, and the orders that filled before their cancel took effect.
    confirmed: usize,
    filled: Vec<i32>,
    /// The orders of the last listing of working orders (`reqOpenOrders`) with what TWS said about them.
    pub(super) listed: Vec<broker::OpenOrderInfo>,
    /// The question "Switch the kill switch off?" is open.
    pub(super) confirm_off: bool,
    /// The changes of exit orders that are waiting for the switch, each said once in the log.
    waiting_reported: BTreeSet<String>,
}

/// Whether the working order `info` of this app's connection is an opening order of this app that the kill switch cancels:
/// one with the reference of an opening order (`TraPi-12`), or one without a reference (Instant Orders carry none) when the
/// connection's client id is not 0 - TWS can bind orders entered by hand to client 0, so there an order without a reference may
/// not be one of this app. Stops, targets and close orders (`TraPi-13 (SL)`, `... (TP)`, `... (Close)`) and the orders of other
/// clients are never cancelled. `exits` are the exit order ids of the stored trades.
pub(super) fn cancels_listed_order(info: &broker::OpenOrderInfo, own_client_id: Option<i32>, exits: &BTreeSet<i32>) -> bool {
    let Some(own) = own_client_id else { return false };
    if info.client_id != own || info.order_id <= 0 || exits.contains(&info.order_id) {
        return false;
    }
    let reference = info.order_ref.trim();
    reference == crate::trade_rebuild::order_ref(info.order_id, "") || (reference.is_empty() && own != 0)
}

impl Engine {
    /// Reads the stored switch once: a switch left on stays on, and says so.
    pub(super) fn load_kill_switch(&mut self) {
        if self.kill.loaded {
            return;
        }
        self.kill.loaded = true;
        self.kill.file = data_file(STATE_FILE);
        self.read_kill_switch();
    }

    /// Reads the switch from `kill.file`; a switch left on is said in the status line.
    pub(super) fn read_kill_switch(&mut self) {
        let Some(path) = self.kill.file.clone() else { return };
        match read_json_file::<StoredKillSwitch>(&path) {
            Ok(stored) if stored.on => {
                self.kill_switch.trip();
                self.log("KILL SWITCH is still on from the last run: new orders stay blocked; opening orders TWS reports are cancelled");
                self.template_status = Some(
                    self.tr("KILL SWITCH on (from the last run): new orders blocked", "KILL-SWITCH an (vom letzten Lauf): neue Orders gesperrt").to_string(),
                );
            }
            Ok(_) => {}
            Err(reason) => {
                // Unreadable: the safe side is on.
                self.kill_switch.trip();
                self.log(&format!("WARNING: KILL SWITCH: {reason} - the switch is set on to be safe"));
            }
        }
    }

    fn save_kill_switch(&mut self) {
        let Some(path) = self.kill.file.clone() else { return };
        if let Err(reason) = write_json_file(&path, &StoredKillSwitch { on: self.kill_switch.is_tripped() }) {
            self.log(&format!("WARNING: KILL SWITCH: {reason} - after a restart the switch may not be as it is now"));
        }
    }

    /// Switches the kill switch off (after the question): orders may be sent again.
    pub(super) fn reset_kill_switch(&mut self) {
        self.kill_switch.reset();
        self.save_kill_switch();
        self.kill.pending.clear();
        self.kill.waiting_reported.clear();
        self.log("KILL SWITCH off: orders can be sent again");
        self.template_status = Some(self.tr("KILL SWITCH off: orders can be sent again", "KILL-SWITCH aus: Orders können wieder gesendet werden").to_string());
    }

    /// Switches the kill switch on: new orders are blocked, the opening orders of this app are cancelled - those it knows of now,
    /// and those the listing of the working orders asked for here reports.
    pub(super) fn trip_kill_switch(&mut self) {
        self.kill_switch.trip();
        self.save_kill_switch();
        self.kill.confirmed = 0;
        self.kill.filled.clear();
        self.log("KILL SWITCH on: new orders are blocked; the stops, targets and close orders of open trades stay working");
        let mut ids: Vec<i32> = self.watch.entries_working.keys().copied().collect();
        for sent in self.template_orders.iter_mut().filter(|o| !o.recorded) {
            if let Some(fill) = sent.fill.as_mut() {
                fill.finished = true;
            }
            ids.push(sent.order_id);
        }
        self.kill_cancel(ids);
        // Opening orders of this app the memory does not hold (an earlier run, say) are found in TWS's listing.
        self.request_open_orders();
        let text = if self.kill.pending.is_empty() {
            self.tr(
                "KILL SWITCH on: new orders blocked, no opening order to cancel",
                "KILL-SWITCH an: neue Orders gesperrt, keine Einstiegs-Order zu stornieren",
            )
            .to_string()
        } else {
            format!(
                "{} {} {}",
                self.tr("KILL SWITCH on: new orders blocked,", "KILL-SWITCH an: neue Orders gesperrt,"),
                self.kill.pending.len(),
                self.tr("cancel(s) sent, waiting for TWS", "Storno(s) gesendet, warte auf die TWS")
            )
        };
        self.template_status = Some(text);
    }

    /// Sends the cancels of the kill switch for `ids`, each once, and follows them. A cancel that cannot be sent now is sent with
    /// the next listing of the working orders after TWS is connected again.
    fn kill_cancel(&mut self, mut ids: Vec<i32>) {
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|id| !self.kill.pending.contains_key(id));
        if ids.is_empty() {
            return;
        }
        self.log(&format!("KILL SWITCH: cancelling the opening order(s) {ids:?}"));
        let now = self.clock.instant();
        let mut failed = Vec::new();
        for id in ids {
            if self.submit_cancel(id).is_ok() {
                self.kill.pending.insert(id, now);
            } else {
                failed.push(id);
            }
        }
        if !failed.is_empty() {
            self.log(&format!(
                "WARNING: KILL SWITCH: the cancel of {failed:?} could not be sent - it is sent again once TWS is connected; until then cancel them in TWS yourself"
            ));
        }
    }

    /// A listing of the working orders of this connection has ended (`working`, with what TWS said about each in `kill.listed`):
    /// while the switch is on, the opening orders of this app among them are cancelled (also after a reconnect or a restart).
    pub(super) fn kill_cancel_listed(&mut self, working: &[i32]) {
        let listed = std::mem::take(&mut self.kill.listed);
        if !self.kill_switch.is_tripped() {
            return;
        }
        let exits: BTreeSet<i32> = self.trades_stored.iter().flat_map(super::StoredTrade::exit_order_ids).collect();
        let own = self.session.client_id;
        let mut ids: Vec<i32> = working.iter().copied().filter(|id| self.watch.entries_working.contains_key(id)).collect();
        ids.extend(listed.iter().filter(|info| cancels_listed_order(info, own, &exits)).map(|info| info.order_id));
        let unread: Vec<i32> =
            working.iter().copied().filter(|id| !listed.iter().any(|info| info.order_id == *id) && !ids.contains(id) && !exits.contains(id)).collect();
        if !unread.is_empty() {
            self.log(&format!(
                "WARNING: KILL SWITCH: TWS's report of the working order(s) {unread:?} could not be read - check in TWS whether one of them opens a position"
            ));
        }
        self.kill_cancel(ids);
    }

    /// TWS reported `status` for `order_id`: an ended opening order is no longer one to cancel, and the answer to a cancel of the
    /// kill switch is counted. Once every cancel is answered, the outcome is said.
    pub(super) fn on_kill_order_status(&mut self, order_id: i32, status: &OrderState) {
        if !status.is_final() {
            return;
        }
        self.watch.entries_working.remove(&order_id);
        if self.kill.pending.remove(&order_id).is_none() {
            return;
        }
        if status.is_filled() {
            self.kill.filled.push(order_id);
            self.log(&format!("WARNING: KILL SWITCH: order {order_id} filled before its cancel took effect - the trade is open"));
        } else {
            self.kill.confirmed += 1;
        }
        if !self.kill.pending.is_empty() {
            return;
        }
        let filled = std::mem::take(&mut self.kill.filled);
        let confirmed = std::mem::take(&mut self.kill.confirmed);
        let mut summary = format!("KILL SWITCH: TWS confirmed {confirmed} cancel(s)");
        if !filled.is_empty() {
            let _ = write!(summary, "; filled before the cancel: {filled:?}");
        }
        self.log(&summary);
        self.template_status = Some(format!(
            "{} {confirmed} {}{}",
            self.tr("KILL SWITCH on:", "KILL-SWITCH an:"),
            self.tr("cancel(s) confirmed by TWS", "Storno(s) von der TWS bestätigt"),
            if filled.is_empty() { String::new() } else { format!(", {} {filled:?}", self.tr("filled before:", "vorher gefüllt:")) }
        ));
    }

    /// The cancels of the kill switch that TWS has not answered within `CONFIRM_WAIT` are named: those orders may still be working.
    pub(super) fn check_kill_cancels(&mut self, now: Instant) {
        let late: Vec<i32> = self.kill.pending.iter().filter(|(_, sent)| now.saturating_duration_since(**sent) >= CONFIRM_WAIT).map(|(id, _)| *id).collect();
        if late.is_empty() {
            return;
        }
        for id in &late {
            self.kill.pending.remove(id);
        }
        let text = format!("WARNING: KILL SWITCH: TWS has not confirmed the cancel of {late:?} - they may still be working: check them in TWS");
        self.log(&text);
        self.show_notice(format!(
            "{} {late:?} {}",
            self.tr("KILL SWITCH: TWS has not confirmed the cancel of", "KILL-SWITCH: Die TWS hat das Storno von"),
            self.tr("- check them in TWS.", "nicht bestätigt - bitte in der TWS prüfen.")
        ));
    }

    /// Whether a change of the exit orders of `label` (`what`) has to wait because new orders are blocked (kill switch, or the
    /// account does not match the mode): such a change cancels an order to send another, and the second one would not go out - in
    /// one OCA group TWS also cancels the trade's other exits with the first. Said once in the log; the working orders stay.
    pub(super) fn exit_change_waits(&mut self, label: &str, what: &str) -> bool {
        if self.trading_allowed() {
            return false;
        }
        if self.kill.waiting_reported.insert(format!("{label}/{what}")) {
            self.log(&format!("{label}: {what} waits - new orders are blocked (kill switch or safety gate); the working orders stay as they are"));
        }
        true
    }
}

impl App {
    /// The red mark in the top bar while the switch is on, on every page; a click opens the Order page with the switch.
    pub(super) fn kill_switch_bar_item(&mut self, ui: &mut egui::Ui) {
        if !self.engine.kill_switch.is_tripped() {
            return;
        }
        crate::widgets::bar_separator(ui);
        let hover = self.tr(
            "New orders are blocked. Stops and targets of open trades stay working. Click to open the Order page.",
            "Neue Orders sind gesperrt. Stops und Ziele offener Trades bleiben aktiv. Klick öffnet die Order-Seite.",
        );
        let item = crate::widgets::status_item(ui, crate::theme::RED, self.tr("KILL SWITCH ON", "KILL-SWITCH AN")).interact(egui::Sense::click());
        if item.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hover).clicked() {
            self.page = Page::InstantOrder;
        }
    }

    /// The question before the switch goes off; its answer is applied here.
    pub(super) fn kill_off_dialog(&mut self, ctx: &egui::Context) {
        if !self.engine.kill.confirm_off {
            return;
        }
        let text = self.tr(
            "Orders can be sent again: schedules, fill attempts and stop adjustments go on by themselves.",
            "Danach können wieder Orders gesendet werden: Zeitpläne, Füllversuche und Stop-Anpassungen laufen von selbst weiter.",
        );
        let answer = confirm_dialog(
            ctx,
            self.tr("Switch the kill switch off?", "Kill-Switch ausschalten?"),
            |ui| {
                ui.label(text);
            },
            MetalButton::new(self.tr("Yes, switch off", "Ja, ausschalten")),
            MetalButton::new(self.tr("No, keep it on", "Nein, anlassen")),
        );
        if answer == Some(true) {
            self.engine.reset_kill_switch();
        }
        if answer.is_some() {
            self.engine.kill.confirm_off = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cancels_listed_order;
    use std::collections::BTreeSet;

    fn listed(order_id: i32, order_ref: &str, client_id: i32) -> broker::OpenOrderInfo {
        broker::OpenOrderInfo {
            order_id,
            con_id: 0,
            symbol: "SPX".into(),
            sec_type: "BAG".into(),
            expiry: String::new(),
            strike: rust_decimal::Decimal::ZERO,
            right: String::new(),
            action: "BUY".into(),
            total_quantity: rust_decimal::Decimal::ONE,
            order_type: "LMT".into(),
            limit_price: Some(rust_decimal::Decimal::ONE),
            aux_price: None,
            tif: "DAY".into(),
            oca_group: String::new(),
            account: "DU1234567".into(),
            order_ref: order_ref.into(),
            client_id,
            perm_id: 1,
            combo_legs: Some(Vec::new()),
            trail_stop_price: None,
        }
    }

    #[test]
    fn only_opening_orders_of_this_app_are_cancelled_from_the_listing() {
        let exits = BTreeSet::from([11]);
        assert!(cancels_listed_order(&listed(20, "TraPi-20", 1), Some(1), &exits), "an opening order of this app");
        assert!(cancels_listed_order(&listed(21, "", 1), Some(1), &exits), "an Instant Order carries no reference");
        assert!(!cancels_listed_order(&listed(22, "TraPi-22 (SL)", 1), Some(1), &exits), "a stop of a trade not on record");
        assert!(!cancels_listed_order(&listed(23, "TraPi-7 (Close)", 1), Some(1), &exits), "a close order");
        assert!(!cancels_listed_order(&listed(11, "", 1), Some(1), &exits), "an exit of a stored trade");
        assert!(!cancels_listed_order(&listed(24, "TraPi-24", 5), Some(1), &exits), "another client's order");
        assert!(!cancels_listed_order(&listed(0, "", 1), Some(1), &exits), "no order id of this app");
        assert!(!cancels_listed_order(&listed(25, "", 0), Some(0), &exits), "client 0: may be an order entered by hand");
        assert!(cancels_listed_order(&listed(26, "TraPi-26", 0), Some(0), &exits), "client 0: the reference says it is this app's");
        assert!(!cancels_listed_order(&listed(27, "TraPi-27", 1), None, &exits), "no connection, no client id");
    }
}
