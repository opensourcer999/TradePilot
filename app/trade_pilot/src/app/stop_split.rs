//! Settings > Trading Features > "IronFly/IronCondor - Full Stop Split": carries out the split of `strategy::trade_split` on the open
//! trades.
//!
//! It goes in steps, each once TWS has confirmed the one before: first the stop (and stop-limit) of the trade is cancelled, then its
//! profit targets, then the trade is split into its two sides, and each side gets a profit target and a stop of its own. Once started
//! the split is finished even if the short has gained again meanwhile: the trade has no stop by then, and the sides carry the same
//! stop price. A split starts only while the market is open, the safety gate holds and TWS is connected; one that has started goes
//! on also when the switch is turned off, and it is kept over a restart (`split_pending.json`), since the trade has no stop until it
//! is finished. While no order can be sent it waits, and says so: the trade has no stop meanwhile.

use super::attach::working_target_ids;
use super::engine::Engine;
use super::{chain_quote, fix_price, live_legs, trade_exit, App, Decimal, Instant, StopAdjustments, StoredTrade, TradeStatus};
use crate::setting_numbers::NumberField;
use std::time::Duration;
use strategy::trade_split::{split_due, split_sides, splittable, ShortQuote};

/// A cancel of the split that TWS has not confirmed is sent again after this pause.
const SPLIT_RETRY: Duration = Duration::from_secs(30);
/// How far above the cost to close a side's target is put when the target is reached already.
const TARGET_ABOVE_ASK: Decimal = Decimal::from_parts(10, 0, 0, false, 2);

/// The target of a side: lowered to the cost to close plus 0.10 when that cost is below it already (it would fill at once), else as
/// it is. `None` without a target.
pub(super) fn side_target(target: Option<Decimal>, ask: Option<Decimal>) -> Option<Decimal> {
    let target = target?;
    match ask.filter(|ask| *ask > Decimal::ZERO) {
        Some(ask) if ask < target => ask.checked_add(TARGET_ABOVE_ASK),
        _ => Some(target),
    }
}

/// The step of a split that has started, by what the trade still has working.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SplitStep {
    /// The stop (or stop-limit) is cancelled first.
    CancelStop,
    /// Then the profit targets.
    CancelTargets,
    /// No exit order is left: the trade is split.
    Split,
}

/// What comes next for a trade whose split has started.
pub(super) fn split_step(trade: &StoredTrade) -> SplitStep {
    if trade.stop_order_id.is_some() || trade.stop_limit_order_id.is_some() {
        SplitStep::CancelStop
    } else if !working_target_ids(trade).is_empty() {
        SplitStep::CancelTargets
    } else {
        SplitStep::Split
    }
}

impl App {}

/// The stop record of a side whose trade had none (it was placed before the legs of the stop were kept): the stop of the template on
/// the side's short.
fn fresh_stop_record(template: &super::TradeTemplate, side: &StoredTrade) -> StopAdjustments {
    let short = side.short_put.as_ref().or(side.short_call.as_ref()).map(|leg| leg.con_id);
    StopAdjustments {
        order_type: template.stop_order_type.clone(),
        stop: side.stop_price.map(|p| p.normalize().to_string()),
        trailing_offset: Some(template.stop_offset.to_string()),
        limit_offset: template.stop_limit_offset,
        market_offset: template.stop_limit_market_offset,
        legs: short.map(|con_id| vec![(con_id, 1, false)]).unwrap_or_default(),
        trigger_method: template.stop_trigger,
        outside_rth: template.order_flags.extended_hour_stop,
        ..StopAdjustments::default()
    }
}

impl Engine {
    /// Whether the full stop split of `trade` has started (its exit orders are left alone by the
    /// stop adjustments and conversions meanwhile).
    pub(super) fn split_started(&self, trade: &StoredTrade) -> bool {
        self.watch.split_pending.contains_key(&trade.key())
    }

    /// A split that has started cannot go on (the safety gate is shut - the kill switch, say - or TWS is not connected): said once,
    /// as a warning, a notice and a missing-stop mail, since the trade's stop may be cancelled already.
    fn split_waits(&mut self, trade: &StoredTrade) {
        if !self.watch.split_paused.insert(trade.key()) {
            return;
        }
        let label = trade.label();
        self.log(&format!(
            "WARNING: full stop split of {label} waits: no order can be sent (safety gate or kill switch, or not connected) - the trade may have NO stop until it goes on"
        ));
        self.show_notice(format!(
            "{label}: {}",
            self.tr(
                "the full stop split waits - no order can be sent; the trade may have no stop",
                "Der Full-Stop-Split wartet - es kann keine Order gesendet werden; der Trade hat evtl. keinen Stop"
            )
        ));
        self.notify_missing_stop(&[format!("{label}: the full stop split waits, no order can be sent - the trade may have NO stop")]);
    }

