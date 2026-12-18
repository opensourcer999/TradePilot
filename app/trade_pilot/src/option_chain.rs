//! Live option chains for the configured market-data symbols: one contract lookup per symbol
//! and DTE, which contracts are kept, which strikes get live quotes, and the bid, ask and
//! TWS's model delta. This module only
//! holds the state and the rules; `App` sends the resulting TWS requests.

use crate::storage::SymbolConfig;
use broker::{ContractData, IbContract, TICK_ASK, TICK_BID, TICK_CLOSE, TICK_DELAYED_ASK, TICK_DELAYED_BID, TICK_DELAYED_CLOSE, TICK_DELAYED_LAST, TICK_LAST};
use chrono::{Datelike, NaiveDate, Weekday};
use std::time::{Duration, Instant};
pub use strategy::trade_entry::option_trading_class;

/// TWS's model option computation (`TickType.MODEL_OPTION`) and its delayed variant - the only
/// computation the delta is taken from.
const TICK_MODEL_OPTION: i32 = 13;
const TICK_DELAYED_MODEL_OPTION: i32 = 83;

/// A symbol whose options are followed: one of Settings > Market Data (SPX always), or one followed only for the open trades on it
/// (`ChainSymbol::for_trades`), whose options get quotes only where a trade or a position holds them. The window (points around the
/// underlying price) says which options get quotes in the background, for the trade templates; the Quotes page asks for its own.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainSymbol {
    pub symbol: String,
    /// In Settings > Market Data (or SPX): its expiries are looked up and the nearest one is loaded.
    pub configured: bool,
    /// The DTEs whose chains the trade templates need; they are loaded again in a new session.
    pub dtes: Vec<i32>,
    pub put_otm: f64,
    pub put_itm: f64,
    pub call_otm: f64,
    pub call_itm: f64,
}

/// Points around the underlying price whose options get quotes in the background: puts OTM, puts ITM, calls OTM, calls ITM.
fn default_window(symbol: &str) -> (f64, f64, f64, f64) {
    match symbol {
        "SPX" => (220.0, 20.0, 200.0, 20.0),
        "ES" | "RUT" => (220.0, 20.0, 180.0, 20.0),
        "NDX" => (450.0, 40.0, 360.0, 40.0),
        _ => (25.0, 2.0, 20.0, 2.0),
    }
}

impl ChainSymbol {
    fn new(symbol: &str, configured: bool) -> Self {
        let window = default_window(symbol);
        Self { symbol: symbol.to_string(), configured, dtes: Vec::new(), put_otm: window.0, put_itm: window.1, call_otm: window.2, call_itm: window.3 }
    }

    /// A symbol that is not configured but has open trades.
    pub fn for_trades(symbol: &str) -> Self {
        Self::new(symbol, false)
    }

    /// A symbol of Settings > Market Data.
    pub fn configured(symbol: &str) -> Self {
        Self::new(symbol, true)
    }

    /// Settings > Market Data > Configure Symbols, with SPX always first.
    pub fn from_settings(configs: &[SymbolConfig]) -> Vec<Self> {
        let mut symbols = vec![Self::configured("SPX")];
        for config in configs {
            let symbol = config.symbol.trim().to_uppercase();
            if !symbol.is_empty() && !symbols.iter().any(|s| s.symbol == symbol) {
                symbols.push(Self::configured(&symbol));
            }
        }
        symbols
    }

    /// Whether its options near the price get quotes in the background.
    fn has_window(&self) -> bool {
        self.configured || !self.dtes.is_empty()
    }
}

/// The underlying index's own security type and quote exchange - the handful this app follows by name; every
/// other symbol is a US-listed stock. Its *options* are a separate question (`option_exchange_currency`): SPX/RUT/NDX
/// options still clear through SMART in USD even though the index itself quotes on CBOE/RUSSELL/NASDAQ.
fn underlying_market(symbol: &str) -> Option<(&'static str, &'static str)> {
    match symbol {
        "SPX" | "XSP" => Some(("IND", "CBOE")),
        "RUT" => Some(("IND", "RUSSELL")),
        "NDX" => Some(("IND", "NASDAQ")),
        "DAX" => Some(("IND", "EUREX")),
        _ => None,
    }
}

/// The exchange and currency of `symbol`'s *options* - SMART/USD, except for the non-US-dollar indices
/// `strategy::trade_entry::index_exchange_currency` knows by name (DAX, say), whose options do not clear through
/// SMART at all. Without this, a position imported from TWS on one of them gets its orders and quote requests
/// built as if it were a US stock, which TWS answers with nothing (see `Engine::check_missing_quotes`'s "Trade Quotes
/// Missing").
fn option_exchange_currency(symbol: &str) -> (&'static str, &'static str) {
    strategy::trade_entry::index_exchange_currency(symbol).unwrap_or(("SMART", "USD"))
}

/// The underlying's own quote contract (its security type and live-quote exchange).
pub fn underlying_contract(symbol: &str) -> IbContract {
    let (sec_type, exchange) = underlying_market(symbol).unwrap_or(("STK", "SMART"));
    let currency = if sec_type == "IND" { option_exchange_currency(symbol).1 } else { "USD" };
    IbContract {
        symbol: symbol.to_string(),
        sec_type: sec_type.to_string(),
        exchange: exchange.to_string(),
        currency: currency.to_string(),
        ..IbContract::default()
    }
}

