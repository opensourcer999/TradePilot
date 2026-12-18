//! The TWS session: the connection thread, the handshake, sending commands and handling what TWS sends back.

use crate::{
    classify_tws_code, encode_req_account_updates, parse_portfolio_value, TwsCodeKind, IN_ACCOUNT_DOWNLOAD_END, IN_ACCOUNT_UPDATE_TIME, IN_ACCOUNT_VALUE,
    IN_PORTFOLIO_VALUE, OUT_REQ_ACCOUNT_UPDATES,
};
use crate::{
    encode_cancel_order, encode_place_order, encode_req_bars, encode_req_contract_details, encode_req_daily_bars, encode_req_executions, encode_req_mkt_data,
    encode_req_open_orders, encode_req_sec_def_opt_params, market_data_farm_status, order_status_client_id, order_status_perm_id, parse_account_summary,
    parse_commission_report, parse_contract_data, parse_execution_data, parse_historical_bars, parse_historical_update, parse_incoming_message,
    parse_managed_accounts, parse_market_data_ack, parse_open_order, parse_open_order_id, parse_option_delta, parse_order_status, parse_position,
    parse_security_definition_option_parameter, parse_tick_price, parse_tick_size, read_api_frame, read_tws_handshake, send_outgoing_message,
    tws_error_message, BarsRequest, IbExecutionFilter, TwsCommand, TwsEvent, IB_ACCOUNT_SUMMARY_REQUEST_ID, IB_API_VERSION_MAX, IB_API_VERSION_MIN,
    IB_CLIENT_ID, IB_EXECUTIONS_REQUEST_ID, IN_COMMISSION_REPORT, IN_CONTRACT_DATA, IN_CONTRACT_DATA_END, IN_EXECUTION_DATA, IN_EXECUTION_DATA_END,
    IN_HISTORICAL_DATA, IN_HISTORICAL_DATA_END, IN_HISTORICAL_DATA_UPDATE, IN_MANAGED_ACCOUNTS, IN_MARKET_DATA_TYPE, IN_OPEN_ORDER, IN_OPEN_ORDER_END,
    IN_ORDER_STATUS, IN_SECURITY_DEFINITION_OPTION_PARAMETER, IN_SECURITY_DEFINITION_OPTION_PARAMETER_END, IN_TICK_GENERIC, IN_TICK_OPTION_COMPUTATION,
    IN_TICK_PRICE, IN_TICK_REQ_PARAMS, IN_TICK_SIZE, IN_TICK_STRING, MARKET_DATA_REQUEST_SPACING_MS, OUT_CANCEL_MKT_DATA, OUT_CANCEL_ORDER, OUT_PLACE_ORDER,
    OUT_REQ_ALL_OPEN_ORDERS, OUT_REQ_CONTRACT_DETAILS, OUT_REQ_EXECUTIONS, OUT_REQ_HISTORICAL_DATA, OUT_REQ_MKT_DATA, OUT_REQ_OPEN_ORDERS,
    OUT_REQ_SEC_DEF_OPT_PARAMS,
};
use crate::{
    mask_account, open_order_combo_legs, open_order_first_field, IN_CURRENT_TIME, IN_NEXT_VALID_ID, OPEN_ORDER_ACCOUNT, OPEN_ORDER_PERM_ID,
    OUT_REQ_CURRENT_TIME, OUT_REQ_IDS, PORTFOLIO_ACCOUNT,
};
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Runs a TWS session under `client_id` on its own thread: events go to `sender`, `commands` are sent to TWS, `stop` ends it. The end of the
/// session is reported as `TwsEvent::Disconnected` or `TwsEvent::Failed`.
pub fn connect_to_tws(sender: mpsc::Sender<TwsEvent>, commands: mpsc::Receiver<TwsCommand>, stop: Arc<AtomicBool>, host: String, port: u16, client_id: i32) {
    thread::spawn(move || {
        let outcome = tws_session_at(&host, port, client_id, &sender, &commands, &stop);
        if let Err(message) = outcome {
            let _ = sender.send(if stop.load(Ordering::Relaxed) { TwsEvent::Disconnected("Disconnected by user".into()) } else { TwsEvent::Failed(message) });
        }
    });
}

