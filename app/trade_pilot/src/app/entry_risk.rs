//! The risk check of a new position before its opening order is sent (Settings > Safety Features > Risk limits): the contracts open in
//! its symbol, today's loss and the number of new orders within the last minute (`risk::check_entry`). It applies to template trades
//! (entered by hand, by a schedule, a trigger or a re-entry, and sent again after a margin rejection) and to Instant Orders that open a
//! position. Orders that close or protect a position are never checked.
//!
//! Once today's loss has reached its limit, no new position is opened for the rest of the New York day, even if the loss gets smaller
//! again: a recovering market is no reason to trade on after the day's loss limit. The day is kept over a restart
//! (`loss_stop.json` of the trading mode).

use super::engine::Engine;
use super::{profit_summary, Decimal, IbContract, StoredTrade};
use crate::setting_numbers::NumberField;
use risk::{check_entry, EntryLimits, EntryRejection, EntryState};
use std::time::Duration;

/// The stored day of the daily loss stop.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct StoredLossStop {
    /// The New York day (yyyyMMdd) the loss reached its limit on.
    day: Option<String>,
}

/// The window of the limit of new orders per minute.
const RATE_WINDOW: Duration = Duration::from_secs(60);

impl Engine {
    /// The limits of the settings; empty or 0 turns a limit off.
    fn entry_limits(&self) -> Result<EntryLimits, String> {
        Ok(EntryLimits {
            max_open_per_symbol: NumberField::MaxContractsPerSymbol.count(&self.settings)?,
            max_daily_loss: NumberField::MaxDailyLoss.value(&self.settings)?,
            max_orders_per_minute: NumberField::MaxOrdersPerMinute.count(&self.settings)?,
        })
    }

    /// Every value of the settings as they are now that cannot be used (see `setting_numbers::problems`), joined; `None` when all
    /// of them are fine. Such settings are not saved, and no new position is opened while they are in effect.
    pub(super) fn settings_input_problem(&self) -> Option<String> {
        let mut problems = crate::setting_numbers::problems(&self.settings);
        if !(1..=10).contains(&self.settings.risk_max_contracts_live) {
            problems.push("live order limit must be from 1 to 10 contracts".to_string());
        }
        (!problems.is_empty()).then(|| problems.join("; "))
    }

    /// Checks a new position of `contracts` contracts (or combos) in `symbol` against the risk limits. The reason as text when it is
    /// refused; the refusal is logged. A daily loss at its limit stops new positions for the rest of the day.
    pub(super) fn check_entry_risk(&mut self, symbol: &str, contracts: u32) -> Result<(), String> {
        if let Some(problem) = &self.settings_problem {
            return Err(format!("settings need attention before opening a position: {problem}"));
        }
        if let Some(error) = self.settings_input_problem() {
            let reason = format!("invalid settings ({error}); no new position is sent");
            self.log(&format!("WARNING: risk check: {symbol} x{contracts} refused - {reason}"));
            return Err(reason);
        }
        let now = self.clock.instant();
        self.watch.entries_sent.retain(|sent| now.saturating_duration_since(*sent) < RATE_WINDOW);
        let today = self.clock.new_york_today();
        let limits = match self.entry_limits() {
            Ok(limits) => limits,
            Err(error) => {
                let reason = format!("invalid risk settings ({error}); no new position is sent");
                self.log(&format!("WARNING: risk check: {symbol} x{contracts} refused - {reason}"));
                return Err(reason);
            }
        };
        if self.watch.loss_stop_day.as_deref() == Some(today.as_str()) && limits.max_daily_loss > Decimal::ZERO {
            let reason = format!("today's loss reached the limit of {} earlier today: no new position today", limits.max_daily_loss);
            self.log(&format!("WARNING: risk check: {symbol} x{contracts} refused - {reason}"));
            return Err(reason);
        }
        // A trade TWS has no position left for (its price unknown, so it is still "open" on record) holds nothing real any more.
        let open_contracts = self
            .trades_stored
            .iter()
            .filter(|t| t.is_open() && t.symbol == symbol && !self.position_gone(t))
            .map(StoredTrade::remaining_qty)
            .chain(self.watch.entries_working.values().filter(|entry| entry.symbol == symbol).map(|entry| entry.contracts))
            .fold(0_u32, u32::saturating_add);
        // An open trade without a quote makes today's result unknown; the closed trades alone still count.
        // The limit is in dollars: trades in another currency are not part of it.
        let today_profit = profit_summary(&self.trades_today_by_currency().0).map(|profit| profit.total().unwrap_or(profit.closed));
        let orders_last_minute = u32::try_from(self.watch.entries_sent.len()).unwrap_or(u32::MAX);
        let state = EntryState { open_contracts, new_contracts: contracts, today_profit, orders_last_minute };
        match check_entry(state, limits) {
            Ok(()) => Ok(()),
            Err(rejection) => {
                if matches!(rejection, EntryRejection::DailyLossReached { .. }) && self.watch.loss_stop_day.as_deref() != Some(today.as_str()) {
                    self.watch.loss_stop_day = Some(today);
                    self.save_loss_stop();
                }
                self.log(&format!("WARNING: risk check: {symbol} x{contracts} refused - {rejection}"));
                Err(rejection.to_string())
            }
        }
    }