/// The contract-details lookup that returns every option of `symbol` expiring on `expiry`.
pub fn option_chain_lookup(symbol: &str, expiry: &str) -> IbContract {
    let (exchange, currency) = option_exchange_currency(symbol);
    IbContract {
        symbol: symbol.to_string(),
        sec_type: "OPT".to_string(),
        exchange: exchange.to_string(),
        currency: currency.to_string(),
        last_trade_date_or_contract_month: expiry.to_string(),
        ..IbContract::default()
    }
}

/// The expiration for a DTE: today plus `dte` calendar days, weekdays only.
pub fn expiry_for_dte(today: NaiveDate, dte: i32) -> Option<String> {
    let expiry = today.checked_add_days(chrono::Days::new(u64::try_from(dte).ok()?))?;
    if matches!(expiry.weekday(), Weekday::Sat | Weekday::Sun) {
        return None;
    }
    Some(expiry.format("%Y%m%d").to_string())
}

/// Options only in the trading class `option_trading_class` names for their symbol (SPXW, RUTW, NDXP, ODAX), and for every
/// other symbol only the standard class named like the symbol.
pub fn accepts_contract(data: &ContractData) -> bool {
    if data.sec_type != "OPT" {
        return false;
    }
    match option_trading_class(&data.symbol) {
        Some(class) => data.trading_class == class,
        None => data.trading_class.is_empty() || data.trading_class == data.symbol,
    }
}

/// One option of a loaded chain (contract, bid, ask, delta).
#[derive(Clone, Debug, PartialEq)]
pub struct OptionContract {
    pub con_id: i32,
    pub symbol: String,
    pub right: String,
    pub strike: f64,
    pub expiry: String,
    pub local_symbol: String,
    /// The live-quote ticker id while subscribed.
    pub req_id: Option<i32>,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub delta: Option<f64>,
    /// The implied volatility of TWS's model (0.2 = 20 % a year).
    pub implied_vol: Option<f64>,
    /// Local time of the last bid/ask change.
    pub updated: Option<String>,
    /// When the last bid/ask arrived (for "`OutDated`").
    pub updated_at: Option<Instant>,
    /// When the live quote under `req_id` was asked for (`silent_lines`).
    pub requested_at: Option<Instant>,
}

impl OptionContract {
    /// Symbol, expiry, strike and right, as the log names an option.
    pub fn label(&self) -> String {
        format!("{} {} {} {}", self.symbol, self.expiry, self.strike, self.right)
    }

    pub fn mid(&self) -> Option<f64> {
        match (self.bid, self.ask) {
            (Some(bid), Some(ask)) if bid >= 0.0 && ask >= 0.0 => Some(f64::midpoint(bid, ask)),
            _ => None,
        }
    }

    /// The live-quote request for this option.
    pub fn market_data_contract(&self) -> IbContract {
        let (exchange, currency) = option_exchange_currency(&self.symbol);
        IbContract {
            con_id: self.con_id,
            symbol: self.symbol.clone(),
            sec_type: "OPT".to_string(),
            last_trade_date_or_contract_month: self.expiry.clone(),
            strike: self.strike,
            right: self.right.clone(),
            exchange: exchange.to_string(),
            currency: currency.to_string(),
            ..IbContract::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Underlying {
    pub symbol: String,
    pub req_id: i32,
    pub price: Option<f64>,
    /// When `price` last changed .
    pub price_at: Option<Instant>,
    /// Whether the option-contract lookups for this symbol were sent (on its first price).
    pub chain_requested: bool,
}

/// All option-chain state of one TWS session.
#[derive(Debug, Default)]
pub struct OptionChains {
    pub symbols: Vec<ChainSymbol>,
    pub underlyings: Vec<Underlying>,
    pub contracts: Vec<OptionContract>,
    /// Outstanding contract lookups: (request id, symbol, expiry).
    pub pending_lookups: Vec<(i32, String, String)>,
    /// The (symbol, expiry) chains looked up this session for open trades (`trade_needs`): each once, so an expiry TWS has no options
    /// for is not asked again every few seconds.
    pub trade_lookups: Vec<(String, String)>,
    /// The (symbol, tick type) pairs whose first option computation was written to the log this session.
    pub computations_logged: Vec<(String, i32)>,
    /// Market data lines TWS refused to start (`line_refused`): there is nothing to cancel for them.
    pub refused_lines: Vec<i32>,
    /// The (symbol, expiry) chains the Quotes page asked for this session: each once, so an expiry TWS has no options for is not
    /// asked again on every frame.
    pub quotes_lookups: Vec<(String, String)>,
    /// The expiries TWS lists for each configured symbol.
    pub expiry_lookups: Vec<crate::option_params::OptionParamsLookup>,
    /// The options (contract ids) whose silent line was reported with a warning and not yet reported back (`silent_lines`).
    pub silent_reported: Vec<i32>,
}

/// What the open trades need of the chains that is not there yet (`OptionChains::trade_needs`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TradeNeeds {
    /// Symbols to follow: neither configured nor followed yet.
    pub symbols: Vec<String>,
    /// (symbol, expiry) chains to look up: not loaded, not asked for and not looked up for a trade before in this session.
    pub lookups: Vec<(String, String)>,
}

/// Market data a symbol's lines should carry but do not (`OptionChains::data_gaps`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingData {
    /// The underlying has no price.
    UnderlyingPrice,
    /// None of the subscribed options has a bid or an ask.
    BidAsk,
    /// None of the subscribed options has a delta from TWS's option model.
    Delta,
}

/// One kind of market data missing for a symbol; `lines` is the number of subscribed options concerned (0 for the underlying).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataGap {
    pub symbol: String,
    pub missing: MissingData,
    pub lines: usize,
}

