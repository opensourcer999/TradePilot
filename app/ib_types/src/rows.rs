//! What TWS reports about working orders and positions.

use rust_decimal::Decimal;

/// What an `openOrder` message says about a working order: its contract and the order fields that come before every
/// version-dependent part of the message (see `parse_open_order`).
#[derive(Clone, Debug, PartialEq)]
pub struct OpenOrderInfo {
    /// The order id.
    pub order_id: i32,
    /// The contract id (0 for a combo).
    pub con_id: i32,
    /// The symbol.
    pub symbol: String,
    /// The security type ("OPT", "BAG", ...).
    pub sec_type: String,
    /// The expiry (yyyyMMdd) of an option; empty for a combo.
    pub expiry: String,
    /// The strike of an option (0 for a combo).
    pub strike: Decimal,
    /// "P" or "C" for an option; empty for a combo.
    pub right: String,
    /// "BUY" or "SELL".
    pub action: String,
    /// The order's quantity, exact as TWS sent it (0 for an empty field).
    pub total_quantity: Decimal,
    /// "LMT", "STP", "STP LMT", "REL", "MKT", ...
    pub order_type: String,
    /// The limit price; `None` when the order has none.
    pub limit_price: Option<Decimal>,
    /// The stop price (or the offset of a relative or trailing order); `None` when the order has none.
    pub aux_price: Option<Decimal>,
    /// The time in force ("DAY", "GTC", ...).
    pub tif: String,
    /// The OCA group; empty without one.
    pub oca_group: String,
    /// The account.
    pub account: String,
    /// The order reference (`TraPi-12 (SL)` for an order of this app).
    pub order_ref: String,
    /// The API client that placed the order (`IBApi.Order.ClientId`).
    pub client_id: i32,
    /// The id TWS gives the order, the same for every client (`IBApi.Order.PermId`).
    pub perm_id: i64,
    /// The legs of a combo order (`IBApi.Contract.ComboLegs`); empty for an order of one contract, `None` when that part of the
    /// message cannot be read (see `open_order_combo_legs`).
    pub combo_legs: Option<Vec<OpenOrderLeg>>,
    /// The stop price of a trailing stop (`IBApi.Order.TrailStopPrice`); `None` when TWS sends none.
    pub trail_stop_price: Option<Decimal>,
}

/// One leg of a combo order as `openOrder` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenOrderLeg {
    /// The contract id of the leg.
    pub con_id: i32,
    /// How many of the leg go with one combo.
    pub ratio: i32,
    /// "BUY" or "SELL".
    pub action: String,
}

/// One position TWS reports (`position`).
#[derive(Clone)]
pub struct Position {
    /// The account.
    pub account: String,
    /// The contract id.
    pub contract_id: String,
    /// The symbol.
    pub symbol: String,
    /// The security type (OPT, STK ...).
    pub security_type: String,
    /// The expiry (yyyyMMdd) of an option or future; empty otherwise.
    pub expiry: String,
    /// The strike of an option (0 otherwise).
    pub strike: Decimal,
    /// "P" or "C" for an option; empty otherwise.
    pub right: String,
    /// How many units one contract stands for (100 for an SPX option, 50 for an ES option); `None` when TWS sends none (a stock).
    pub multiplier: Option<Decimal>,
    /// The quantity (negative = short), exact as TWS sent it; it can have decimals (fractional positions).
    pub quantity: Decimal,
    /// The average cost, when TWS sends it (message version 3+) and has set it.
    pub average_cost: Option<Decimal>,
}

impl Position {
    /// The contract id as a number; `None` when TWS sent one that is not.
    #[must_use]
    pub fn con_id(&self) -> Option<i32> {
        self.contract_id.trim().parse().ok()
    }

    /// Whether this is the position of the contract `con_id` in `account`.
    #[must_use]
    pub fn is_of(&self, account: &str, con_id: i32) -> bool {
        self.account == account && self.con_id() == Some(con_id)
    }
}
