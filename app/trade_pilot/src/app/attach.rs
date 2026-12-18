//! Attaching a stop and a profit target to an open trade afterwards: a trade that was filled without them, or whose
//! stop was lost. The orders close every leg of the trade, share one OCA group (so that one filling cancels the
//! other) and are recorded on the trade like those placed at the fill, so the reconciliation, the missing-stop mail
//! and the status handling cover them as well. Every order goes through `submit_order`.

use super::alerts::is_order_failure;
use super::engine::Engine;
use super::{
    fix_price, live_legs, mask_account, muted_text, trade_exit, App, Decimal, IbOrder, OrderHandling, RichText, StoredTrade, ToPrimitive, ACCENT_BLUE,
    ORANGE_WARN, RED,
};
use broker::OrderState;
use eframe::egui;

/// A stop and target to attach, waiting for the user's confirmation.
pub(super) struct PendingExits {
    /// Index in `trades_stored` when the window was opened; the trade is found again by `key` (see `Engine::open_trade_of`).
    pub index: usize,
    /// `StoredTrade::key` of the trade the window is for.
    pub key: String,
    /// The price per contract that the trade is closed at when the stop is hit (paid to close); empty = no stop.
    pub stop: String,
    /// The price per contract the trade is closed at for its profit (paid to close); empty = no target.
    pub target: String,
    /// Whether the stop is typed as a price or a percentage; `None` until the user chose (nothing is sent before).
    pub stop_unit: Option<ExitUnit>,
    /// Whether the target is typed as a price or a percentage; `None` until the user chose.
    pub target_unit: Option<ExitUnit>,
    /// "Delete" was clicked and waits for the confirmation: `true` for the stop, `false` for the profit target.
    pub delete_asked: Option<bool>,
}

/// How a typed stop or target is meant.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ExitUnit {
    /// The price per contract to close at.
    Price,
    /// A percentage of the credit (see `typed_stop` and `typed_target`).
    Percent,
}

/// How many times the opening price a stop price may be at most: a price above that is surely a percentage typed as a price.
const STOP_PRICE_LIMIT: i64 = 20;

/// The number of a typed stop or target and whether it is a percentage: by the chosen unit, or by a `%` typed after it.
fn number_of(text: &str, unit: ExitUnit) -> Option<(Decimal, bool)> {
    let (number, percent) = match text.trim().strip_suffix('%') {
        Some(number) => (number, true),
        None => (text, unit == ExitUnit::Percent),
    };
    crate::pricing::parse_decimal(number).filter(|value| *value > Decimal::ZERO).map(|value| (value, percent))
}

/// The profit-target orders of a trade that still work: with levels, those of the levels not hit yet (a level that filled keeps its id on
/// record); without, the one profit target.
pub(super) fn working_target_ids(trade: &StoredTrade) -> Vec<i32> {
    match &trade.exit_levels {
        Some(levels) => levels.order_ids.iter().skip(usize::from(levels.level)).flatten().copied().collect(),
        None => trade.profit_order_id.into_iter().collect(),
    }
}

/// What a trade is missing: (a stop, a profit target).
pub(super) fn missing_exits(trade: &StoredTrade) -> (bool, bool) {
    (stop_mode(trade) == ExitMode::Add, target_mode(trade) == ExitMode::Add)
}

/// What the window can set on a trade, new or changed: (the stop, the profit target).
pub(super) fn editable_exits(trade: &StoredTrade) -> (bool, bool) {
    (stop_mode(trade) != ExitMode::Locked, target_mode(trade) != ExitMode::Locked)
}

/// Why a stop or target has no price field in the window.
pub(super) fn locked_note(de: bool) -> &'static str {
    if de {
        "Stop-Limit und gestaffelte Ziele lassen sich hier nicht ändern: erst löschen, dann neu setzen."
    } else {
        "A stop-limit and staged targets cannot be changed here: delete them first, then attach new ones."
    }
}

/// What the window can do with the stop or the target of a trade.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ExitMode {
    /// None yet: a new order is placed.
    Add,
    /// One order that is simply re-sent under its id with the new price (TWS modifies it in place).
    Change,
    /// A shape that cannot be re-priced here (stop-limit, profit levels): delete it first, then attach a new one.
    Locked,
}