/// The host and port of the settings, checked: only localhost or a loopback IP and a port from 1 to 65535 are accepted.
///
/// # Errors
///
/// The reason as text when the host is not local or the port is no number from 1 to 65535.
pub fn parse_tws_endpoint(host: &str, port: &str) -> Result<(String, u16), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("Enter a TWS host or IP address".into());
    }
    let local_address = host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback());
    if !local_address {
        return Err("TWS must use localhost or a loopback IP; use a local VPN/SSH tunnel for remote TWS".into());
    }
    let port = port.trim().parse::<u16>().ok().filter(|port| *port != 0).ok_or_else(|| "Enter a valid port from 1 to 65535".to_string())?;
    Ok((host.to_string(), port))
}

/// The client id of the settings, checked: empty means `IB_CLIENT_ID`, anything else must be a whole number from 0 up. TWS lets one
/// session per client id connect and reports the open orders of that client id only.
///
/// # Errors
///
/// The reason as text when the text is no whole number from 0 up.
pub fn parse_client_id(text: &str) -> Result<i32, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(IB_CLIENT_ID);
    }
    text.parse::<i32>().ok().filter(|id| *id >= 0).ok_or_else(|| "Enter a client id: a whole number from 0 up".to_string())
}

/// Connects to TWS and does the API handshake; the stream and TWS's server version.
fn open_tws_stream(host: &str, port: u16, sender: &mpsc::Sender<TwsEvent>) -> Result<(TcpStream, u32), String> {
    let (host, _) = parse_tws_endpoint(host, &port.to_string())?;
    let address: SocketAddr = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .find(|address| address.ip().is_loopback())
        .ok_or_else(|| "TWS host did not resolve to a loopback address".to_string())?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(4)).map_err(|e| format!("Cannot connect to TWS at {address}: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_millis(250))).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(Duration::from_secs(4))).map_err(|e| e.to_string())?;
    let _ = sender.send(TwsEvent::Log(format!("TCP connected to {address}; negotiating TWS API")));

    let mut handshake = b"API\0".to_vec();
    let version = format!("v{IB_API_VERSION_MIN}..{IB_API_VERSION_MAX}");
    handshake.extend_from_slice(&u32::try_from(version.len()).unwrap_or(u32::MAX).to_be_bytes());
    handshake.extend_from_slice(version.as_bytes());
    stream.write_all(&handshake).map_err(|e| format!("TWS handshake failed: {e}"))?;

    let server_version = read_tws_handshake(&mut stream, Instant::now() + Duration::from_secs(8))
        .map_err(|e| format!("No valid TWS API handshake: {e}"))?
        .ok_or_else(|| "TWS API handshake timed out".to_string())?;
    let _ = sender.send(TwsEvent::Log(format!("TWS API handshake received (server version {server_version}); starting session")));
    Ok((stream, server_version))
}

/// Starts the API session (`StartApi`) and waits for TWS's first order id; the managed accounts that come before it are passed on.
fn start_api_session(stream: &mut TcpStream, server_version: u32, client_id: i32, stop: &AtomicBool, sender: &mpsc::Sender<TwsEvent>) -> Result<(), String> {
    let server_version_num = i32::try_from(server_version).unwrap_or(i32::MAX);
    send_outgoing_message(
        stream,
        server_version_num,
        71, // StartApi
        &["2".into(), client_id.to_string(), String::new()],
    )
    .map_err(|e| format!("Could not start TWS API session: {e}"))?;

    let startup_deadline = Instant::now() + Duration::from_secs(10);
    let next_order_id: i32;
    // What TWS sends before `nextValidId` (its order list, prices, ...) is handled once the session has started, never dropped.
    let mut early: Vec<Vec<String>> = Vec::new();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err("Disconnected by user".into());
        }
        let message = read_api_frame(stream, startup_deadline)
            .map_err(|e| format!("TWS API startup failed: {e}"))?
            .ok_or_else(|| "TWS API did not acknowledge the session".to_string())?;
        let message_fields = parse_incoming_message(&message, server_version_num);
        match message_fields.first().map(String::as_str) {
            Some("9") => {
                next_order_id = parse_next_valid_id(&message_fields).ok_or_else(|| "Invalid TWS nextValidId acknowledgement".to_string())?;
                let _ = sender.send(TwsEvent::Connected { server_version: server_version.to_string() });
                break;
            }
            Some("4") => {
                let (id, code, detail) = tws_error_message(&message_fields, server_version_num)?;
                let _ = sender.send(TwsEvent::Log(format!("TWS {code} (reqId {id}): {detail}")));
                if classify_tws_code(code) == TwsCodeKind::SessionEnd {
                    return Err(format!("TWS rejected API session ({code}): {detail}"));
                }
            }
            // TWS often sends managedAccounts *before* nextValidId (seen with paper logins): it
            // was dropped here, so the Account list stayed "(connect to TWS)" and the Live/Paper
            // check never ran for those sessions.
            Some(id) if id.parse::<i32>() == Ok(IN_MANAGED_ACCOUNTS) => {
                let _ = sender.send(TwsEvent::ManagedAccounts(parse_managed_accounts(&message_fields)));
            }
            _ => early.push(message_fields),
        }
    }
    let _ = sender.send(TwsEvent::NextOrderId(next_order_id));
    for message_fields in early {
        handle_incoming_message(&message_fields, server_version_num, client_id, sender)?;
    }
    Ok(())
}