impl DataGap {
    /// The key the watcher tracks this gap by.
    pub fn key(&self) -> String {
        format!("market data {} {:?}", self.symbol, self.missing)
    }

    pub fn describe(&self) -> String {
        match self.missing {
            MissingData::UnderlyingPrice => format!("{}: no price for the underlying", self.symbol),
            MissingData::BidAsk => format!("{}: none of the {} subscribed options has a bid or ask", self.symbol, self.lines),
            MissingData::Delta => format!("{}: none of the {} subscribed options has a delta from TWS", self.symbol, self.lines),
        }
    }
}

/// What the subscription manager wants changed: contract indexes to subscribe and to cancel.
#[derive(Debug, Default, PartialEq)]
pub struct SubscriptionPlan {
    pub subscribe: Vec<usize>,
    pub cancel: Vec<usize>,
}

impl OptionChains {
    pub fn is_started(&self) -> bool {
        !self.underlyings.is_empty()
    }

    /// What the open trades (`wanted`: each its symbol and the expiries of its options) need so their options can get live quotes: a
    /// symbol that is not followed (its underlying gives the price the subscriptions are planned around) and the chain of each expiry
    /// that is not loaded. A quote needs the option in a loaded chain (see `subscription_plan`).
    pub fn trade_needs(&self, wanted: &[(String, Vec<String>)]) -> TradeNeeds {
        let mut needs = TradeNeeds::default();
        for (symbol, expiries) in wanted {
            if !self.symbols.iter().any(|s| s.symbol == *symbol) && !needs.symbols.contains(symbol) {
                needs.symbols.push(symbol.clone());
            }
            for expiry in expiries.iter().filter(|e| !e.is_empty()) {
                let key = (symbol.clone(), expiry.clone());
                let loaded = self.contracts.iter().any(|c| c.symbol == *symbol && c.expiry == *expiry);
                let asked = self.pending_lookups.iter().any(|(_, s, e)| s == symbol && e == expiry);
                if !loaded && !asked && !self.trade_lookups.contains(&key) && !needs.lookups.contains(&key) {
                    needs.lookups.push(key);
                }
            }
        }
        needs
    }

    /// The market data missing right now, per symbol whose options are US-listed (the watcher runs in the US session only, so
    /// another market's hours would raise false alarms). An option is judged by all subscribed options of its symbol together:
    /// a few lines without a delta are normal (a real session had 3 of 89 without one), all of them without one is not (a real
    /// session had none for hours, until TWS was restarted).
    pub fn data_gaps(&self) -> Vec<DataGap> {
        let mut gaps = Vec::new();
        for underlying in self.underlyings.iter().filter(|u| option_exchange_currency(&u.symbol) == ("SMART", "USD")) {
            let symbol = &underlying.symbol;
            if underlying.price.is_none() {
                gaps.push(DataGap { symbol: symbol.clone(), missing: MissingData::UnderlyingPrice, lines: 0 });
            }
            let subscribed: Vec<&OptionContract> = self.contracts.iter().filter(|c| c.symbol == *symbol && c.req_id.is_some()).collect();
            if subscribed.is_empty() {
                continue;
            }
            if subscribed.iter().all(|c| c.bid.is_none() && c.ask.is_none()) {
                gaps.push(DataGap { symbol: symbol.clone(), missing: MissingData::BidAsk, lines: subscribed.len() });
            }
            if subscribed.iter().all(|c| c.delta.is_none()) {
                gaps.push(DataGap { symbol: symbol.clone(), missing: MissingData::Delta, lines: subscribed.len() });
            }
        }
        gaps
    }

    /// TWS refused to start market data line `req_id` of an underlying or an option of the chains.
    pub fn line_refused(&mut self, req_id: i32) {
        let ours = self.underlyings.iter().any(|u| u.req_id == req_id) || self.contracts.iter().any(|c| c.req_id == Some(req_id));
        if ours && !self.refused_lines.contains(&req_id) {
            self.refused_lines.push(req_id);
        }
    }

    /// Whether TWS refused the price line of `symbol`'s underlying (no market data subscription for it).
    pub fn underlying_refused(&self, symbol: &str) -> bool {
        self.underlyings.iter().any(|u| u.symbol == symbol && self.refused_lines.contains(&u.req_id))
    }

    /// Line `req_id` is given up: whether it has to be cancelled at TWS (it does not when TWS refused to start it).
    pub fn forget_line(&mut self, req_id: i32) -> bool {
        let refused = self.refused_lines.contains(&req_id);
        self.refused_lines.retain(|id| *id != req_id);
        !refused
    }