/// The mode of the stop of a trade.
pub(super) fn stop_mode(trade: &StoredTrade) -> ExitMode {
    match (trade.stop_order_id, trade.stop_limit_order_id) {
        (None, None) => ExitMode::Add,
        (Some(_), None) if trade.stop_price.is_some() => ExitMode::Change,
        _ => ExitMode::Locked,
    }
}

/// The mode of the profit target of a trade.
pub(super) fn target_mode(trade: &StoredTrade) -> ExitMode {
    if working_target_ids(trade).is_empty() {
        ExitMode::Add
    } else if trade.exit_levels.is_none() && trade.profit_order_id.is_some() && trade.profit_price.is_some() {
        ExitMode::Change
    } else {
        ExitMode::Locked
    }
}

/// The typed profit target as a price to close: a price, or as a percentage (`ExitUnit::Percent`, or a `%` typed after it) the share
/// of the credit to keep (e.g. 80% of a credit of 1.60 = closed at 0.32), worked out like the percentage target of a template; a target
/// of 100% closes at 0.05. A debit trade's target is the value to sell it at; as a percentage the gain on the debit (50% of 2.00 = sold
/// at 3.00), like the percentage target of a template. `None` for empty or unreadable text, a percentage of a credit above 100 or a value
/// that is not above 0.
pub(super) fn typed_target(text: &str, unit: ExitUnit, price_open: Decimal) -> Option<Decimal> {
    let (value, is_percent) = number_of(text, unit)?;
    if !is_percent {
        return Some(value);
    }
    if price_open < Decimal::ZERO {
        let paid = price_open.abs();
        return paid.checked_add(paid.checked_mul(value)?.checked_div(Decimal::ONE_HUNDRED)?);
    }
    let percent = Some(value).filter(|p| *p <= Decimal::ONE_HUNDRED)?;
    let price = price_open.checked_mul(Decimal::ONE_HUNDRED.checked_sub(percent)?)?.checked_div(Decimal::ONE_HUNDRED)?;
    if price > Decimal::ZERO {
        Some(price)
    } else {
        (price_open > Decimal::ZERO).then(|| Decimal::new(5, 2))
    }
}

/// The typed stop as a price to close: a price, or as a percentage (`ExitUnit::Percent`, or a `%` typed after it) the loss on the
/// credit it allows (e.g. 300% of a credit of 1.60 = a loss of 4.80, stopped at 6.40), worked out like the stop multiple of a template
/// (300% = multiple 3). A debit trade's stop is the value to sell it at; as a percentage the loss of the debit it allows (50% of 2.00 =
/// stopped at 1.00), like the stop multiple of a template on a debit; a debit cannot lose more than 100%. `None` for empty or unreadable
/// text or a value that is not above 0.
pub(super) fn typed_stop(text: &str, unit: ExitUnit, price_open: Decimal) -> Option<Decimal> {
    let (percent, is_percent) = number_of(text, unit)?;
    if !is_percent {
        return Some(percent);
    }
    if price_open < Decimal::ZERO {
        let paid = price_open.abs();
        return paid.checked_sub(paid.checked_mul(percent)?.checked_div(Decimal::ONE_HUNDRED)?).filter(|price| *price > Decimal::ZERO);
    }
    let loss = price_open.checked_mul(percent)?.checked_div(Decimal::ONE_HUNDRED)?;
    price_open.checked_add(loss).filter(|price| *price > Decimal::ZERO)
}

impl App {
    /// "Stop / target": opens the window for the open trade at `index`.
    pub(super) fn request_exits(&mut self, index: usize) {
        let Some(trade) = self.engine.trades_stored.get(index).filter(|t| t.is_open()) else { return };
        if self.engine.position_gone(trade) {
            self.engine.block_exits("TWS reports no position left for it - use Mark Closed");
            return;
        }
        let (stop_mode, target_mode) = (stop_mode(trade), target_mode(trade));
        // A debit trade's prices are shown as the value of the position: a debit combo's are negative on the wire.
        let debit = trade.price_open < Decimal::ZERO;
        let shown = |mode: ExitMode, price: Option<Decimal>| {
            if mode == ExitMode::Change {
                price.map(|p| if debit { p.abs() } else { p }.normalize().to_string()).unwrap_or_default()
            } else {
                String::new()
            }
        };
        let (stop, target) = (shown(stop_mode, trade.stop_now()), shown(target_mode, trade.target_now()));
        // A price on record is shown as a price; an empty field waits for the user to choose.
        let unit = |text: &String| (!text.is_empty()).then_some(ExitUnit::Price);
        let (stop_unit, target_unit) = (unit(&stop), unit(&target));
        let key = trade.key();
        self.exits_pending = Some(PendingExits { index, key, stop, target, stop_unit, target_unit, delete_asked: None });
        // What other API clients have working now: their orders on the trade's contracts hold back sending (`other_client_lock`).
        self.engine.request_all_open_orders(true);
    }