    /// Reads the day of the daily loss stop of the last run (once, and again after a switch of the trading mode).
    pub(super) fn load_loss_stop(&mut self) {
        if self.watch.loss_stop_loaded {
            return;
        }
        self.watch.loss_stop_loaded = true;
        if !cfg!(test) {
            self.watch.loss_stop_file = crate::storage::mode_dir(self.link.trading_live).ok().map(|dir| dir.join("loss_stop.json"));
        }
        self.read_loss_stop();
    }

    /// Reads `watch.loss_stop_file`. An unreadable file stops new positions for today: that is the safe side.
    pub(super) fn read_loss_stop(&mut self) {
        let Some(path) = self.watch.loss_stop_file.clone() else { return };
        let today = self.clock.new_york_today();
        match crate::storage::read_json_file::<StoredLossStop>(&path) {
            Ok(stored) if stored.day.as_deref() == Some(today.as_str()) => {
                self.log("Daily loss limit: reached earlier today (before the restart) - no new position today");
                self.watch.loss_stop_day = Some(today);
            }
            Ok(_) => {}
            Err(reason) => {
                self.log(&format!("WARNING: daily loss limit: {reason} - no new position today to be safe"));
                self.watch.loss_stop_day = Some(today);
            }
        }
    }

    fn save_loss_stop(&mut self) {
        let Some(path) = self.watch.loss_stop_file.clone() else { return };
        if let Err(reason) = crate::storage::write_json_file(&path, &StoredLossStop { day: self.watch.loss_stop_day.clone() }) {
            self.log(&format!("WARNING: daily loss limit: {reason} - after a restart new positions may be opened again today"));
        }
    }

    /// Counts an opening order that was sent, for the limit of new orders per minute; the kill switch cancels it until it ends.
    pub(super) fn count_entry_sent(&mut self, order_id: i32, symbol: &str, contracts: u32) {
        let now = self.clock.instant();
        self.watch.entries_sent.push(now);
        self.watch.entries_working.insert(order_id, crate::watch::WorkingEntry { symbol: symbol.to_string(), contracts });
    }

    /// Whether an Instant Order for `contract` closes a position instead of opening one: it buys back the short of an open trade of
    /// this app, sells the long of one, or the account holds this very contract the other way round.
    pub(super) fn instant_order_closes(&self, contract: &IbContract, action: &str, account: &str) -> bool {
        if action == "BUY" && super::orders::closes_an_open_short(&self.trades_stored, contract, account) {
            return true;
        }
        if action == "SELL" && super::orders::closes_an_open_long(&self.trades_stored, contract, account) {
            return true;
        }
        let con_id = contract.con_id.to_string();
        contract.con_id != 0
            && self.positions.iter().any(|position| {
                position.account == account
                    && position.contract_id.trim() == con_id
                    && if action == "BUY" { position.quantity < Decimal::ZERO } else { position.quantity > Decimal::ZERO }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::App;
    use crate::i18n::Page;

    #[test]
    fn an_invalid_risk_setting_refuses_an_entry_instead_of_disabling_the_limit() {
        let mut app = App::new(Some("test".to_string()), Some(Page::Settings));
        app.engine.settings.risk_max_contracts_per_symbol = "abc".to_string();
        let result = app.engine.check_entry_risk("SPX", 1);
        assert!(result.unwrap_err().contains("no new position is sent"));
        assert_eq!(app.engine.watch.entries_sent.len(), 0);
    }

    #[test]
    fn any_unusable_number_of_the_settings_refuses_an_entry_until_it_is_fixed() {
        let mut app = App::new(Some("test".to_string()), Some(Page::Settings));
        assert_eq!(app.engine.settings_input_problem(), None);
        app.engine.settings.close_beyond_stop_pct = "ten".to_string();
        let refused = app.engine.check_entry_risk("SPX", 1).unwrap_err();
        assert!(refused.contains("close beyond stop (percent)"), "{refused}");
        app.engine.settings.close_beyond_stop_pct = "10".to_string();
        assert_eq!(app.engine.check_entry_risk("SPX", 1), Ok(()));
    }

    #[test]
    fn a_settings_file_with_an_unusable_value_is_reported_and_stops_new_positions() {
        let mut app = App::new(Some("test".to_string()), Some(Page::Settings));
        let mut settings = super::super::default_settings();
        settings.daily_profit_target_delay_seconds = "soon".to_string();
        app.engine.apply_loaded_settings(crate::storage::Restored { settings, missing: Vec::new(), unknown: Vec::new(), unusable: Vec::new() });
        let problem = app.engine.settings_problem.clone().expect("reported");
        assert!(problem.contains("daily profit target delay"), "{problem}");
        assert!(app.engine.log_book.lines.iter().any(|line| line.contains("WARNING: Settings file has unusable values")));
        assert!(app.engine.check_entry_risk("SPX", 1).is_err());
    }
}
