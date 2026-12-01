//! The risk check of a new position before its opening order is sent (Settings > Safety Features > Risk limits): the contracts open in
//! its symbol, today's loss and the number of new orders within the last minute (`risk::check_entry`). It applies to template trades
//! (entered by hand, by a schedule, a trigger or a re-entry, and sent again after a margin rejection) and to Instant Orders that open a
//! position. Orders that close or protect a position are never checked.
//!
//! Once today's loss has reached its limit, no new position is opened for the rest of the New York day, even if the loss gets smaller
//! again: a recovering market is no reason to trade on after the day's loss limit.

use super::{profit_summary, App, Decimal, IbContract, StoredTrade};
use risk::{check_entry, EntryLimits, EntryRejection, EntryState};
use std::time::Duration;

/// The window of the limit of new orders per minute.
const RATE_WINDOW: Duration = Duration::from_secs(60);

/// A whole number of a risk setting; empty or 0 turns that limit off.
fn count_setting(text: &str, name: &str) -> Result<u32, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    text.parse::<u32>().map_err(|_| format!("{name} must be a whole number from 0 up"))
}

impl App {
    /// The limits of the settings.
    fn entry_limits(&self) -> Result<EntryLimits, String> {
        let daily_loss = self.settings.risk_max_daily_loss.trim();
        let max_daily_loss = if daily_loss.is_empty() {
            Decimal::ZERO
        } else {
            crate::pricing::parse_decimal(daily_loss)
                .filter(|loss| *loss >= Decimal::ZERO)
                .ok_or_else(|| "daily loss limit must be a non-negative number".to_string())?
        };
        Ok(EntryLimits {
            max_open_per_symbol: count_setting(&self.settings.risk_max_contracts_per_symbol, "maximum open contracts")?,
            max_daily_loss,
            max_orders_per_minute: count_setting(&self.settings.risk_max_orders_per_minute, "maximum orders per minute")?,
        })
    }

    pub(super) fn validate_entry_risk_settings(&self) -> Result<(), String> {
        self.entry_limits()?;
        if !(1..=10).contains(&self.settings.risk_max_contracts_live) {
            return Err("live order limit must be from 1 to 10 contracts".to_string());
        }
        Ok(())
    }

    /// Checks a new position of `contracts` contracts (or combos) in `symbol` against the risk limits. The reason as text when it is
    /// refused; the refusal is logged. A daily loss at its limit stops new positions for the rest of the day.
    pub(super) fn check_entry_risk(&mut self, symbol: &str, contracts: u32) -> Result<(), String> {
        if let Some(problem) = &self.settings_problem {
            return Err(format!("settings need attention before opening a position: {problem}"));
        }
        if let Err(error) = self.validate_entry_risk_settings() {
            let reason = format!("invalid risk settings ({error}); no new position is sent");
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
            .fold(0_u32, u32::saturating_add);
        // An open trade without a quote makes today's result unknown; the closed trades alone still count.
        let today_profit = profit_summary(&self.trades_today).map(|profit| profit.total().unwrap_or(profit.closed));
        let orders_last_minute = u32::try_from(self.watch.entries_sent.len()).unwrap_or(u32::MAX);
        let state = EntryState { open_contracts, new_contracts: contracts, today_profit, orders_last_minute };
        match check_entry(state, limits) {
            Ok(()) => Ok(()),
            Err(rejection) => {
                if matches!(rejection, EntryRejection::DailyLossReached { .. }) {
                    self.watch.loss_stop_day = Some(today);
                }
                self.log(&format!("WARNING: risk check: {symbol} x{contracts} refused - {rejection}"));
                Err(rejection.to_string())
            }
        }
    }

    /// Counts an opening order that was sent, for the limit of new orders per minute.
    pub(super) fn count_entry_sent(&mut self) {
        let now = self.clock.instant();
        self.watch.entries_sent.push(now);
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
                    && if action == "BUY" { position.quantity < 0.0 } else { position.quantity > 0.0 }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{count_setting, App};
    use crate::i18n::Page;

    #[test]
    fn a_risk_setting_accepts_only_a_non_negative_whole_number() {
        assert_eq!(count_setting(" 20 ", "limit"), Ok(20));
        assert_eq!(count_setting("", "limit"), Ok(0));
        assert_eq!(count_setting("0", "limit"), Ok(0));
        assert!(count_setting("-3", "limit").is_err());
        assert!(count_setting("abc", "limit").is_err());
    }

    #[test]
    fn an_invalid_risk_setting_refuses_an_entry_instead_of_disabling_the_limit() {
        let mut app = App::new(Some("test".to_string()), Some(Page::Settings));
        app.settings.risk_max_contracts_per_symbol = "abc".to_string();
        let result = app.check_entry_risk("SPX", 1);
        assert!(result.unwrap_err().contains("no new position is sent"));
        assert_eq!(app.watch.entries_sent.len(), 0);
    }
}