    /// The window: the price fields of what the trade is missing and what the market is now.
    pub(super) fn exits_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.exits_pending.take() else { return };
        let Some((index, trade)) = self.engine.open_trade_of(pending.index, &pending.key) else { return };
        pending.index = index;
        let de = self.engine.german();
        let (needs_stop, needs_target) = editable_exits(&trade);
        let (no_stop, no_target) = missing_exits(&trade);
        let debit = trade.price_open < Decimal::ZERO;
        // A debit trade is sold: what closing it brings now; a credit trade: what closing it costs.
        let now = if debit { self.engine.closing_quotes(&trade).1 } else { self.engine.closing_price(&trade) };
        let blocked = self.engine.order_block_note().map(str::to_string).or_else(|| self.engine.other_client_lock(&trade, de));
        let (mut send, mut cancel, mut delete) = (false, false, None);
        crate::widgets::centered_window(if de { "Stop / Ziel setzen, ändern oder löschen?" } else { "Attach, change or delete a stop / target?" })
            .show(ctx, |ui| {
                egui::Grid::new("exits_grid").spacing([14.0, 6.0]).show(ui, |ui| {
                    let rows = [
                        (if de { "Konto" } else { "Account" }, mask_account(&format!("IB:{}", trade.account))),
                        ("Trade", trade.label()),
                        (if de { "Menge" } else { "Quantity" }, trade.remaining_qty().to_string()),
                        (if de { "Eröffnet zu" } else { "Opened at" }, trade.price_open.normalize().to_string()),
                        (
                            match (debit, de) {
                                (false, true) => "Schließkurs jetzt",
                                (false, false) => "Cost to close now",
                                (true, true) => "Erlös beim Schließen jetzt",
                                (true, false) => "Proceeds of closing now",
                            },
                            now.map_or_else(|| "-".to_string(), |a| a.normalize().to_string()),
                        ),
                    ];
                    for (label, value) in rows {
                        ui.label(RichText::new(label).color(muted_text()));
                        ui.label(RichText::new(value).strong());
                        ui.end_row();
                    }
                    // A stop or target that cannot be re-priced here (stop-limit, staged targets) has no field, only "Delete".
                    let exits = [
                        (true, "Stop", needs_stop, !no_stop, &mut pending.stop, &mut pending.stop_unit, typed_stop as fn(&str, ExitUnit, Decimal) -> Option<Decimal>),
                        (false, if de { "Ziel" } else { "Target" }, needs_target, !no_target, &mut pending.target, &mut pending.target_unit, typed_target),
                    ];
                    for (is_stop, label, editable, exists, text, unit, price_of) in exits {
                        ui.label(RichText::new(label).color(muted_text()));
                        ui.horizontal(|ui| {
                            if editable {
                                exit_field(ui, text, unit, trade.price_open, price_of, de);
                            } else {
                                ui.label(RichText::new(if de { "nur löschen" } else { "delete only" }).color(muted_text()).italics());
                            }
                            if exists && ui.add(crate::widgets::MetalButton::new(if de { "Löschen" } else { "Delete" })).clicked() {
                                pending.delete_asked = Some(is_stop);
                            }
                        });
                        ui.end_row();
                    }
                });
                ui.add_space(8.0);
                ui.label(match (debit, de) {
                    (false, true) => "Die Orders schließen alle Legs, laufen als OCA-Gruppe (eine füllt, die andere wird storniert) und werden am Trade vermerkt. Leer lassen = nicht setzen. Ein vorhandener Stop/Ziel wird mit dem neuen Preis geändert, „Löschen“ storniert ihn. Wähle je Feld „Kurs“ (Schließkurs pro Kontrakt) oder „%“ (vom Kredit, bei 1,60 Kredit): Ziel 80 % = Schließen zu 0,32, Stop 300 % = 300 % Verlust, Stop bei 6,40.",
                    (false, false) => "The orders close every leg and run as one OCA group (one fills, the other is cancelled); they are recorded on the trade. Leave a field empty to skip it. An existing stop/target is changed to the new price; \"Delete\" cancels it. Choose \"Price\" (price to close per contract) or \"%\" (of the credit, credit 1.60) for each field: a target of 80% closes at 0.32, a stop of 300% allows a loss of 300% and stops at 6.40.",
                    (true, true) => "Debit-Trade: Stop und Ziel sind der Wert pro Kontrakt, zu dem die Position verkauft wird; der Stop liegt unter dem Erlös jetzt, das Ziel darüber. Die Orders schließen alle Legs, laufen als OCA-Gruppe und werden am Trade vermerkt. Leer lassen = nicht setzen, „Löschen“ storniert einen vorhandenen Stop/Ziel. Wähle je Feld „Kurs“ oder „%“ (vom Debit, bei 2,00 bezahlt): Stop 50 % = 50 % Verlust, Stop bei 1,00; Ziel 50 % = 50 % Gewinn, Ziel bei 3,00.",
                    (true, false) => "Debit trade: stop and target are the value per contract the position is sold at; the stop lies below what closing brings now, the target above. The orders close every leg, run as one OCA group and are recorded on the trade. Leave a field empty to skip it; \"Delete\" cancels an existing stop/target. Choose \"Price\" or \"%\" (of the debit, 2.00 paid) for each field: a stop of 50% allows a loss of 50% and stops at 1.00; a target of 50% is a gain of 50%, at 3.00.",
                });
                if !needs_stop || !needs_target {
                    ui.label(RichText::new(locked_note(de)).small().color(muted_text()));
                }
                if let Some(stop) = pending.delete_asked {
                    // Without its stop the trade is no longer protected: asked once more before anything is cancelled.
                    let (what, warning) = match (stop, de) {
                        (true, true) => ("den Stop", " Der Trade hat dann keinen Stop."),
                        (true, false) => ("the stop", " The trade then has no stop."),
                        (false, true) => ("das Profit Target", ""),
                        (false, false) => ("the profit target", ""),
                    };
                    ui.add_space(8.0);
                    ui.colored_label(RED, if de { format!("{what} löschen?{warning}") } else { format!("Delete {what}?{warning}") });
                    ui.horizontal(|ui| {
                        if ui.add(crate::widgets::MetalButton::new(if de { "Ja, löschen" } else { "Yes, delete" })).clicked() {
                            delete = Some(stop);
                        }
                        if ui.add(crate::widgets::MetalButton::new(if de { "Nein" } else { "No" })).clicked() {
                            pending.delete_asked = None;
                        }
                    });
                } else {
                    (send, cancel) = super::send_or_cancel(ui, de, if de { "Jetzt übertragen" } else { "Send now" }, blocked.as_deref());
                }
            });
        if let Some(stop) = delete {
            self.engine.delete_exit_orders(pending.index, stop);
            self.trade_edit_done();
        } else if send {
            self.exits_pending = Some(pending);
            self.confirm_exits();
        } else if cancel {
            self.log("Attaching a stop/target cancelled in the confirmation");
        } else {
            self.exits_pending = Some(pending);
        }
    }

    /// "Send now": checks the prices against the market, then places the stop and the target.
    pub(super) fn confirm_exits(&mut self) {
        let Some(mut pending) = self.exits_pending.take() else { return };
        let Some((index, trade)) = self.engine.open_trade_of(pending.index, &pending.key) else { return };
        pending.index = index;
        if self.engine.position_gone(&trade) {
            self.engine.block_exits("TWS reports no position left for it - use Mark Closed");
            return;
        }
        let (stop_editable, target_editable) = editable_exits(&trade);
        // A typed value without its unit is never guessed: 300 can be a price or 300%.
        let unit_missing =
            |editable: bool, text: &str, unit: Option<ExitUnit>| editable && !text.trim().is_empty() && !text.trim().ends_with('%') && unit.is_none();
        if unit_missing(stop_editable, &pending.stop, pending.stop_unit) || unit_missing(target_editable, &pending.target, pending.target_unit) {
            self.engine.block_exits("choose whether the value is a price or a percentage (\"Price\" or \"%\" next to the field)");
            self.exits_pending = Some(pending);
            return;
        }
        let stop = stop_editable.then(|| typed_stop(&pending.stop, pending.stop_unit.unwrap_or(ExitUnit::Price), trade.price_open)).flatten();
        let target = target_editable.then(|| typed_target(&pending.target, pending.target_unit.unwrap_or(ExitUnit::Price), trade.price_open)).flatten();
        if stop.is_none() && target.is_none() {
            self.engine
                .block_exits("enter a price above 0 for the stop or the target, or a percentage of the entry price (e.g. a stop of 300%, a target of 80%)");
            return;
        }
        let debit = trade.price_open < Decimal::ZERO;
        // A stop far above anything the trade can cost to close (or, for a debit, be worth) is a percentage typed as a price.
        let paid = trade.price_open.abs();
        if let Some(stop) = stop.filter(|stop| paid.checked_mul(Decimal::from(STOP_PRICE_LIMIT)).is_some_and(|limit| limit > Decimal::ZERO && *stop > limit)) {
            self.engine.block_exits(&format!(
                "a stop at {} is more than {STOP_PRICE_LIMIT} times the opening price {} - was it meant as a percentage?",
                stop.normalize(),
                trade.price_open.normalize()
            ));
            self.exits_pending = Some(pending);
            return;
        }
        // What the market says now, before the prices go on the wire: a credit trade's cost to close, a debit trade's proceeds.
        let now = if debit {
            self.engine.closing_quotes(&trade).1
        } else {
            live_legs(&trade, &self.engine.chains).and_then(|legs| legs.current_ask(&trade.trade_type))
        };
        let legs = trade_exit::close_legs(&trade);
        let Some(contract) = trade_exit::exit_contract(&trade, &legs) else {
            self.engine.block_exits("the closing order cannot be built (legs missing - a trade from before V0.97?)");
            return;
        };
        let (true, Some(first_id)) = (self.engine.tws_cmd_sender.is_some(), self.engine.next_order_id) else {
            self.engine.block_exits("not connected to TWS");
            return;
        };
        if let Some(reason) = self.engine.other_client_lock(&trade, false) {
            self.engine.block_exits(&reason);
            self.exits_pending = Some(pending);
            return;
        }
        let leg_count = legs.len();
        let on_grid = |price: Option<Decimal>| match price {
            None => Ok(None),
            Some(price) => fix_price(trade_exit::typed_exit_on_wire(trade.price_open, leg_count, price), &trade.symbol, leg_count).map(Some).ok_or(()),
        };
        let (Ok(stop), Ok(target)) = (on_grid(stop), on_grid(target)) else {
            self.engine.block_exits("a price cannot be put on the exchange's price grid");
            return;
        };
        // A price that is the one on record once it is on the grid changes nothing and is left out.
        let stop = stop.filter(|p| Some(*p) != trade.stop_now());
        let target = target.filter(|p| Some(*p) != trade.target_now());
        if stop.is_none() && target.is_none() {
            self.engine.block_exits("the prices are the ones on record (on the exchange's price grid) - nothing to change");
            return;
        }
        // A stop that is passed already or a target that is reached already would trigger at once. A debit trade is sold: its stop lies
        // below what it brings now, its target above (the value of the position; a debit combo's wire price is that value negative).
        if let Some(now) = now {
            let (stop_passed, target_reached) = if debit {
                (stop.is_some_and(|stop| now <= stop.abs()), target.is_some_and(|target| now >= target.abs()))
            } else {
                (stop.is_some_and(|stop| now >= stop), target.is_some_and(|target| now <= target))
            };
            let what = if debit { "brings" } else { "costs" };
            if stop_passed {
                self.engine.block_exits(&format!("the stop is passed already (the trade {what} {} to close now)", now.normalize()));
                return;
            }
            if target_reached {
                self.engine.block_exits(&format!("the target is reached already (the trade {what} {} to close now) - it would fill at once", now.normalize()));
                return;
            }
        }
        self.engine.place_attached_exits(pending.index, &trade, contract, stop, target, first_id, legs.as_slice());
        self.take_trade_edited();
    }
}

