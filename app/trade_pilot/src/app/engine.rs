//! The trading part of the app, without the user interface: the trades and what watches them, the schedules, the option chains, the
//! positions, the TWS session and connection, the clock, and the channel the orders go to TWS through. The pages of `App` show and
//! change it. The methods of `Engine` sit in the module of their subject (`orders`, `alerts`, `stop_split` ...), next to what is left
//! of the user interface there.

use super::log_book::{level_of, LogBook};
use super::{
    default_risk_limits, executions_path, indicators, kill_switch, load_executions, load_trades, mask_account, stored_commissions, todays_stored_trades,
    trades_path, AllOrdersListing, Clock, Condition, ExecutionRow, ExitCoverage, FeeIndex, Lang, LinkFlags, LoadedFlags, OptionChains, OrderRiskLimits,
    PendingFlags, PendingTemplateOrder, PersistedSettings, Position, QuoteRow, ScheduleState, SentTemplateOrder, StoredExecution, StoredTrade, TradeRecord,
    TradeTemplate, TwsCommand, TwsEvent, TwsSession,
};
use broker::{IbContract, IbOrder};
use risk::KillSwitch;
use rust_decimal::Decimal;
use std::collections::HashSet;
use std::sync::mpsc;
use std::time::Instant;

/// The trading state of the app.
pub(super) struct Engine {
    /// The state of the connection: Live or Paper, disconnected by the user, live data requested.
    pub(super) link: LinkFlags,
    /// The stored trades `trades_today` is computed from, valued at the chain quotes every second.
    pub(super) trades_stored: Vec<StoredTrade>,
    pub(super) positions: Vec<Position>,
    /// The kill switch: on, it blocks every new order (see `kill_switch`).
    pub(super) kill_switch: KillSwitch,
    /// What the kill switch keeps track of: the opening orders to cancel, the cancels waiting for TWS, its question.
    pub(super) kill: kill_switch::KillState,
    pub(super) tws_cmd_sender: Option<mpsc::Sender<TwsCommand>>,
    /// The TWS session: status, start, what it reported.
    pub(super) session: TwsSession,
    /// What the watchers behind the warning mails remember (see `watch`).
    pub(super) watch: crate::watch::WatchState,
    /// Option chains of the configured symbols (Quotes page, later the trade engine).
    pub(super) chains: OptionChains,
    /// The schedules (`schedules.json`).
    pub(super) schedule: ScheduleState,
    /// Where every time the app reads comes from (`coding_guideline.md` section 7).
    pub(super) clock: Box<dyn Clock>,
    /// The log: the lines shown and the daily log file.
    pub(super) log_book: LogBook,
    /// The settings as the Settings page edits them; every change is saved (`settings_saved` of `App` is what is on disk). The
    /// logic works with these.
    pub(super) settings: PersistedSettings,
    /// Where the threads of the app hand their answers to the event loop (the same channel as the answers of TWS).
    pub(super) event_sender: mpsc::Sender<TwsEvent>,
    /// Why the last template "Enter Trade" sent nothing, or the sent order's status: the line under the Enter Trade button.
    pub(super) template_status: Option<String>,
    /// A message of `template_status` that fades after a few seconds (a refusal, not an order status): its text and when it goes.
    pub(super) template_notice: Option<(String, Instant)>,
    /// Every saved condition of the mode.
    pub(super) conditions: Vec<Condition>,
    pub(super) quotes: Vec<QuoteRow>,
    pub(super) indicators: indicators::IndicatorState,
    pub(super) templates: Vec<TradeTemplate>,
    pub(super) trades_last_refresh: Instant,
    /// All stored trades for the Trade Log report (refreshed after an import and on request).
    pub(super) trade_log: Vec<StoredTrade>,
    /// Settings problems are shown in Settings and prevent orders until explicitly corrected and saved.
    pub(super) settings_problem: Option<String>,
    /// The template order waiting for confirmation (a schedule run sends it at once).
    pub(super) template_pending: Option<PendingTemplateOrder>,
    /// A trade was edited (stop/target sent): the selection of the Dashboard ends with it (`App::take_trade_edited`).
    pub(super) trade_edited: bool,
    /// Template orders sent this session.
    pub(super) template_orders: Vec<SentTemplateOrder>,
    /// The last order of the Instant Order ticket that went to TWS.
    pub(super) instant_order: SentInstantOrder,
    pub(super) account_summary: Vec<(String, String, String, String)>,
    /// The positions of `portfolio_account` as TWS values them (market price, market value, profit), kept up to date by TWS.
    pub(super) portfolio: Vec<broker::PortfolioRow>,
    /// The account whose portfolio values were asked for in this session (TWS sends them for one account at a time).
    pub(super) portfolio_account: Option<String>,
    pub(super) today_trades: Vec<ExecutionRow>,
    /// Every execution seen so far (loaded from disk at start): TWS itself only keeps the
    /// current trading day, the trades are rebuilt from this history (`trade_rebuild`).
    pub(super) exec_history: Vec<StoredExecution>,
    /// The executions of `exec_history` by order, for the fees of the trades; built again once the executions have changed.
    pub(super) fee_index: std::cell::RefCell<FeeIndex>,
    /// The commission TWS charged per execution (`commissionReport`), by execution id, in dollars.
    pub(super) commissions: std::collections::HashMap<String, Decimal>,
    /// Trades this app opened today - recorded when a template
    /// order fills (stored in `trades.json`); the Dashboard's figures are computed from it.
    pub(super) trades_today: Vec<TradeRecord>,
    pub(super) risk_limits: OrderRiskLimits,
    pub(super) next_order_id: Option<i32>,
    /// The orders TWS reported as still working since `reqOpenOrders` was sent; `None` while no
    /// such request is answered (see `reconcile_open_orders`).
    pub(super) open_orders_snapshot: Option<Vec<i32>>,
    /// The working orders of other API clients from the last listing (`request_all_open_orders`), one per perm id: while one touches
    /// a trade, no stop or target of this app is sent for it (`other_client_lock`).
    pub(super) other_client_orders: Vec<broker::OpenOrderInfo>,
    /// How far the exit orders reach (see `check_stop_coverage`).
    pub(super) exit_coverage: ExitCoverage,
    /// The day (yyyy-MM-dd, local) the trades were last exported automatically for (see `daily_csv_tick`).
    pub(super) csv_exported_day: Option<String>,
    /// The local day the daily jobs last ran on (see `housekeeping_tick`).
    pub(super) housekeeping_day: Option<chrono::NaiveDate>,
    /// Calendars (order id, strikes) whose near expiration was already reported this run.
    pub(super) calendar_expiry_warned: Vec<(i32, String)>,
    /// Open trades (by `StoredTrade::key`) the log already warned about: TWS reports no position left for any of their legs, but no
    /// fill that closed them can be found among today's executions (see `check_closed_positions`).
    pub(super) position_gone_warned: HashSet<String>,
    pub(super) next_req_id: i32,
    pub(super) chains_last_manage: Instant,
    /// Which parts of the account data TWS has sent completely.
    pub(super) loaded: LoadedFlags,
    /// Work that is still to do: the trade log to refresh, the open orders to ask for.
    pub(super) pending: PendingFlags,
}