/// The order id of a `nextValidId` message (message id, version, order id); `None` when it is missing or negative.
fn parse_next_valid_id(fields: &[String]) -> Option<i32> {
    fields.get(2).and_then(|id| id.trim().parse::<i32>().ok()).filter(|id| *id >= 0)
}

/// The requests every session begins with: account summary, positions and today's executions.
fn request_initial_data(stream: &mut TcpStream, server_version_num: i32, sender: &mpsc::Sender<TwsEvent>) -> Result<(), String> {
    send_outgoing_message(
        stream,
        server_version_num,
        62, // RequestAccountSummary
        &["1".into(), IB_ACCOUNT_SUMMARY_REQUEST_ID.to_string(), "All".into(), "NetLiquidation,TotalCashValue,BuyingPower,UnrealizedPnL,RealizedPnL".into()],
    )
    .map_err(|e| format!("Could not request TWS account summary: {e}"))?;
    send_outgoing_message(stream, server_version_num, 61, &["1".into()]) // RequestPositions
        .map_err(|e| format!("Could not request TWS positions: {e}"))?;
    send_outgoing_message(
        stream,
        server_version_num,
        OUT_REQ_EXECUTIONS,
        &encode_req_executions(server_version_num, IB_EXECUTIONS_REQUEST_ID, &IbExecutionFilter::default()),
    )
    .map_err(|e| format!("Could not request TWS executions: {e}"))?;
    // No reqMarketDataType call: the session stays on TWS's default type 1 (live). An earlier
    // reqMarketDataType(3) ("delayed") session got no answer at all for some or all of the
    // SPX/VIX/VIX9D subscriptions on the same TWS.
    let _ = sender.send(TwsEvent::Log("Requested live account summary, open positions and today's executions from TWS".into()));
    Ok(())
}