/// One value of the window: the field, the choice "Price" or "%" (none chosen at first for an empty field), and the price a
/// percentage stands for - or the request to choose the unit.
fn exit_field(
    ui: &mut egui::Ui,
    text: &mut String,
    unit: &mut Option<ExitUnit>,
    price_open: Decimal,
    price_of: fn(&str, ExitUnit, Decimal) -> Option<Decimal>,
    de: bool,
) {
    ui.horizontal(|ui| {
        crate::widgets::metal_field(ui, egui::TextEdit::singleline(text).desired_width(80.0));
        // A `%` typed after the number chooses the unit as well.
        if text.trim().ends_with('%') {
            *unit = Some(ExitUnit::Percent);
        }
        let options = [(if de { "Kurs" } else { "Price" }, ACCENT_BLUE), ("%", ACCENT_BLUE)];
        let selected = match unit {
            Some(ExitUnit::Price) => 0,
            Some(ExitUnit::Percent) => 1,
            None => usize::MAX,
        };
        if let (Some(index), _) = crate::widgets::segmented(ui, &options, selected, 44.0) {
            *unit = Some(if index == 0 { ExitUnit::Price } else { ExitUnit::Percent });
        }
        if text.trim().is_empty() {
            return;
        }
        match *unit {
            None => {
                ui.label(RichText::new(if de { "Kurs oder % wählen" } else { "choose price or %" }).color(ORANGE_WARN));
            }
            Some(ExitUnit::Percent) => {
                let shown = price_of(text, ExitUnit::Percent, price_open)
                    .map_or_else(|| (if de { "ungültig" } else { "not valid" }).to_string(), |price| format!("= {}", price.round_dp(2).normalize()));
                ui.label(RichText::new(shown).color(muted_text()));
            }
            Some(ExitUnit::Price) => {}
        }
    });
}