impl Engine {
    /// The state at the start, in Live or Paper Trading mode: the stored trades of today, not connected yet.
    pub(super) fn new(trading_live: bool, clock: Box<dyn Clock>, log_book: LogBook, settings: PersistedSettings, event_sender: mpsc::Sender<TwsEvent>) -> Self {
        let now = clock.instant();
        Self {
            link: LinkFlags { trading_live, user_disconnected: false, live_data_requested: false },
            trades_stored: todays_stored_trades(trading_live, clock.as_ref()),
            positions: Vec::new(),
            kill_switch: KillSwitch::new(),
            kill: kill_switch::KillState::default(),
            tws_cmd_sender: None,
            session: TwsSession::new(clock.instant()),
            watch: crate::watch::WatchState::default(),
            chains: OptionChains::default(),
            schedule: ScheduleState::default(),
            clock,
            log_book,
            settings,
            event_sender,
            template_status: None,
            template_notice: None,
            conditions: Vec::new(),
            quotes: Vec::new(),
            indicators: indicators::IndicatorState::default(),
            templates: Vec::new(),
            trades_last_refresh: now,
            trade_log: if cfg!(test) { Vec::new() } else { trades_path(trading_live).map(|p| load_trades(&p)).unwrap_or_default() },
            settings_problem: None,
            template_pending: None,
            trade_edited: false,
            template_orders: Vec::new(),
            instant_order: SentInstantOrder::default(),
            account_summary: Vec::new(),
            portfolio: Vec::new(),
            portfolio_account: None,
            today_trades: Vec::new(),
            exec_history: if cfg!(test) { Vec::new() } else { executions_path(trading_live).map(|p| load_executions(&p)).unwrap_or_default() },
            fee_index: std::cell::RefCell::default(),
            commissions: stored_commissions(trading_live),
            trades_today: Vec::new(),
            risk_limits: default_risk_limits(),
            next_order_id: None,
            open_orders_snapshot: None,
            other_client_orders: Vec::new(),
            exit_coverage: ExitCoverage::default(),
            csv_exported_day: None,
            housekeeping_day: None,
            calendar_expiry_warned: Vec::new(),
            position_gone_warned: HashSet::new(),
            next_req_id: 5001,
            chains_last_manage: now,
            loaded: LoadedFlags { account_summary_loaded: false, positions_loaded: false, today_trades_loaded: false },
            pending: PendingFlags { trade_log_dirty: true, open_orders_requested: false, all_orders: AllOrdersListing::NotAsked },
        }
    }

