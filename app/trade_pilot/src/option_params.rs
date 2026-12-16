//! Which expiries and strikes TWS lists for the options of an underlying. TWS does not answer `reqSecDefOptParams` reliably by
//! symbol alone, so the underlying's contract id is looked up first (`reqContractDetails`) and the parameters are asked for with
//! it. This module only holds the state of one such lookup; `App` sends the requests.

/// Where a lookup stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LookupState {
    #[default]
    Idle,
    /// Waiting for the underlying's contract id.
    Resolving,
    /// Waiting for the expiries and strikes.
    Fetching,
    /// TWS sent its lists (they may be empty).
    Done,
    /// TWS ended the contract lookup without a contract.
    NotResolved,
    /// TWS answered with an error ("TWS 200: ...").
    Failed(String),
}

/// One lookup of the expiries and strikes of an underlying's options.
#[derive(Clone, Debug, Default)]
pub struct OptionParamsLookup {
    /// The underlying looked up (upper case) and its security type ("IND", "STK", ...).
    pub symbol: String,
    pub sec_type: String,
    pub state: LookupState,
    /// Ascending, as TWS writes them (yyyyMMdd), merged over all exchanges.
    pub expirations: Vec<String>,
    /// Ascending, merged over all exchanges.
    pub strikes: Vec<f64>,
    contract_req_id: Option<i32>,
    params_req_id: Option<i32>,
}

impl OptionParamsLookup {
    /// A lookup of `symbol` that has not started yet.
    pub fn for_symbol(symbol: &str) -> Self {
        Self { symbol: symbol.to_string(), ..Self::default() }
    }

    /// Starts a lookup of `symbol` whose contract lookup is `req_id`; what an earlier lookup found is dropped.
    pub fn start(&mut self, symbol: &str, sec_type: &str, req_id: i32) {
        *self = Self {
            symbol: symbol.to_string(),
            sec_type: sec_type.to_string(),
            state: LookupState::Resolving,
            contract_req_id: Some(req_id),
            ..Self::default()
        };
    }

    /// Whether the lookup waits for request `req_id`.
    pub fn waits_for(&self, req_id: i32) -> bool {
        self.contract_req_id == Some(req_id) || self.params_req_id == Some(req_id)
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, LookupState::Resolving | LookupState::Fetching)
    }

    /// Whether a contract of lookup `req_id` is the one to ask the parameters for: the first one of this lookup. TWS can send
    /// several contracts for one lookup.
    pub fn takes_contract(&self, req_id: i32) -> bool {
        self.contract_req_id == Some(req_id) && self.params_req_id.is_none()
    }

    /// The parameters were asked for with request `req_id`.
    pub fn params_requested(&mut self, req_id: i32) {
        self.params_req_id = Some(req_id);
        self.state = LookupState::Fetching;
    }

    /// TWS ended contract lookup `req_id`.
    pub fn on_contract_end(&mut self, req_id: i32) {
        if self.contract_req_id == Some(req_id) {
            self.contract_req_id = None;
            if self.params_req_id.is_none() {
                self.state = LookupState::NotResolved;
            }
        }
    }

    /// An error of TWS about request `req_id`; `text` is "TWS <code>: <message>". Returns whether it ended this lookup.
    pub fn on_error(&mut self, req_id: i32, text: &str) -> bool {
        if self.contract_req_id != Some(req_id) && self.params_req_id != Some(req_id) {
            return false;
        }
        self.contract_req_id = None;
        self.params_req_id = None;
        self.state = LookupState::Failed(text.to_string());
        true
    }

    /// The parameters of one exchange; TWS sends one message per exchange the options trade on.
    pub fn on_params(&mut self, req_id: i32, expirations: &[String], strikes: &[f64]) {
        if self.params_req_id != Some(req_id) {
            return;
        }
        for expiration in expirations {
            if !self.expirations.contains(expiration) {
                self.expirations.push(expiration.clone());
            }
        }
        for strike in strikes {
            if !self.strikes.contains(strike) {
                self.strikes.push(*strike);
            }
        }
    }

    /// TWS sent all parameters of request `req_id`.
    pub fn on_params_end(&mut self, req_id: i32) {
        if self.params_req_id == Some(req_id) {
            self.params_req_id = None;
            self.expirations.sort();
            self.strikes.sort_by(f64::total_cmp);
            self.state = LookupState::Done;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_days::expiry;

    #[test]
    fn a_lookup_runs_from_the_contract_to_the_merged_parameters() {
        let mut lookup = OptionParamsLookup::default();
        lookup.start("SPY", "STK", 10);
        assert!(lookup.is_running());
        assert!(lookup.takes_contract(10));
        assert!(!lookup.takes_contract(11), "another request");
        lookup.params_requested(12);
        assert!(!lookup.takes_contract(10), "only the first contract of the lookup");
        lookup.on_contract_end(10);
        assert_eq!(lookup.state, LookupState::Fetching);
        lookup.on_params(12, &[expiry(60), expiry(32)], &[600.0, 590.0]);
        lookup.on_params(12, &[expiry(32)], &[590.0, 610.0]);
        lookup.on_params(99, &[expiry(400)], &[1.0]);
        lookup.on_params_end(12);
        assert_eq!(lookup.state, LookupState::Done);
        assert_eq!(lookup.expirations, [expiry(32), expiry(60)]);
        assert_eq!(lookup.strikes, [590.0, 600.0, 610.0]);
    }

    #[test]
    fn a_lookup_without_a_contract_or_with_an_error_ends_with_the_reason() {
        let mut lookup = OptionParamsLookup::default();
        lookup.start("XYZ", "STK", 10);
        lookup.on_contract_end(10);
        assert_eq!(lookup.state, LookupState::NotResolved);

        lookup.start("XYZ", "STK", 20);
        assert!(!lookup.on_error(21, "TWS 200: other"));
        assert!(lookup.on_error(20, "TWS 200: No security definition has been found for the request"));
        assert_eq!(lookup.state, LookupState::Failed("TWS 200: No security definition has been found for the request".into()));
        assert!(!lookup.is_running());
    }
}