/// The log line of a stop or target sent from the window: a new order, or the change of a working one from `old` to `price`.
fn exit_order_line(kind: &str, id: i32, old: Option<Decimal>, price: f64, quantity: f64, label: &str) -> String {
    match old {
        Some(old) => format!("Modify {kind} ClientOrderID: {id} Price: {} -> {price} Qty: {quantity} ({label})", old.normalize()),
        None => format!("Place {kind} ClientOrderID: {id} Price: {price} Qty: {quantity} (attached to {label})"),
    }
}

impl Engine {
    fn block_exits(&mut self, reason: &str) {
        self.log(&format!("Blocked stop/target: {reason}"));
        self.show_notice(format!("{}: {reason}", self.tr("No stop/target placed", "Kein Stop/Ziel gesetzt")));
    }

    /// The status of an order: a change sent from the window takes effect on the trade once TWS reports the order as
    /// working again. An order that ended instead was not changed; the status handling of the exit orders deals with it.
    pub(super) fn on_exit_change_status(&mut self, order_id: i32, status: &OrderState) {
        let confirmed = matches!(status, OrderState::Submitted | OrderState::PreSubmitted);
        if !confirmed && !status.is_final() {
            return;
        }
        let Some(price) = self.watch.exit_changes.remove(&order_id) else { return };
        if !confirmed {
            self.log(&format!("WARNING: the change of order {order_id} to {price} was not made: the order is {status}"));
            return;
        }
        let found = self.trades_stored.iter().position(|t| t.is_open() && (t.stop_order_id == Some(order_id) || t.profit_order_id == Some(order_id)));
        let Some((index, trade)) = found.and_then(|index| self.trades_stored.get(index).cloned().map(|trade| (index, trade))) else {
            self.log(&format!("WARNING: TWS confirmed the change of order {order_id} to {price}, but no open trade has that order any more"));
            return;
        };
        let label = trade.label();
        let mut updated = trade.clone();
        if trade.stop_order_id == Some(order_id) {
            updated.set_stop(Some(price));
        } else {
            updated.profit_price = Some(price);
        }
        self.log(&format!("Order {order_id} of {label} changed to {price}, confirmed by TWS"));
        self.save_trade(index, updated);
    }