    /// The text in the language of the screens.
    pub(super) fn tr(&self, en: &'static str, de: &'static str) -> &'static str {
        match self.settings.lang {
            Lang::En => en,
            Lang::De => de,
        }
    }

    /// Writes `message` to the log and the Logs page ("WARNING: ..." as a warning).
    pub(super) fn log(&mut self, message: &str) {
        self.write_log(level_of(message), message, true, &[]);
    }

    /// Writes `message` to the log as a DEBUG line; on the Logs page only when Settings says so.
    pub(super) fn debug(&mut self, message: &str) {
        let shown = self.debug_shown();
        self.write_log("DEBUG", message, shown, &[]);
    }

    /// Whether DEBUG lines are shown on the Logs page (Settings > Logging).
    pub(super) fn debug_shown(&self) -> bool {
        self.settings.view_flags.settings_logging_debug
    }

    /// `trade` is still open on record, but TWS reports no position left for any of its legs (`check_closed_positions` could not find
    /// the price it closed at). Only "Mark Closed" may resolve it: a closed trade must not keep offering order actions (`coding_guideline.md`
    /// section 8), and sending a new order for a position that is not there would do nothing useful at best.
    pub(super) fn position_gone(&self, trade: &StoredTrade) -> bool {
        // Before TWS has reported its positions once (just connected, or a test that never sends any), an empty `self.positions`
        // is not evidence of anything: nothing is "gone" yet, it simply has not been heard from (`coding_guideline.md` section 0).
        self.loaded.positions_loaded && !self.just_opened(trade) && crate::reconcile::position_gone(trade, &self.positions)
    }

    /// `trade` was filled less than `POSITION_REPORT_WAIT` ago: TWS reports the fill before the positions it leads to.
    pub(super) fn just_opened(&self, trade: &StoredTrade) -> bool {
        let wait = chrono::Duration::from_std(super::POSITION_REPORT_WAIT).unwrap_or_default();
        chrono::NaiveDateTime::parse_from_str(&trade.opened, "%d-%m-%Y %H:%M:%S").is_ok_and(|opened| (self.clock.local().naive_local() - opened).abs() < wait)
    }

    /// Today's trades in dollars and those in another currency (DAX in EUR): every dollar sum - the Dashboard's figures, the daily loss
    /// limit, the daily profit target - is taken over the first only, since amounts in two currencies cannot be added.
    pub(super) fn trades_today_by_currency(&self) -> (Vec<TradeRecord>, Vec<TradeRecord>) {
        self.trades_today.iter().cloned().partition(|t| crate::trade_summary::currency_of(&t.symbol) == "USD")
    }

    /// Shows `text` below the Enter Trade button for `NOTICE_SECONDS`; a newer status replaces it earlier.
    pub(super) fn show_notice(&mut self, text: String) {
        self.template_notice = Some((text.clone(), self.clock.instant() + std::time::Duration::from_secs(super::NOTICE_SECONDS)));
        self.template_status = Some(text);
    }

    /// Whether orders may be sent: the connected account matches the Live/Paper switch and the kill switch is off.
    pub(super) fn trading_allowed(&self) -> bool {
        self.session_account_matches_mode() && !self.kill_switch.is_tripped()
    }

    /// The connected account matches the Live/Paper switch (a live account only in Live mode, a paper account only in Paper Trading).
    pub(super) fn session_account_matches_mode(&self) -> bool {
        self.session.account_is_paper == Some(!self.link.trading_live)
    }

    /// Writes `message` of `level` to the log, masked; `shown`: also on the Logs page.
    pub(super) fn log_at_level(&mut self, level: &'static str, message: &str, shown: bool) {
        self.write_log(level, message, shown, &[]);
    }

    /// Writes `message` of `level` to the log, every account number masked; `shown`: also on the Logs page. `more_accounts` are masked
    /// besides those the engine knows (every account TWS named for this login and those of this session).
    pub(super) fn write_log(&mut self, level: &'static str, message: &str, shown: bool, more_accounts: &[&str]) {
        let message = self.mask_accounts(message, more_accounts);
        let now = self.clock.local();
        self.log_book.write(&now, level, &message, shown);
    }

    /// Masks every account number in `message` (`mask_account`), so no log line shows a full account number, whichever code wrote it.
    fn mask_accounts(&self, message: &str, more_accounts: &[&str]) -> String {
        let mut accounts: Vec<&str> = self
            .settings
            .known_accounts
            .iter()
            .chain(&self.session.managed_accounts)
            .map(String::as_str)
            .chain(more_accounts.iter().copied())
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .collect();
        // Longer numbers first, so one that contains another is masked as a whole.
        accounts.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        accounts.dedup();
        accounts.into_iter().fold(message.to_string(), |text, account| text.replace(account, &mask_account(account)))
    }
}

/// The last order of the Instant Order ticket that went to TWS.
#[derive(Default)]
pub(super) struct SentInstantOrder {
    /// Its order id.
    pub(super) order_id: Option<i32>,
    /// Its contract and order, kept until it is filled (then it is recorded as a trade).
    pub(super) sent: Option<(IbContract, IbOrder)>,
    /// What TWS last said about it, shown on the ticket.
    pub(super) status: Option<String>,
}