    /// The split of the trade `key` is over: forgotten, also in the file.
    fn end_split(&mut self, key: &str) -> Option<StoredTrade> {
        self.watch.split_paused.remove(key);
        let snapshot = self.watch.split_pending.remove(key);
        self.save_split_pending();
        snapshot
    }

    /// Reads the splits that had started before the last end of the app (once, and again after a switch of the trading mode): those
    /// of trades still open go on.
    pub(super) fn load_split_pending(&mut self) {
        if self.watch.split_loaded {
            return;
        }
        self.watch.split_loaded = true;
        if !cfg!(test) {
            self.watch.split_file = crate::storage::mode_dir(self.link.trading_live).ok().map(|dir| dir.join("split_pending.json"));
        }
        self.read_split_pending();
    }

    /// Reads `watch.split_file`.
    pub(super) fn read_split_pending(&mut self) {
        let Some(path) = self.watch.split_file.clone() else { return };
        match crate::storage::read_json_file::<std::collections::HashMap<String, StoredTrade>>(&path) {
            Ok(stored) => {
                for (key, snapshot) in stored {
                    if self.trades_stored.iter().any(|t| t.is_open() && t.key() == key) {
                        self.log(&format!("Full stop split of {} goes on after the restart", snapshot.label()));
                        self.watch.split_pending.insert(key, snapshot);
                    }
                }
            }
            Err(reason) => self.log(&format!("WARNING: full stop split: {reason} - a split that had started is not known")),
        }
    }

    fn save_split_pending(&mut self) {
        let Some(path) = self.watch.split_file.clone() else { return };
        if let Err(reason) = crate::storage::write_json_file(&path, &self.watch.split_pending) {
            self.log(&format!("WARNING: full stop split: {reason} - after a restart a split that has started may not go on"));
        }
    }

    /// Whether the split of `trade` is to start now: it is one the split applies to, a short is at the price, and the fills of its
    /// legs are known (a split that could not be finished would leave the trade without a stop).
    fn split_wanted(&self, trade: &StoredTrade, price: Decimal) -> bool {
        let Some(template) = self.template_of(trade) else { return false };
        let stop_wanted = trade_exit::StopOrderType::parse(&template.stop_order_type).is_some_and(|kind| kind != trade_exit::StopOrderType::None);
        if !splittable(trade, &template.stop_type, stop_wanted) {
            return false;
        }
        let quote = |leg: Option<&crate::storage::StoredLeg>| {
            let quote = chain_quote(&self.chains, leg?.con_id)?;
            Some(ShortQuote { bid: Some(quote.bid).filter(|bid| *bid >= Decimal::ZERO), ask: quote.ask })
        };
        split_due(quote(trade.short_put.as_ref()), quote(trade.short_call.as_ref()), price) && split_sides(trade, &self.exec_history).is_ok()
    }
}

impl Engine {
    /// One look at every open trade the split applies to (see the module).
    pub(super) fn check_stop_splits(&mut self, instant: Instant) {
        let can_send = self.trading_allowed() && self.tws_cmd_sender.is_some();
        let starts = self.settings.convert_flags.iron_fly_stop_split_enabled && can_send && self.market_is_open();
        let price = if starts { NumberField::SplitPrice.value(&self.settings).ok() } else { None };
        if price.is_none() && self.watch.split_pending.is_empty() {
            return;
        }
        for index in 0..self.trades_stored.len() {
            let Some(trade) = self.trades_stored.get(index).cloned() else { continue };
            let started = self.split_started(&trade);
            if started && !trade.is_open() {
                // Closed meanwhile (its profit target filled before it was cancelled, say): nothing is left to split.
                if !trade.is_split() {
                    self.log(&format!("Full stop split of {}: the trade ended meanwhile - not split", trade.label()));
                }
                self.end_split(&trade.key());
                continue;
            }
            if started && !can_send {
                self.split_waits(&trade);
                continue;
            }
            if !started {
                let Some(price) = price else { continue };
                if !self.split_wanted(&trade, price) {
                    continue;
                }
                self.log(&format!("Full stop split of {}: a short is at a bid of {price} or below - cancelling the stop", trade.label()));
                self.watch.split_pending.insert(trade.key(), trade.clone());
                self.save_split_pending();
            }
            self.watch.split_paused.remove(&trade.key());
            self.split_tick(index, &trade, instant);
        }
    }

    /// The next step of a split that has started.
    fn split_tick(&mut self, index: usize, trade: &StoredTrade, instant: Instant) {
        let step = split_step(trade);
        let prefix = format!("{}/", trade.key());
        if step == SplitStep::Split {
            self.watch.split_tried.retain(|key, _| !key.starts_with(&prefix));
            self.split_trade(index, trade);
            return;
        }
        let key = format!("{prefix}{step:?}");
        if self.watch.split_tried.get(&key).is_some_and(|at| instant.saturating_duration_since(*at) < SPLIT_RETRY) {
            return;
        }
        self.watch.split_tried.insert(key, instant);
        let ids: Vec<i32> = match step {
            SplitStep::CancelStop => [trade.stop_order_id, trade.stop_limit_order_id].into_iter().flatten().collect(),
            SplitStep::CancelTargets | SplitStep::Split => working_target_ids(trade),
        };
        for id in ids {
            self.log(&format!("Cancel {id} (full stop split of {})", trade.label()));
            if self.submit_cancel(id).is_ok() {
                self.watch.user_cancelled.insert(id);
            }
        }
    }