/// Sends one command of the app to TWS.
pub(crate) fn send_command(stream: &mut TcpStream, server_version_num: i32, command: TwsCommand) -> io::Result<()> {
    match command {
        TwsCommand::RequestMarketData { req_id, contract } => {
            send_outgoing_message(stream, server_version_num, OUT_REQ_MKT_DATA, &encode_req_mkt_data(server_version_num, req_id, &contract))
        }
        TwsCommand::CancelMarketData { req_id } => send_outgoing_message(stream, server_version_num, OUT_CANCEL_MKT_DATA, &["1".into(), req_id.to_string()]),
        TwsCommand::PlaceOrder { order_id, contract, order } => {
            send_outgoing_message(stream, server_version_num, OUT_PLACE_ORDER, &encode_place_order(server_version_num, order_id, &contract, &order))
        }
        TwsCommand::CancelOrder { order_id } => {
            send_outgoing_message(stream, server_version_num, OUT_CANCEL_ORDER, &encode_cancel_order(server_version_num, order_id))
        }
        TwsCommand::RequestOpenOrders => send_outgoing_message(stream, server_version_num, OUT_REQ_OPEN_ORDERS, &encode_req_open_orders()),
        TwsCommand::RequestAllOpenOrders => send_outgoing_message(stream, server_version_num, OUT_REQ_ALL_OPEN_ORDERS, &encode_req_open_orders()),
        TwsCommand::RequestNextOrderId => send_outgoing_message(stream, server_version_num, OUT_REQ_IDS, &["1".into(), "1".into()]),
        TwsCommand::RequestCurrentTime => send_outgoing_message(stream, server_version_num, OUT_REQ_CURRENT_TIME, &["1".to_string()]),
        TwsCommand::RequestExecutions => send_outgoing_message(
            stream,
            server_version_num,
            OUT_REQ_EXECUTIONS,
            &encode_req_executions(server_version_num, IB_EXECUTIONS_REQUEST_ID, &IbExecutionFilter::default()),
        ),
        TwsCommand::SubscribePortfolio { account } => {
            send_outgoing_message(stream, server_version_num, OUT_REQ_ACCOUNT_UPDATES, &encode_req_account_updates(true, &account))
        }
        TwsCommand::RequestContractDetails { req_id, contract } => {
            send_outgoing_message(stream, server_version_num, OUT_REQ_CONTRACT_DETAILS, &encode_req_contract_details(server_version_num, req_id, &contract))
        }
        TwsCommand::RequestDailyBars { req_id, contract } => {
            send_outgoing_message(stream, server_version_num, OUT_REQ_HISTORICAL_DATA, &encode_req_daily_bars(server_version_num, req_id, &contract))
        }
        TwsCommand::RequestLiveBars { req_id, contract } => send_outgoing_message(
            stream,
            server_version_num,
            OUT_REQ_HISTORICAL_DATA,
            &encode_req_bars(server_version_num, req_id, &contract, &BarsRequest { bar_size: "1 min", duration: "1 D", keep_up_to_date: true }),
        ),
        TwsCommand::RequestIndicatorBars { req_id, contract, bar_size, duration } => send_outgoing_message(
            stream,
            server_version_num,
            OUT_REQ_HISTORICAL_DATA,
            &encode_req_bars(server_version_num, req_id, &contract, &BarsRequest { bar_size: &bar_size, duration: &duration, keep_up_to_date: true }),
        ),
        TwsCommand::RequestOptionParams { req_id, underlying_symbol, fut_fop_exchange, underlying_sec_type, underlying_con_id } => send_outgoing_message(
            stream,
            server_version_num,
            OUT_REQ_SEC_DEF_OPT_PARAMS,
            &encode_req_sec_def_opt_params(req_id, &underlying_symbol, &fut_fop_exchange, &underlying_sec_type, underlying_con_id),
        ),
    }
}

/// Whether the first `openOrder` and the first `updatePortfolio` message of the session were written to the log as TWS sent them:
/// with them the place of every field the app reads can be checked against a real message.
pub(crate) static RAW_OPEN_ORDER_LOGGED: AtomicBool = AtomicBool::new(false);
pub(crate) static RAW_PORTFOLIO_LOGGED: AtomicBool = AtomicBool::new(false);
/// The tick types whose first `tickOptionComputation` message of the session was written to the log (`None`: one whose tick type
/// could not be read). One per tick type, so a model computation shows up even when bid, ask and last computations come first.
pub(crate) static RAW_OPTION_COMPUTATION_LOGGED: Mutex<Vec<Option<i32>>> = Mutex::new(Vec::new());

/// Writes the first `read` fields of a `kind` of message to the log as TWS sent them, the first time in the session (`logged`): the
/// fields the app reads, with the account at `account` masked. The rest is left out, as it carries the TWS user name (`submitter`).
fn log_raw_once(logged: &AtomicBool, kind: &str, fields: &[String], read: usize, account: usize, sender: &mpsc::Sender<TwsEvent>) {
    if !logged.swap(true, Ordering::Relaxed) {
        let _ = sender.send(TwsEvent::Log(format!("TWS raw {kind} message (to check the fields TradePilot reads): {}", masked_head(fields, read, account))));
    }
}