    /// Stops following `symbol`: its underlying, its options, its lookups and what was logged for it are dropped. Returns the market
    /// data lines to cancel at TWS.
    pub fn drop_symbol(&mut self, symbol: &str) -> Vec<i32> {
        let mut lines: Vec<i32> = self.underlyings.iter().filter(|u| u.symbol == symbol).map(|u| u.req_id).collect();
        lines.extend(self.contracts.iter().filter(|c| c.symbol == symbol).filter_map(|c| c.req_id));
        self.symbols.retain(|s| s.symbol != symbol);
        self.underlyings.retain(|u| u.symbol != symbol);
        self.contracts.retain(|c| c.symbol != symbol);
        self.pending_lookups.retain(|(_, s, _)| s != symbol);
        self.trade_lookups.retain(|(s, _)| s != symbol);
        self.quotes_lookups.retain(|(s, _)| s != symbol);
        self.computations_logged.retain(|(s, _)| s != symbol);
        self.expiry_lookups.retain(|l| l.symbol != symbol);
        lines.retain(|req_id| self.forget_line(*req_id));
        lines
    }

    pub fn subscribed_count(&self) -> usize {
        self.contracts.iter().filter(|c| c.req_id.is_some()).count()
    }

    pub fn price(&self, symbol: &str) -> Option<f64> {
        self.underlyings.iter().find(|u| u.symbol == symbol).and_then(|u| u.price)
    }

    /// Adds a contract from a chain lookup this session sent; ignores anything else, contracts
    /// not listed in the chain, and duplicates.
    pub fn add_contract(&mut self, data: &ContractData) -> bool {
        if !self.pending_lookups.iter().any(|(id, _, _)| *id == data.req_id) || !accepts_contract(data) {
            return false;
        }
        if self.contracts.iter().any(|c| c.con_id == data.con_id) {
            return false;
        }
        self.contracts.push(OptionContract {
            con_id: data.con_id,
            symbol: data.symbol.clone(),
            right: data.right.clone(),
            strike: data.strike,
            expiry: data.expiry.clone(),
            local_symbol: data.local_symbol.clone(),
            req_id: None,
            bid: None,
            ask: None,
            delta: None,
            implied_vol: None,
            updated: None,
            updated_at: None,
            requested_at: None,
        });
        true
    }

    pub fn lookup_finished(&mut self, req_id: i32) -> bool {
        let before = self.pending_lookups.len();
        self.pending_lookups.retain(|(id, _, _)| *id != req_id);
        before != self.pending_lookups.len()
    }

    /// A price tick for an underlying (its last price; while the market is shut and no price is known yet, the close) or
    /// for a subscribed option (bid/ask). Returns the symbol whose chain should now be looked up,
    /// when this was its first price.
    ///
    /// The close tick is the close of the previous day (IB TWS API, Tick Types: tick 9 "Close Price"), so it never replaces a
    /// price already known. On 18-12-2026 after the close TWS's option model used SPX 7306.67; once the line was asked for again,
    /// the close tick 7196.60 came and the chain was laid around the day before.
    pub fn on_price(&mut self, ticker_id: i32, tick_type: i32, price: f64, market_open: bool, now: &str, at: Instant) -> Option<String> {
        if let Some(underlying) = self.underlyings.iter_mut().find(|u| u.req_id == ticker_id) {
            let is_last = matches!(tick_type, TICK_LAST | TICK_DELAYED_LAST);
            let is_close = matches!(tick_type, TICK_CLOSE | TICK_DELAYED_CLOSE);
            if price > 0.0 && (is_last || (is_close && !market_open && underlying.price.is_none())) {
                underlying.price = Some(price);
                underlying.price_at = Some(at);
                if !underlying.chain_requested {
                    underlying.chain_requested = true;
                    return Some(underlying.symbol.clone());
                }
            }
            return None;
        }
        if let Some(contract) = self.contracts.iter_mut().find(|c| c.req_id == Some(ticker_id)) {
            match tick_type {
                TICK_BID | TICK_DELAYED_BID => contract.bid = Some(price),
                TICK_ASK | TICK_DELAYED_ASK => contract.ask = Some(price),
                _ => return None,
            }
            contract.updated = Some(now.to_string());
            contract.updated_at = Some(at);
        }
        None
    }

    /// The model delta of a subscribed option (|delta| < 1). Returns a log line for the first option computation of each tick type
    /// per symbol, so the log shows which computations TWS sends for a symbol and whether they carry a delta.
    pub fn on_delta(&mut self, ticker_id: i32, tick_type: i32, delta: Option<f64>, implied_vol: Option<f64>) -> Option<String> {
        let contract = self.contracts.iter_mut().find(|c| c.req_id == Some(ticker_id))?;
        let key = (contract.symbol.clone(), tick_type);
        let line = (!self.computations_logged.contains(&key)).then(|| {
            let value = delta.map_or_else(|| "not computed".to_string(), |d| format!("{d:.4}"));
            format!(
                "First option computation for {}: tick type {tick_type}, delta {value} (reqId {ticker_id}, {} {} {})",
                contract.symbol, contract.expiry, contract.strike, contract.right
            )
        });
        if line.is_some() {
            self.computations_logged.push(key);
        }
        if matches!(tick_type, TICK_MODEL_OPTION | TICK_DELAYED_MODEL_OPTION) {
            if let Some(delta) = delta.filter(|d| d.abs() < 1.0) {
                contract.delta = Some(delta);
            }
            if let Some(implied_vol) = implied_vol {
                contract.implied_vol = Some(implied_vol);
            }
        }
        line
    }

    /// How much nearer to the price (as a share of it) an option that has a line counts than one that has none: about two strikes of the
    /// SPX, so the options at the edge of the budget do not flap.
    const KEEP_MARGIN: f64 = 0.0015;