    /// TWS refused a change sent from the window: the order keeps its old price, if it still works at all.
    pub(super) fn on_exit_change_error(&mut self, order_id: i32, code: i32, message: &str) {
        if !is_order_failure(code) {
            return;
        }
        let Some(price) = self.watch.exit_changes.remove(&order_id) else { return };
        self.log(&format!(
            "WARNING: TWS refused the change of order {order_id} to {price} (TWS {code}: {message}) - the order keeps its old price if it is still working: check it in TWS"
        ));
        self.show_notice(format!("{}: TWS {code}: {message}", self.tr("Change not made", "Änderung nicht übernommen")));
    }
}

impl Engine {
    /// Sends the orders. A new order is recorded on the trade once it was handed to TWS; a changed one keeps its old price on
    /// record until TWS confirms the change (`on_exit_change_status`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_attached_exits(
        &mut self,
        index: usize,
        trade: &StoredTrade,
        contract: super::IbContract,
        stop: Option<Decimal>,
        target: Option<Decimal>,
        first_id: i32,
        legs: &[super::ComboLegSpec],
    ) {
        let label = trade.label();
        // A stop or target that exists is sent again under its own id: TWS then changes the working order.
        let stop_id = trade.stop_order_id.filter(|_| stop_mode(trade) == ExitMode::Change).unwrap_or(first_id);
        let target_id = trade.profit_order_id.filter(|_| target_mode(trade) == ExitMode::Change).unwrap_or(first_id.saturating_add(1));
        self.next_order_id = Some(first_id.saturating_add(2));
        // An existing group is joined (its other order is then reduced or cancelled with these); else a new one starts.
        let group = trade_exit::trade_oca_group(trade).unwrap_or_else(|| trade_exit::oca_group(first_id));
        let tif = if trade.expiry == self.clock.new_york_today() { "DAY" } else { "GTC" };
        let action = trade_exit::closing_action(legs).as_str();
        let order = |kind: &str, id: i32| IbOrder {
            action: action.to_string(),
            total_quantity: f64::from(trade.remaining_qty()),
            tif: tif.to_string(),
            account: trade.account.clone(),
            order_ref: crate::trade_rebuild::exit_order_ref(trade.order_id, id, kind),
            oca_group: group.clone(),
            oca_type: 3,
            handling: OrderHandling { transmit: true, ..OrderHandling::default() },
            ..IbOrder::default()
        };
        let mut updated = trade.clone();
        updated.oca_group = Some(group.clone());
        let mut placed = false;
        if let Some(price) = stop.and_then(|p| p.to_f64().map(|f| (p, f))) {
            let change = stop_mode(trade) == ExitMode::Change;
            let stop_order = IbOrder { order_type: "STP".to_string(), aux_price: price.1, ..order("SL", stop_id) };
            let old = trade.stop_now().filter(|_| change);
            self.log(&exit_order_line("STP", stop_id, old, price.1, stop_order.total_quantity, &label));
            if self.submit_order(stop_id, contract.clone(), stop_order).is_ok() {
                placed = true;
                if change {
                    self.watch.exit_changes.insert(stop_id, price.0.normalize());
                } else {
                    updated.stop_order_id = Some(stop_id);
                    updated.set_stop(Some(price.0));
                }
            }
        }
        if let Some(price) = target.and_then(|p| p.to_f64().map(|f| (p, f))) {
            let change = target_mode(trade) == ExitMode::Change;
            let target_order = IbOrder { order_type: "LMT".to_string(), lmt_price: price.1, ..order("TP", target_id) };
            let old = trade.target_now().filter(|_| change);
            self.log(&exit_order_line("Profit Limit", target_id, old, price.1, target_order.total_quantity, &label));
            if self.submit_order(target_id, contract, target_order).is_ok() {
                placed = true;
                if change {
                    self.watch.exit_changes.insert(target_id, price.0.normalize());
                } else {
                    updated.profit_order_id = Some(target_id);
                    updated.profit_price = Some(price.0.normalize());
                    // With levels the new target is the order of the level that is next, for the contracts still open: its fill ends
                    // the trade, and the trade no longer counts as one without a target.
                    let remaining = updated.remaining_qty();
                    if let Some(levels) = updated.exit_levels.as_mut() {
                        let slot = usize::from(levels.level);
                        if let (Some(id), Some(qty), Some(at)) = (levels.order_ids.get_mut(slot), levels.qty.get_mut(slot), levels.prices.get_mut(slot)) {
                            *id = Some(target_id);
                            *qty = remaining;
                            *at = Some(price.0.normalize().to_string());
                        }
                        for qty in levels.qty.iter_mut().skip(slot.saturating_add(1)) {
                            *qty = 0;
                        }
                    }
                }
            }
        }
        if !placed {
            // The reason the person can act on: the orders are blocked (TWS without IB), else the log has the details.
            let reason = self.order_block_note().unwrap_or("TWS did not take the orders - see the log");
            self.block_exits(reason);
            return;
        }
        self.save_trade(index, updated);
        self.template_status = Some(format!("{label}: {}", self.tr("stop/target sent to TWS", "Stop/Ziel an die TWS gesendet")));
        self.trade_edited = true;
    }
}