    /// Splits the trade at `index`, whose exit orders are all gone, into its two sides, and places the exits of each side.
    fn split_trade(&mut self, index: usize, trade: &StoredTrade) {
        let label = trade.label();
        let snapshot = self.end_split(&trade.key());
        // The prices of the cancelled stop and target are taken from the trade as it was when the split started.
        let mut basis = trade.clone();
        if let Some(before) = snapshot {
            basis.stop_price = before.stop_price;
            basis.profit_price = before.profit_price;
            basis.adjustments = before.adjustments;
            if let (Some(levels), Some(old)) = (basis.exit_levels.as_mut(), before.exit_levels) {
                levels.prices = old.prices;
            }
        } else {
            self.log(&format!("WARNING: full stop split of {label}: the prices of its old stop and target are not known (TradePilot was restarted)"));
        }
        let sides = match split_sides(&basis, &self.exec_history) {
            Ok(sides) => sides,
            Err(reason) => {
                self.log(&format!("WARNING: full stop split of {label} NOT made: {reason} - the trade has NO stop and NO target"));
                self.notify_missing_stop(&[format!("{label}: the full stop split could not be made - the trade has no stop")]);
                return;
            }
        };
        let mut split = trade.clone();
        split.status = TradeStatus::Split.as_str().to_string();
        self.save_trade(index, split);
        let names: Vec<String> = sides.iter().map(|side| format!("{} at {}", side.label(), side.price_open)).collect();
        self.log(&format!("Trade split: {label} into {}", names.join(" and ")));
        let template = self.template_of(trade).cloned();
        for mut side in sides {
            if side.adjustments.is_none() {
                side.adjustments = template.as_ref().map(|template| fresh_stop_record(template, &side));
            }
            self.store_new_trade(&side);
            self.trades_stored.push(side);
            self.pending.trade_log_dirty = true;
            self.place_side_exits(self.trades_stored.len() - 1);
        }
        self.refresh_trades(self.clock.instant(), true);
    }

    /// The profit target and then the stop of a side just split off (the stop joins the target's OCA group).
    fn place_side_exits(&mut self, index: usize) {
        let Some(side) = self.trades_stored.get(index).cloned() else { return };
        let label = side.label();
        let legs = trade_exit::close_legs(&side);
        let ask = live_legs(&side, &self.chains).and_then(|legs| legs.current_ask(&side.trade_type));
        let target = side_target(side.profit_price, ask).and_then(|price| fix_price(price, &side.symbol, legs.len()));
        if target != side.profit_price {
            self.log(&format!(
                "{label}: the target is lowered to {} (the side costs {} to close now)",
                target.map_or_else(|| "-".to_string(), |t| t.normalize().to_string()),
                ask.map_or_else(|| "-".to_string(), |a| a.normalize().to_string())
            ));
        }
        let mut cleared = side.clone();
        cleared.profit_price = None;
        if let (Some(target), Some(contract), Some(first_id)) = (target, trade_exit::exit_contract(&side, &legs), self.next_order_id) {
            // With levels hit before, the new target becomes the order of the level that is next (see `place_attached_exits`).
            self.place_attached_exits(index, &cleared, contract, None, Some(target), first_id, &legs);
        } else {
            self.log(&format!("WARNING: {label}: NO profit target placed (no target price, or the order cannot be built)"));
        }
        if self.trades_stored.get(index).and_then(|t| t.adjustments.as_ref()).is_some_and(|a| a.stop.is_some()) {
            self.place_replacement_stop(index);
        } else {
            self.log(&format!("WARNING: {label}: NO stop placed (its price is not known)"));
            self.notify_missing_stop(&[format!("{label}: no stop could be placed after the full stop split")]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::d;

    #[test]
    fn a_target_that_is_reached_already_is_lowered_to_ten_cents_above_the_ask() {
        assert_eq!(side_target(Some(d("1.50")), Some(d("1.00"))), Some(d("1.10")));
        assert_eq!(side_target(Some(d("1.50")), Some(d("1.60"))), Some(d("1.50")), "not reached");
        assert_eq!(side_target(Some(d("1.50")), None), Some(d("1.50")), "no quote");
        assert_eq!(side_target(Some(d("1.50")), Some(d("0"))), Some(d("1.50")), "an ask of 0 is none");
        assert_eq!(side_target(None, Some(d("1.00"))), None);
    }
}