    /// Which options get a market data line: those held (a position or an open trade), then those the Quotes page shows (`shown`),
    /// then, for the trade templates, puts from price - `put_otm` to price + `put_itm` and calls from price - `call_itm` to
    /// price + `call_otm`. Every other line is cancelled.
    ///
    /// The broker allows only so many market data lines at once (`budget` for the options): the held options always get one,
    /// the others in the order above and, within it, the strikes nearest to the price first; whatever does not fit is not
    /// subscribed. Nearness is measured as a share of the price, so symbols of very different prices share the lines fairly: in
    /// points every strike of a stock near 50 would be nearer than almost every strike of the SPX.
    pub fn subscription_plan(&self, held_con_ids: &[i32], shown_con_ids: &[i32], budget: usize) -> SubscriptionPlan {
        let mut plan = SubscriptionPlan::default();
        // (index, rank of why it is wanted: 0 held, 1 shown, 2 window; distance to the price as a share of it; subscribed).
        let mut wanted: Vec<(usize, u8, f64, bool)> = Vec::new();
        for (i, contract) in self.contracts.iter().enumerate() {
            let Some(config) = self.symbols.iter().find(|s| s.symbol == contract.symbol) else { continue };
            let Some(price) = self.price(&contract.symbol) else { continue };
            // A symbol followed only for its trades has no window: just the options held get a line.
            let in_window = config.has_window()
                && match contract.right.as_str() {
                    "P" => contract.strike >= price - config.put_otm && contract.strike <= price + config.put_itm,
                    "C" => contract.strike >= price - config.call_itm && contract.strike <= price + config.call_otm,
                    _ => false,
                };
            let rank = if held_con_ids.contains(&contract.con_id) {
                0
            } else if shown_con_ids.contains(&contract.con_id) {
                1
            } else if in_window {
                2
            } else {
                if contract.req_id.is_some() {
                    plan.cancel.push(i);
                }
                continue;
            };
            // A line that is open counts as a little nearer than it is: a price that moves back and forth over a strike must not
            // drop it and take it again every few seconds, which would leave it without a delta each time.
            let subscribed = contract.req_id.is_some();
            let distance = (contract.strike - price).abs() / price.abs().max(f64::MIN_POSITIVE) - if subscribed { Self::KEEP_MARGIN } else { 0.0 };
            wanted.push((i, rank, distance, subscribed));
        }
        wanted.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.total_cmp(&b.2)));
        for (position, (i, rank, _, subscribed)) in wanted.into_iter().enumerate() {
            let fits = rank == 0 || position < budget;
            match (fits, subscribed) {
                (true, false) => plan.subscribe.push(i),
                (false, true) => plan.cancel.push(i),
                _ => {}
            }
        }
        plan.subscribe.sort_unstable();
        plan.cancel.sort_unstable();
        plan
    }

    /// Forgets a cancelled subscription's quote: bid, ask, delta and implied volatility are reset.
    pub fn clear_quote(&mut self, index: usize) {
        if let Some(contract) = self.contracts.get_mut(index) {
            contract.req_id = None;
            contract.bid = None;
            contract.ask = None;
            contract.delta = None;
            contract.implied_vol = None;
            contract.updated = None;
            contract.updated_at = None;
            contract.requested_at = None;
        }
    }

    /// The options among `held_con_ids` whose line has carried neither a bid nor an ask for `after` since it was asked for, in a
    /// US-listed symbol (the caller judges only while the US session is open). TWS refused lines are left out: asking again does
    /// not start them. In a real session (18-12-2026) the options of the open trades showed no bid or ask for two hours after TWS
    /// was back with IB (1102), while other options of the same chain had quotes.
    pub fn silent_lines(&self, held_con_ids: &[i32], now: Instant, after: Duration) -> Vec<usize> {
        self.contracts
            .iter()
            .enumerate()
            .filter(|(_, c)| held_con_ids.contains(&c.con_id) && option_exchange_currency(&c.symbol) == ("SMART", "USD"))
            .filter(|(_, c)| c.req_id.is_some_and(|id| !self.refused_lines.contains(&id)))
            .filter(|(_, c)| c.updated_at.is_none() && c.requested_at.is_some_and(|at| now.saturating_duration_since(at) >= after))
            .map(|(i, _)| i)
            .collect()
    }

    /// Distinct expirations loaded for `symbol`, ascending.
    pub fn expiries(&self, symbol: &str) -> Vec<String> {
        let mut expiries: Vec<String> = self.contracts.iter().filter(|c| c.symbol == symbol).map(|c| c.expiry.clone()).collect();
        expiries.sort();
        expiries.dedup();
        expiries
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_days::expiry;

    fn data(req_id: i32, con_id: i32, symbol: &str, class: &str, right: &str, strike: f64) -> ContractData {
        ContractData {
            req_id,
            con_id,
            symbol: symbol.into(),
            sec_type: "OPT".into(),
            expiry: expiry(-3),
            strike,
            right: right.into(),
            exchange: "SMART".into(),
            currency: "USD".into(),
            local_symbol: String::new(),
            trading_class: class.into(),
        }
    }

    fn spx_chain() -> OptionChains {
        let mut chains = OptionChains {
            symbols: ChainSymbol::from_settings(&[]),
            underlyings: vec![Underlying { symbol: "SPX".into(), req_id: 6001, price: None, price_at: None, chain_requested: false }],
            ..OptionChains::default()
        };
        chains.pending_lookups.push((6002, "SPX".into(), expiry(-3)));
        chains
    }

    #[test]
    fn spx_is_always_followed_first_and_each_configured_symbol_once() {
        let config = |symbol: &str| SymbolConfig { symbol: symbol.into() };
        let names = |symbols: Vec<ChainSymbol>| symbols.into_iter().map(|s| (s.symbol, s.configured)).collect::<Vec<_>>();
        assert_eq!(names(ChainSymbol::from_settings(&[])), [("SPX".to_string(), true)]);
        assert_eq!(
            names(ChainSymbol::from_settings(&[config(" iwm "), config("SPY"), config("spx"), config("IWM"), config("")])),
            [("SPX".to_string(), true), ("IWM".to_string(), true), ("SPY".to_string(), true)],
            "upper case, SPX first, no duplicates, no empty names"
        );
        let spx = &ChainSymbol::from_settings(&[])[0];
        assert!(spx.dtes.is_empty() && spx.has_window());
        assert!(!ChainSymbol::for_trades("DAX").has_window(), "a symbol followed only for its trades");
    }

    #[test]
    fn dte_expirations_skip_weekends() {
        // The Thursday before the test day.
        let thursday = crate::clock::test_days::test_day() - chrono::Duration::days(4);
        assert_eq!(expiry_for_dte(thursday, 0), Some(expiry(-4)));
        assert_eq!(expiry_for_dte(thursday, 1), Some(expiry(-3)));
        assert_eq!(expiry_for_dte(thursday, 2), None, "Saturday");
        assert_eq!(expiry_for_dte(thursday, 4), Some(expiry(0)));
    }

    #[test]
    fn only_the_weekly_trading_classes_are_kept() {
        assert!(accepts_contract(&data(1, 1, "SPX", "SPXW", "P", 6000.0)));
        assert!(!accepts_contract(&data(1, 1, "SPX", "SPX", "P", 6000.0)), "AM-settled monthly SPX is skipped");
        assert!(accepts_contract(&data(1, 1, "IWM", "IWM", "C", 240.0)));
        assert!(!accepts_contract(&data(1, 1, "IWM", "2IWM", "C", 240.0)), "non-standard (adjusted) class");
        assert!(accepts_contract(&data(1, 1, "DAX", "ODAX", "P", 24100.0)), "the DAX's standard class is not named like the symbol");
        assert!(!accepts_contract(&data(1, 1, "DAX", "DAX", "P", 24100.0)));
    }

    #[test]
    fn the_first_underlying_price_triggers_the_chain_lookup_once() {
        let mut chains = spx_chain();
        assert_eq!(chains.on_price(6001, TICK_CLOSE, 6700.0, true, "t", Instant::now()), None, "close is ignored while the market is open");
        assert_eq!(chains.on_price(6001, TICK_LAST, 6700.0, true, "t", Instant::now()), Some("SPX".into()));
        assert_eq!(chains.on_price(6001, TICK_LAST, 6701.0, true, "t", Instant::now()), None);
        assert_eq!(chains.price("SPX"), Some(6701.0));
    }

    /// After the close of 18-12-2026 SPX stood at 7306.67 and the line asked for again sent the close of the day before, 7196.60. The
    /// close only stands in while no price is known, and a last price replaces it.
    #[test]
    fn the_close_of_the_day_before_never_replaces_a_known_price() {
        let mut chains = spx_chain();
        chains.on_price(6001, TICK_LAST, 7306.67, false, "t", Instant::now());
        chains.on_price(6001, TICK_CLOSE, 7196.6, false, "t", Instant::now());
        assert_eq!(chains.price("SPX"), Some(7306.67));

        let mut chains = spx_chain();
        assert_eq!(chains.on_price(6001, TICK_CLOSE, 7196.6, false, "t", Instant::now()), Some("SPX".into()), "a stand-in before any last price");
        assert_eq!(chains.price("SPX"), Some(7196.6));
        chains.on_price(6001, TICK_LAST, 7306.67, false, "t", Instant::now());
        assert_eq!(chains.price("SPX"), Some(7306.67));
        chains.on_price(6001, TICK_CLOSE, 7196.6, false, "t", Instant::now());
        assert_eq!(chains.price("SPX"), Some(7306.67));
    }

    #[test]
    fn strikes_inside_the_window_are_subscribed_and_those_outside_cancelled() {
        let mut chains = spx_chain();
        chains.on_price(6001, TICK_LAST, 6700.0, true, "t", Instant::now());
        for (con_id, right, strike) in
            [(1, "P", 6480.0), (2, "P", 6470.0), (3, "P", 6720.0), (4, "P", 6730.0), (5, "C", 6900.0), (6, "C", 6901.0), (7, "C", 6680.0)]
        {
            assert!(chains.add_contract(&data(6002, con_id, "SPX", "SPXW", right, strike)));
        }
        chains.contracts[1].req_id = Some(9);
        let plan = chains.subscription_plan(&[4], &[], 100);
        // Puts 6480..6720, calls 6680..6900; con 4 is outside but held, con 2 is subscribed but outside.
        assert_eq!(plan, SubscriptionPlan { subscribe: vec![0, 2, 3, 4, 6], cancel: vec![1] });
    }

    #[test]
    fn a_line_budget_keeps_the_held_options_and_the_strikes_nearest_to_the_price() {
        let mut chains = spx_chain();
        chains.on_price(6001, TICK_LAST, 6700.0, true, "t", Instant::now());
        for (con_id, strike) in [(1, 6690.0), (2, 6600.0), (3, 6695.0), (4, 6500.0)] {
            assert!(chains.add_contract(&data(6002, con_id, "SPX", "SPXW", "P", strike)));
        }
        // Room for two lines, one of them taken by the held option 4 (the farthest strike).
        let plan = chains.subscription_plan(&[4], &[], 2);
        assert_eq!(plan.subscribe, vec![2, 3], "the held one and the strike next to the price");
        // A subscribed option that no longer fits is cancelled.
        chains.contracts[1].req_id = Some(9);
        let plan = chains.subscription_plan(&[4], &[], 2);
        assert_eq!(plan.cancel, vec![1]);
    }

    #[test]
    fn the_options_the_quotes_page_shows_come_after_the_held_ones_and_before_the_window() {
        let mut chains = spx_chain();
        chains.on_price(6001, TICK_LAST, 6700.0, true, "t", Instant::now());
        // 6690 is in the window, 6000 far outside it but shown, 6500 held.
        for (con_id, strike) in [(1, 6690.0), (2, 6000.0), (3, 6500.0)] {
            assert!(chains.add_contract(&data(6002, con_id, "SPX", "SPXW", "P", strike)));
        }
        assert_eq!(chains.subscription_plan(&[3], &[2], 2).subscribe, vec![1, 2], "held, then shown; the window gets no line");
        assert_eq!(chains.subscription_plan(&[3], &[], 2).subscribe, vec![0, 2], "not shown: no line far outside the window");
    }

    #[test]
    fn symbols_of_different_prices_share_the_line_budget_by_distance_as_a_share_of_the_price() {
        let mut chains = spx_chain();
        chains.symbols.push(ChainSymbol::configured("INTC"));
        chains.underlyings.push(Underlying { symbol: "INTC".into(), req_id: 6003, price: Some(50.0), price_at: None, chain_requested: true });
        chains.pending_lookups.push((6004, "INTC".into(), expiry(-3)));
        chains.on_price(6001, TICK_LAST, 6700.0, true, "t", Instant::now());
        // SPX 6690 is 0.15 % away, INTC 45 is 10 % away (in points: 10 against 5).
        assert!(chains.add_contract(&data(6002, 1, "SPX", "SPXW", "P", 6690.0)));
        assert!(chains.add_contract(&data(6004, 2, "INTC", "INTC", "P", 45.0)));
        let plan = chains.subscription_plan(&[], &[], 1);
        assert_eq!(plan.subscribe, vec![0], "the SPX strike is the nearer one");
    }

    #[test]
    fn an_option_at_the_edge_of_the_budget_keeps_its_line_when_the_price_moves_a_little() {
        let mut chains = spx_chain();
        chains.on_price(6001, TICK_LAST, 6700.0, true, "t", Instant::now());
        // Room for one line: the strike 6595 (distance 105) has it, 6600 (distance 100) is just nearer.
        for (con_id, strike) in [(1, 6600.0), (2, 6595.0)] {
            assert!(chains.add_contract(&data(6002, con_id, "SPX", "SPXW", "P", strike)));
        }
        chains.contracts[1].req_id = Some(9);
        let plan = chains.subscription_plan(&[], &[], 1);
        assert_eq!(plan, SubscriptionPlan::default(), "no change for a difference of five points");
        // A clearly nearer strike does take the line.
        assert!(chains.add_contract(&data(6002, 3, "SPX", "SPXW", "P", 6690.0)));
        let plan = chains.subscription_plan(&[], &[], 1);
        assert_eq!((plan.subscribe, plan.cancel), (vec![2], vec![1]));
    }

    #[test]
    fn option_ticks_and_model_deltas_land_on_the_subscribed_contract() {
        let mut chains = spx_chain();
        chains.add_contract(&data(6002, 1, "SPX", "SPXW", "P", 6650.0));
        chains.contracts[0].req_id = Some(7001);
        chains.on_price(7001, TICK_BID, 3.1, true, "10:00:01", Instant::now());
        chains.on_price(7001, TICK_ASK, 3.3, true, "10:00:02", Instant::now());
        let model = chains.on_delta(7001, 13, Some(-0.18), None);
        assert!(chains.on_delta(7001, 13, Some(-0.19), None).is_none(), "only the first computation of a tick type is logged");
        assert!(chains.on_delta(7001, 13, Some(-0.18), None).is_none());
        assert_eq!(chains.on_delta(7001, 10, None, None).as_deref().map(|l| l.contains("tick type 10, delta not computed")), Some(true));
        assert!(model.is_some_and(|l| l.starts_with("First option computation for SPX: tick type 13, delta -0.1800 (reqId 7001")));
        assert!(chains.on_delta(9999, 13, Some(-0.2), None).is_none(), "no subscribed option");
        let c = &chains.contracts[0];
        assert_eq!((c.bid, c.ask, c.delta, c.updated.as_deref()), (Some(3.1), Some(3.3), Some(-0.18), Some("10:00:02")));
        assert!((c.mid().unwrap() - 3.2).abs() < 1e-9);
    }

    #[test]
    fn data_gaps_name_what_every_subscribed_option_of_a_symbol_lacks() {
        let mut chains = spx_chain();
        chains.underlyings = vec![Underlying { symbol: "SPX".into(), req_id: 1, price: None, price_at: None, chain_requested: true }];
        assert_eq!(chains.data_gaps(), [DataGap { symbol: "SPX".into(), missing: MissingData::UnderlyingPrice, lines: 0 }]);
        chains.underlyings[0].price = Some(6700.0);
        chains.add_contract(&data(6002, 1, "SPX", "SPXW", "P", 6650.0));
        chains.add_contract(&data(6002, 2, "SPX", "SPXW", "P", 6640.0));
        chains.contracts[0].req_id = Some(7001);
        chains.contracts[1].req_id = Some(7002);
        let kinds = |c: &OptionChains| c.data_gaps().iter().map(|g| (g.missing, g.lines)).collect::<Vec<_>>();
        assert_eq!(kinds(&chains), [(MissingData::BidAsk, 2), (MissingData::Delta, 2)]);
        chains.on_price(7001, TICK_BID, 3.1, true, "10:00:01", Instant::now());
        assert_eq!(kinds(&chains), [(MissingData::Delta, 2)], "one option with a bid is enough");
        chains.on_delta(7002, 13, Some(-0.2), None);
        assert_eq!(chains.data_gaps(), []);
        // Another market's hours are not known here: its symbols are not judged.
        chains.underlyings.push(Underlying { symbol: "DAX".into(), req_id: 2, price: None, price_at: None, chain_requested: false });
        assert_eq!(chains.data_gaps(), []);
    }

    #[test]
    fn a_dropped_symbol_leaves_no_trace_and_refused_lines_are_not_cancelled() {
        let mut chains = spx_chain();
        chains.underlyings = vec![
            Underlying { symbol: "SPX".into(), req_id: 1, price: Some(6700.0), price_at: None, chain_requested: true },
            Underlying { symbol: "DAX".into(), req_id: 2, price: None, price_at: None, chain_requested: false },
        ];
        chains.add_contract(&data(6002, 10, "SPX", "SPXW", "P", 6650.0));
        chains.contracts[0].req_id = Some(7001);
        chains.line_refused(2);
        chains.line_refused(999);
        assert_eq!(chains.refused_lines, [2], "only lines of the chains");
        assert_eq!(chains.drop_symbol("DAX"), Vec::<i32>::new(), "TWS refused its line: nothing to cancel");
        assert_eq!(chains.drop_symbol("SPX"), [1, 7001]);
        assert!(chains.underlyings.is_empty() && chains.contracts.is_empty() && chains.pending_lookups.is_empty());
        assert!(chains.symbols.iter().all(|s| s.symbol != "SPX"));
        assert_eq!(chains.refused_lines, Vec::<i32>::new());
    }

    #[test]
    fn contracts_from_unknown_lookups_or_duplicates_are_ignored() {
        let mut chains = spx_chain();
        assert!(!chains.add_contract(&data(1234, 1, "SPX", "SPXW", "P", 6000.0)));
        assert!(chains.add_contract(&data(6002, 1, "SPX", "SPXW", "P", 6000.0)));
        assert!(!chains.add_contract(&data(6002, 1, "SPX", "SPXW", "P", 6000.0)));
        assert!(chains.lookup_finished(6002));
        assert!(!chains.lookup_finished(6002));
    }

    #[test]
    fn open_trades_ask_for_the_symbol_and_the_expiries_no_setting_loads_each_once() {
        let mut chains = spx_chain();
        chains.contracts.push(OptionContract {
            con_id: 1,
            symbol: "SPX".into(),
            right: "P".into(),
            strike: 6650.0,
            expiry: expiry(4),
            local_symbol: String::new(),
            req_id: None,
            bid: None,
            ask: None,
            delta: None,
            implied_vol: None,
            updated: None,
            updated_at: None,
            requested_at: None,
        });
        let wanted = vec![("SPX".to_string(), vec![expiry(4), expiry(-3), expiry(32)]), ("INTC".to_string(), vec![expiry(32), String::new()])];
        let needs = chains.trade_needs(&wanted);
        assert_eq!(needs.symbols, ["INTC"], "SPX is configured");
        assert_eq!(
            needs.lookups,
            [("SPX".to_string(), expiry(32)), ("INTC".to_string(), expiry(32))],
            "the expiry in 4 days is loaded, the one 3 days back asked for already"
        );
        chains.trade_lookups.extend(needs.lookups);
        assert_eq!(chains.trade_needs(&wanted).lookups, Vec::<(String, String)>::new(), "each chain is looked up once a session");
    }

    #[test]
    fn a_symbol_followed_only_for_its_trades_gets_lines_for_the_held_options_only() {
        let mut chains = OptionChains { symbols: vec![ChainSymbol::for_trades("INTC")], ..OptionChains::default() };
        chains.underlyings.push(Underlying { symbol: "INTC".into(), req_id: 7001, price: Some(57.0), price_at: None, chain_requested: true });
        chains.pending_lookups.push((7002, "INTC".into(), expiry(-3)));
        for (con_id, strike) in [(55, 55.0), (57, 57.0), (60, 60.0)] {
            assert!(chains.add_contract(&data(7002, con_id, "INTC", "INTC", "P", strike)));
        }
        let plan = chains.subscription_plan(&[60, 55], &[], 100);
        let subscribed: Vec<i32> = plan.subscribe.iter().filter_map(|i| chains.contracts.get(*i)).map(|c| c.con_id).collect();
        assert_eq!(subscribed, [55, 60], "not the 57 at the price: no window");
    }
}