/// Writes a `tickOptionComputation` message to the log as TWS sent it, the first one of each tick type in the session. It carries
/// no account, so nothing is masked.
fn log_raw_option_computation_once(tick_type: Option<i32>, fields: &[String], sender: &mpsc::Sender<TwsEvent>) {
    let mut logged = RAW_OPTION_COMPUTATION_LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    if !logged.contains(&tick_type) {
        logged.push(tick_type);
        let kind = tick_type.map_or_else(|| "unreadable".to_string(), |t| t.to_string());
        let _ = sender.send(TwsEvent::Log(format!(
            "TWS raw tickOptionComputation message, tick type {kind} (to check the fields TradePilot reads): {}",
            fields.join("|")
        )));
    }
}

/// Whether `field` has the form of an IB account number (U, DU or DF and at least five digits).
fn looks_like_account(field: &str) -> bool {
    let digits = field.strip_prefix("DU").or_else(|| field.strip_prefix("DF")).or_else(|| field.strip_prefix('U'));
    digits.is_some_and(|digits| digits.len() >= 5 && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// All fields of a message joined by "|", every account number among them masked (`mask_account`).
pub(crate) fn masked_fields(fields: &[String]) -> String {
    fields.iter().map(|field| if looks_like_account(field.trim()) { mask_account(field.trim()) } else { field.clone() }).collect::<Vec<_>>().join("|")
}

/// A message of TWS that the app could not read (`kind`) goes to the log with all its fields: no answer of TWS is dropped
/// without a trace.
fn log_not_read(kind: &str, fields: &[String], sender: &mpsc::Sender<TwsEvent>) {
    let _ = sender.send(TwsEvent::Log(format!("TWS: {kind} message not read, fields: {}", masked_fields(fields))));
}

/// Sends the event read from a message of TWS, or, when nothing could be read (`None`), writes the message to the log
/// (`log_not_read`).
fn send_or_log(kind: &str, event: Option<TwsEvent>, fields: &[String], sender: &mpsc::Sender<TwsEvent>) {
    match event {
        Some(event) => {
            let _ = sender.send(event);
        }
        None => log_not_read(kind, fields, sender),
    }
}

/// The first `read` fields joined by "|", the account (the field at `account`) masked wherever it stands (`mask_account`): TWS also
/// writes it into other fields, the share allocation of an `openOrder` say.
pub(crate) fn masked_head(fields: &[String], read: usize, account: usize) -> String {
    let head = fields.iter().take(read).cloned().collect::<Vec<_>>().join("|");
    match fields.get(account).map(|a| a.trim()).filter(|a| !a.is_empty()) {
        Some(account) => head.replace(account, &mask_account(account)),
        None => head,
    }
}

/// Handles one message TWS sent: what the app needs of it goes on as events; an error ends the session.
pub(crate) fn handle_incoming_message(
    message_fields: &[String],
    server_version_num: i32,
    own_client_id: i32,
    sender: &mpsc::Sender<TwsEvent>,
) -> Result<(), String> {
    match message_fields.first().map(String::as_str) {
        Some("4") => {
            let (id, code, detail) = tws_error_message(message_fields, server_version_num)?;
            let _ = sender.send(TwsEvent::Log(format!("TWS {code} (reqId {id}): {detail}")));
            if id > 0 {
                let _ = sender.send(TwsEvent::RequestError { req_id: id, code, message: detail.clone() });
            } else if let Some((farm, ok)) = market_data_farm_status(code, &detail) {
                let _ = sender.send(TwsEvent::FarmStatus { farm, ok });
            }
            // What the code means (`classify_tws_code`, from IB's message code tables). 1100-1102 are about TWS's own link to IB: the
            // session with TWS stays, TWS says when the link is back.
            match classify_tws_code(code) {
                TwsCodeKind::SessionEnd => return Err(format!("TWS connection lost ({code}): {detail}")),
                TwsCodeKind::IbLinkLost => {
                    let _ = sender.send(TwsEvent::IbConnectivity { connected: false, data_lost: false });
                }
                TwsCodeKind::IbLinkRestored { data_lost } => {
                    let _ = sender.send(TwsEvent::IbConnectivity { connected: true, data_lost });
                }
                TwsCodeKind::FarmUp | TwsCodeKind::FarmIdle => {}
                // A notice about a request is handled by what made the request (`RequestError`); the others are reported.
                TwsCodeKind::Unclassified if id > 0 => {}
                kind => {
                    let _ = sender.send(TwsEvent::TwsNotice { code, kind, message: detail.clone() });
                }
            }
        }
        Some("63") => {
            send_or_log(
                "account summary (unknown request id)",
                parse_account_summary(message_fields)?.map(|(account, tag, value, currency)| TwsEvent::AccountSummary { account, tag, value, currency }),
                message_fields,
                sender,
            );
        }
        Some("64") => {
            let request_id =
                message_fields.get(2).and_then(|id| id.parse::<i32>().ok()).ok_or_else(|| "Malformed TWS account summary end message".to_string())?;
            if request_id == IB_ACCOUNT_SUMMARY_REQUEST_ID {
                let _ = sender.send(TwsEvent::AccountSummaryEnd);
            } else {
                log_not_read("account summary end (unknown request id)", message_fields, sender);
            }
        }
        Some("61") => {
            send_or_log("position", parse_position(message_fields)?.map(TwsEvent::Position), message_fields, sender);
        }
        Some("62") => {
            let _ = sender.send(TwsEvent::PositionsEnd);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_PORTFOLIO_VALUE) => {
            log_raw_once(&RAW_PORTFOLIO_LOGGED, "updatePortfolio", message_fields, PORTFOLIO_ACCOUNT + 1, PORTFOLIO_ACCOUNT, sender);
            let event = parse_portfolio_value(message_fields).map_or_else(
                || {
                    let fields = masked_head(message_fields, PORTFOLIO_ACCOUNT + 1, PORTFOLIO_ACCOUNT);
                    TwsEvent::Log(format!("TWS: portfolio message not read, fields: {fields}"))
                },
                TwsEvent::Portfolio,
            );
            let _ = sender.send(event);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_NEXT_VALID_ID) => {
            let event = parse_next_valid_id(message_fields)
                .map_or_else(|| TwsEvent::Log("Malformed TWS nextValidId message: no order id".into()), TwsEvent::NextOrderId);
            let _ = sender.send(event);
        }
        // `currentTime`: 49, version, the time in seconds since 1970.
        Some(id) if id.parse::<i32>() == Ok(IN_CURRENT_TIME) => {
            send_or_log("currentTime", message_fields.get(2).and_then(|t| t.trim().parse::<i64>().ok()).map(TwsEvent::CurrentTime), message_fields, sender);
        }
        // The account values and times that come with the portfolio: the app takes its account figures from the account summary.
        Some(id) if matches!(id.parse::<i32>(), Ok(IN_ACCOUNT_VALUE | IN_ACCOUNT_UPDATE_TIME | IN_ACCOUNT_DOWNLOAD_END)) => {}
        Some(id) if id.parse::<i32>() == Ok(IN_TICK_PRICE) => {
            send_or_log("tickPrice", parse_tick_price(message_fields), message_fields, sender);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_TICK_SIZE) => {
            send_or_log("tickSize", parse_tick_size(message_fields), message_fields, sender);
        }
        Some(id) if matches!(id.parse::<i32>(), Ok(IN_TICK_REQ_PARAMS | IN_MARKET_DATA_TYPE | IN_TICK_STRING | IN_TICK_GENERIC)) => {
            send_or_log("market data", parse_market_data_ack(message_fields).map(|ticker_id| TwsEvent::MarketDataAck { ticker_id }), message_fields, sender);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_MANAGED_ACCOUNTS) => {
            let _ = sender.send(TwsEvent::ManagedAccounts(parse_managed_accounts(message_fields)));
        }
        // The commission per execution: the app books it on the trades.
        Some(id) if id.parse::<i32>() == Ok(IN_COMMISSION_REPORT) => {
            send_or_log("commissionReport", parse_commission_report(message_fields), message_fields, sender);
        }
        _ => handle_order_and_chain_message(message_fields, server_version_num, own_client_id, sender),
    }
    Ok(())
}

/// Handles the messages about orders, executions and the option chain (and logs any other kind).
fn handle_order_and_chain_message(message_fields: &[String], server_version_num: i32, own_client_id: i32, sender: &mpsc::Sender<TwsEvent>) {
    match message_fields.first().map(String::as_str) {
        Some(id) if id.parse::<i32>() == Ok(IN_ORDER_STATUS) => {
            let other_client = order_status_client_id(message_fields, server_version_num).filter(|client| *client != own_client_id);
            match (parse_order_status(message_fields, server_version_num), other_client) {
                (Some(TwsEvent::OrderStatus { order_id, status, .. }), Some(client_id)) => {
                    let perm_id = order_status_perm_id(message_fields, server_version_num);
                    let _ = sender.send(TwsEvent::OtherClientOrderStatus { order_id, client_id, perm_id, status });
                }
                (Some(event), _) => {
                    let _ = sender.send(event);
                }
                (None, _) => log_not_read("orderStatus", message_fields, sender),
            }
        }
        Some(id) if id.parse::<i32>() == Ok(IN_OPEN_ORDER) => match parse_open_order_id(message_fields, server_version_num) {
            Some(order_id) => {
                let first = open_order_first_field(server_version_num);
                // Up to the end of the combo legs, the last part the app reads; up to the permId when they cannot be found.
                let read = open_order_combo_legs(message_fields, server_version_num).map_or(first + OPEN_ORDER_PERM_ID + 1, |(_, after)| after);
                log_raw_once(&RAW_OPEN_ORDER_LOGGED, "openOrder", message_fields, read, first + OPEN_ORDER_ACCOUNT, sender);
                let details = parse_open_order(message_fields, server_version_num).filter(|d| d.order_id == order_id).map(Box::new);
                let event = match details {
                    Some(info) if info.client_id != own_client_id => TwsEvent::OtherClientOrder(info),
                    details => TwsEvent::OpenOrder { order_id, details },
                };
                let _ = sender.send(event);
            }
            None => {
                let _ = sender.send(TwsEvent::Log("Malformed TWS openOrder message: no order id".into()));
            }
        },
        Some(id) if id.parse::<i32>() == Ok(IN_OPEN_ORDER_END) => {
            let _ = sender.send(TwsEvent::Log("TWS: open orders snapshot complete".into()));
            let _ = sender.send(TwsEvent::OpenOrderEnd);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_EXECUTION_DATA) => match parse_execution_data(message_fields, server_version_num) {
            Ok(row) => {
                let _ = sender.send(TwsEvent::Execution(row));
            }
            Err(error) => {
                let _ = sender.send(TwsEvent::Log(format!("Malformed TWS execution message: {error}")));
            }
        },
        Some(id) if id.parse::<i32>() == Ok(IN_EXECUTION_DATA_END) => {
            let _ = sender.send(TwsEvent::ExecutionsEnd);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_CONTRACT_DATA) => {
            send_or_log("contractDetails", parse_contract_data(message_fields, server_version_num).map(TwsEvent::ContractDetails), message_fields, sender);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_TICK_OPTION_COMPUTATION) => {
            let parsed = parse_option_delta(message_fields, server_version_num);
            log_raw_option_computation_once(parsed.map(|(_, tick_type, _, _)| tick_type), message_fields, sender);
            send_or_log(
                "tickOptionComputation",
                parsed.map(|(ticker_id, tick_type, delta, implied_vol)| TwsEvent::OptionDelta { ticker_id, tick_type, delta, implied_vol }),
                message_fields,
                sender,
            );
        }
        Some(id) if id.parse::<i32>() == Ok(IN_HISTORICAL_DATA) => match parse_historical_bars(message_fields) {
            Some(events) => {
                for event in events {
                    let _ = sender.send(event);
                }
            }
            None => log_not_read("historicalData", message_fields, sender),
        },
        Some(id) if id.parse::<i32>() == Ok(IN_HISTORICAL_DATA_UPDATE) => {
            send_or_log("historicalDataUpdate", parse_historical_update(message_fields), message_fields, sender);
        }
        // The end of the daily bars: the bars themselves already arrived.
        Some(id) if id.parse::<i32>() == Ok(IN_HISTORICAL_DATA_END) => {}
        Some(id) if id.parse::<i32>() == Ok(IN_CONTRACT_DATA_END) => {
            send_or_log(
                "contractDetailsEnd",
                message_fields.get(2).and_then(|v| v.parse::<i32>().ok()).map(|req_id| TwsEvent::ContractDetailsEnd { req_id }),
                message_fields,
                sender,
            );
        }
        Some(id) if id.parse::<i32>() == Ok(IN_SECURITY_DEFINITION_OPTION_PARAMETER) => {
            send_or_log("securityDefinitionOptionParameter", parse_security_definition_option_parameter(message_fields), message_fields, sender);
        }
        Some(id) if id.parse::<i32>() == Ok(IN_SECURITY_DEFINITION_OPTION_PARAMETER_END) => {
            send_or_log(
                "securityDefinitionOptionParameterEnd",
                message_fields.get(1).and_then(|v| v.parse::<i32>().ok()).map(|req_id| TwsEvent::OptionParamsEnd { req_id }),
                message_fields,
                sender,
            );
        }
        // A message type the app does not know goes to the log with all its fields: an answer of TWS is never dropped unseen.
        _ => {
            let _ = sender.send(TwsEvent::Log(format!("TWS: unhandled message type, fields: {}", masked_fields(message_fields))));
        }
    }
}

/// One TWS API session at `host:port` as `client_id`: handshake, start, the requests every session begins with, then commands and events until `stop` or a lost connection. `Err` says why it ended.
///
/// # Errors
///
/// The reason as text when the session could not be started or ended because the connection was lost.
pub fn tws_session_at(
    host: &str,
    port: u16,
    client_id: i32,
    sender: &mpsc::Sender<TwsEvent>,
    commands: &mpsc::Receiver<TwsCommand>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let (mut stream, server_version) = open_tws_stream(host, port, sender)?;
    // A new session writes its first raw messages again.
    RAW_OPEN_ORDER_LOGGED.store(false, Ordering::Relaxed);
    RAW_PORTFOLIO_LOGGED.store(false, Ordering::Relaxed);
    RAW_OPTION_COMPUTATION_LOGGED.lock().unwrap_or_else(PoisonError::into_inner).clear();
    let server_version_num = i32::try_from(server_version).unwrap_or(i32::MAX);

    start_api_session(&mut stream, server_version, client_id, stop, sender)?;

    request_initial_data(&mut stream, server_version_num, sender)?;

    while !stop.load(Ordering::Relaxed) {
        while let Ok(command) = commands.try_recv() {
            let is_market_data_request = matches!(command, TwsCommand::RequestMarketData { .. });
            send_command(&mut stream, server_version_num, command).map_err(|error| format!("Could not send TWS command: {error}"))?;
            if is_market_data_request {
                // A real TWS session silently ignored some of several reqMktData sent back-to-back
                // (no tickReqParams, no data, no error); spacing
                // them out costs nothing at this volume and the app also re-requests any that
                // still go unanswered (`App::retry_unanswered_quotes`).
                thread::sleep(Duration::from_millis(MARKET_DATA_REQUEST_SPACING_MS));
            }
        }

        match read_api_frame(&mut stream, Instant::now() + Duration::from_millis(250)) {
            Ok(Some(message)) => {
                let message_fields = parse_incoming_message(&message, server_version_num);
                handle_incoming_message(&message_fields, server_version_num, client_id, sender)?;
            }
            Ok(None) => {}
            Err(error) => return Err(format!("TWS connection closed: {error}")),
        }
    }
    Err("Disconnected by user".into())
}
