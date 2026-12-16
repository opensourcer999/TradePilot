//! Market data lines, live data, quotes that stay silent, keeping the connection and the accounts.

use super::*;
use crate::clock::test_days::expiry;

/// The option lines leave room for every other line: the underlying, the Instant Order quote and
/// the reserve. When TWS still refuses one (101, its own windows use lines too), that option is
/// given up and the budget stays one lower, so it is not asked for again.
#[test]
fn the_option_lines_stay_inside_the_market_data_limit_and_shrink_when_tws_refuses_one() {
    let (mut app, commands) = connected_app();
    app.chains.symbols = ChainSymbol::from_settings(&[]);
    app.chains.underlyings.push(Underlying { symbol: "SPX".into(), req_id: 1, price: Some(6700.0), price_at: Some(Instant::now()), chain_requested: true });
    for strike in 0..120_u32 {
        app.chains.contracts.push(crate::option_chain::OptionContract {
            con_id: 1000 + i32::try_from(strike).unwrap(),
            symbol: "SPX".into(),
            right: "P".into(),
            strike: 6600.0 + f64::from(strike),
            expiry: expiry(2),
            local_symbol: String::new(),
            req_id: None,
            bid: None,
            ask: None,
            delta: None,
            implied_vol: None,
            updated: None,
            updated_at: None,
        });
    }
    app.instant.quote_req_id = Some(2);
    app.manage_chain_subscriptions(Instant::now(), true);
    drain(&commands);
    // 100 lines - the underlying - the Instant Order quote - 4 in reserve.
    assert_eq!(app.chains.subscribed_count(), 94);
    let refused = app.chains.contracts.iter().find_map(|c| c.req_id).unwrap();
    app.tws_sender.send(TwsEvent::RequestError { req_id: refused, code: 101, message: "Max number of tickers has been reached".into() }).unwrap();
    app.poll_tws();
    assert_eq!(app.chains.subscribed_count(), 93, "{:?}", app.log_lines);
    assert!(app.log_lines.iter().any(|l| l.contains("WARNING: TWS refused a market data line")));
    assert_eq!(app.session.market_data_error, None, "a full line limit is not a missing data subscription");
    // The next planning keeps the lower budget.
    app.manage_chain_subscriptions(Instant::now(), true);
    assert_eq!(app.chains.subscribed_count(), 93);
    // An id that is no market data line of this app changes nothing.
    app.tws_sender.send(TwsEvent::RequestError { req_id: 987_654, code: 101, message: "Max number of tickers has been reached".into() }).unwrap();
    app.poll_tws();
    assert_eq!(app.session.market_data_lines_refused, 1);
}

/// A request that cannot be handed to the connection thread (the session has ended) is no longer
/// dropped silently: the log names how many were not sent.
#[test]
fn market_data_requests_that_cannot_be_handed_over_are_logged() {
    let (mut app, commands) = connected_app();
    drop(commands);
    app.request_live_data_once();
    let line = app.log_lines.iter().find(|l| l.contains("NOT sent")).cloned().unwrap_or_default();
    assert!(line.contains("WARNING: 5 TWS request(s) NOT sent (request live data once)"), "{line}");
    assert!(line.contains("the connection to TWS has ended"), "{line}");
}

#[test]
fn live_data_requests_its_indices_on_their_exchanges_and_shows_a_row_for_each() {
    let (mut app, commands) = connected_app();
    app.request_live_data_once();

    let labels: Vec<&str> = app.quotes.iter().map(|q| q.label.as_str()).collect();
    assert_eq!(labels, ["SPX", "VIX", "VIX9D", "DAX"]);

    let sent = drain(&commands);
    let requested = requested_symbols(&sent);
    assert_eq!(requested.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["SPX", "VIX", "VIX9D", "DAX"]);
    for command in &sent {
        if let TwsCommand::RequestMarketData { req_id, contract } = command {
            let market = if contract.symbol == "DAX" { ("IND", "EUREX", "EUR") } else { ("IND", "CBOE", "USD") };
            assert_eq!((contract.sec_type.as_str(), contract.exchange.as_str(), contract.currency.as_str()), market);
            assert_eq!(quote(&app, &contract.symbol).req_id, *req_id, "row and request must share the ticker id");
        }
    }
    let mut ids: Vec<i32> = requested.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 4, "every symbol needs its own ticker id");
}

#[test]
fn live_data_is_requested_only_once_per_session() {
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    app.request_live_data_once();
    assert_eq!(app.quotes.len(), 4);
    assert_eq!(requested_symbols(&drain(&commands)).len(), 4);
}

#[test]
fn ticks_for_each_symbol_land_in_that_symbols_row() {
    let (mut app, _commands) = connected_app();
    app.request_live_data_once();
    let tws = app.tws_sender.clone();
    for (label, price) in [("SPX", 7590.57), ("VIX", 17.12), ("VIX9D", 17.59)] {
        let ticker_id = quote(&app, label).req_id;
        tws.send(TwsEvent::TickPrice { ticker_id, tick_type: TICK_LAST, price }).unwrap();
    }
    app.poll_tws();
    assert_eq!(quote(&app, "SPX").last, Some(7590.57));
    assert_eq!(quote(&app, "VIX").last, Some(17.12));
    assert_eq!(quote(&app, "VIX9D").last, Some(17.59));
}

#[test]
fn the_positions_are_valued_as_tws_values_them_also_stocks_and_options_outside_the_chain() {
    let (mut app, commands) = connected_app();
    drain(&commands);
    let position = |con_id: i32, kind: &str, quantity: f64, average_cost: f64| broker::Position {
        account: "U1234567".into(),
        contract_id: con_id.to_string(),
        symbol: "MU".into(),
        security_type: kind.into(),
        expiry: String::new(),
        strike: 0.0,
        right: String::new(),
        multiplier: None,
        quantity,
        average_cost: Some(average_cost),
    };
    app.tws_sender.send(TwsEvent::Position(position(11, "STK", 2.0, 854.36))).unwrap();
    app.tws_sender.send(TwsEvent::PositionsEnd).unwrap();
    app.poll_tws();
    let asked: Vec<String> =
        drain(&commands).into_iter().filter_map(|c| if let TwsCommand::SubscribePortfolio { account } = c { Some(account) } else { None }).collect();
    assert_eq!(asked, ["U1234567"], "the portfolio of the account the positions are on, asked for once");
    let stock = app.positions.first().unwrap().clone();
    assert_eq!(app.position_figures(&stock), (None, None), "no value before TWS gives one");

    // TWS values the stock: 2 shares at 900 = 1800, 91.28 made on the cost of 1708.72.
    let row = broker::PortfolioRow {
        account: "U1234567".into(),
        con_id: 11,
        quantity: 2.0,
        market_price: 900.0,
        market_value: 1800.0,
        average_cost: 854.36,
        unrealized_pnl: 91.28,
    };
    app.tws_sender.send(TwsEvent::Portfolio(row.clone())).unwrap();
    app.tws_sender.send(TwsEvent::PositionsEnd).unwrap();
    app.poll_tws();
    let (price, value) = app.position_figures(&stock);
    let value = value.unwrap();
    assert_eq!((price, value.market_value, value.profit), (Some(900.0), Decimal::from(1800), Decimal::new(9128, 2)));
    assert_eq!(value.percent.map(|p| p.round_dp(2)), Some(Decimal::new(534, 2)));
    assert!(!drain(&commands).iter().any(|c| matches!(c, TwsCommand::SubscribePortfolio { .. })), "not asked for again");
    // The position is closed: TWS reports it with quantity 0 and it is forgotten.
    app.tws_sender.send(TwsEvent::Portfolio(broker::PortfolioRow { quantity: 0.0, ..row })).unwrap();
    app.poll_tws();
    assert_eq!(app.portfolio.len(), 0);
}

#[test]
fn a_portfolio_value_that_does_not_match_its_position_is_not_used_and_reported_once() {
    let (mut app, _commands) = connected_app();
    let position = broker::Position {
        account: "U1234567".into(),
        contract_id: "11".into(),
        symbol: "MU".into(),
        security_type: "STK".into(),
        expiry: String::new(),
        strike: 0.0,
        right: String::new(),
        multiplier: None,
        quantity: 2.0,
        average_cost: Some(854.36),
    };
    app.tws_sender.send(TwsEvent::Position(position.clone())).unwrap();
    app.tws_sender.send(TwsEvent::PositionsEnd).unwrap();
    // Another quantity than the position: the fields were not read where they are.
    let row = broker::PortfolioRow {
        account: "U1234567".into(),
        con_id: 11,
        quantity: 3.0,
        market_price: 900.0,
        market_value: 2700.0,
        average_cost: 854.36,
        unrealized_pnl: 136.92,
    };
    for _ in 0..2 {
        app.tws_sender.send(TwsEvent::Portfolio(row.clone())).unwrap();
    }
    app.poll_tws();
    assert_eq!(app.position_figures(&position), (None, None), "its values are not used");
    assert_eq!(app.log_lines.iter().filter(|l| l.contains("portfolio value of contract 11 does not match its position")).count(), 1, "reported once");
}

#[test]
fn a_tws_notice_is_reported_with_its_meaning_and_stopped_account_updates_drop_the_portfolio_values() {
    let (mut app, _commands) = connected_app();
    app.tws_sender
        .send(TwsEvent::Portfolio(broker::PortfolioRow {
            account: "U1".into(),
            con_id: 11,
            quantity: 2.0,
            market_price: 900.0,
            market_value: 1800.0,
            average_cost: 854.36,
            unrealized_pnl: 91.28,
        }))
        .unwrap();
    app.poll_tws();
    assert_eq!(app.portfolio.len(), 1);
    let notice = |code: i32, kind: broker::TwsCodeKind| TwsEvent::TwsNotice { code, kind, message: "text".into() };
    app.tws_sender.send(notice(2101, broker::TwsCodeKind::AccountUpdatesStopped)).unwrap();
    app.tws_sender.send(notice(2110, broker::TwsCodeKind::ServerLinkBroken)).unwrap();
    app.tws_sender.send(notice(9999, broker::TwsCodeKind::Unclassified)).unwrap();
    app.poll_tws();
    assert_eq!(app.portfolio.len(), 0, "no stale portfolio value is shown");
    let warning = |part: &str| app.log_lines.iter().any(|l| l.contains("WARNING: TWS") && l.contains(part));
    assert!(warning("2101: text - the portfolio values of TWS no longer come"), "{:?}", app.log_lines);
    assert!(warning("2110: text - TWS reports its connection to the server broken"));
    assert!(warning("9999: text - unknown TWS notice, not handled"));
}

#[test]
fn the_strike_distance_comes_only_from_strikes_tws_reported_for_the_symbol() {
    let (dte, expiry) = next_expiry();
    let (app, _commands) = app_with_a_chain_and_a_template(&expiry, dte);
    // The chain TWS gave holds the SPX puts 6690 and 6680.
    assert_eq!(app.reported_strike_step("SPX"), Some(Decimal::from(10)));
    assert_eq!(app.reported_strike_step("AAPL"), None, "no AAPL strikes reported");
}

#[test]
fn live_data_shows_vix9d_over_vix_as_the_conditions_compute_it() {
    let (mut app, _commands) = connected_app();
    app.request_live_data_once();
    assert_eq!(app.vix9d_over_vix(), None, "nothing before both are quoted");
    let tws = app.tws_sender.clone();
    for (label, price) in [("VIX", 17.12), ("VIX9D", 17.59)] {
        tws.send(TwsEvent::TickPrice { ticker_id: quote(&app, label).req_id, tick_type: TICK_LAST, price }).unwrap();
    }
    app.poll_tws();
    // 17.59 / 17.12 = 1.0274...: above 1, the curve is inverted.
    let ratio = app.vix9d_over_vix().unwrap();
    assert_eq!(ratio.round_dp(2), Decimal::new(103, 2));
    assert_eq!(Some(ratio), app.condition_snapshot().value_with(crate::condition::Input::Vix9dOverVix, 1), "the same value the conditions use");
}

#[test]
fn without_a_live_tick_the_vix9d_over_vix_ratio_falls_back_to_the_last_close_of_both() {
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    drain(&commands);
    assert_eq!(app.vix9d_over_vix_close(), None, "nothing before both have a close");
    let start = quote(&app, "VIX").requested_at;
    app.request_unanswered_history(start + QUOTE_ACK_TIMEOUT);
    let asked: Vec<(i32, String)> = drain(&commands)
        .iter()
        .filter_map(|c| if let TwsCommand::RequestDailyBars { req_id, contract } = c { Some((*req_id, contract.symbol.clone())) } else { None })
        .collect();
    let req_of = |symbol: &str| asked.iter().find(|(_, s)| s == symbol).map(|(id, _)| *id).unwrap();
    app.tws_sender.send(TwsEvent::HistoricalBar { req_id: req_of("VIX"), date: "20261113".into(), high: 17.12, low: 17.12, close: 17.12 }).unwrap();
    app.tws_sender.send(TwsEvent::HistoricalBar { req_id: req_of("VIX9D"), date: "20261113".into(), high: 17.59, low: 17.59, close: 17.59 }).unwrap();
    app.poll_tws();
    assert_eq!(app.vix9d_over_vix(), None, "still no live tick: the condition value stays unknown");
    assert_eq!(
        app.vix9d_over_vix_close().map(|(r, date)| (r.round_dp(2), date)),
        Some((Decimal::new(103, 2), "20261113".to_string())),
        "17.59 / 17.12, from the closes alone, dated as they are"
    );
    // A close of VIX9D from a later day than VIX's (one answered a reconnect sooner) is never combined into one ratio.
    app.tws_sender.send(TwsEvent::HistoricalBar { req_id: req_of("VIX9D"), date: "20261114".into(), high: 18.0, low: 18.0, close: 18.0 }).unwrap();
    app.poll_tws();
    assert_eq!(app.vix9d_over_vix_close(), None, "the two closes are not from the same day");
}

#[test]
fn a_symbol_without_any_tick_shows_its_last_daily_close_until_a_real_tick_arrives() {
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    drain(&commands);
    // SPX: TWS acknowledges the subscription (as it almost always does, right away) but sends no price at all afterwards - a real
    // session seen on a weekend. The acknowledgement alone must not be mistaken for an answer, or SPX would never get a close to
    // show at all.
    let spx_id = quote(&app, "SPX").req_id;
    app.tws_sender.send(TwsEvent::MarketDataAck { ticker_id: spx_id }).unwrap();
    // VIX9D: a real last price arrives - the only one of the three that needs no daily close.
    let vix9d_id = quote(&app, "VIX9D").req_id;
    app.tws_sender.send(TwsEvent::TickPrice { ticker_id: vix9d_id, tick_type: TICK_LAST, price: 17.59 }).unwrap();
    app.poll_tws();
    let start = quote(&app, "VIX").requested_at;

    // Before the timeout nothing is asked; after it, once per symbol that still has no real price.
    app.request_unanswered_history(start + Duration::from_secs(1));
    assert!(drain(&commands).is_empty());
    app.request_unanswered_history(start + QUOTE_ACK_TIMEOUT);
    let asked: Vec<(i32, String)> = drain(&commands)
        .iter()
        .filter_map(|c| if let TwsCommand::RequestDailyBars { req_id, contract } = c { Some((*req_id, contract.symbol.clone())) } else { None })
        .collect();
    assert_eq!(
        asked.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
        ["SPX", "VIX", "DAX"],
        "VIX9D already has a real price; being acknowledged alone is not one"
    );
    app.request_unanswered_history(start + QUOTE_ACK_TIMEOUT * 3);
    assert!(drain(&commands).is_empty(), "asked only once");

    // The last bar (they arrive oldest first) is shown as a close, never as a live price.
    let vix_req = asked.iter().find(|(_, symbol)| symbol == "VIX").map(|(id, _)| *id).unwrap();
    for (date, close) in [("20261112", 18.0), ("20261113", 19.3)] {
        app.tws_sender.send(TwsEvent::HistoricalBar { req_id: vix_req, date: date.into(), high: close, low: close, close }).unwrap();
    }
    app.poll_tws();
    assert_eq!(quote(&app, "VIX").history, Some((19.3, "20261113".to_string())));
    assert_eq!(quote(&app, "VIX").last, None, "a daily close is not a live tick");
    assert_eq!(app.underlying_price("VIX"), None, "and it is never used as the price to trade on");
    assert_eq!(quote(&app, "VIX").reference_close(), Some(19.3), "the last bar before today is yesterday's close");
    // Today's bar, still forming while the market is open, is no yesterday's close: it shows as the latest value only.
    app.tws_sender.send(TwsEvent::HistoricalBar { req_id: vix_req, date: "20261116".into(), high: 25.5, low: 25.5, close: 25.5 }).unwrap();
    app.poll_tws();
    assert_eq!(quote(&app, "VIX").history, Some((25.5, "20261116".to_string())));
    assert_eq!(quote(&app, "VIX").reference_close(), Some(19.3), "unchanged by today's bar");
    app.tws_sender.send(TwsEvent::HistoricalBar { req_id: vix_req, date: "20261113".into(), high: 19.3, low: 19.3, close: 19.3 }).unwrap();
    app.poll_tws();

    // A real tick takes over the display.
    app.tws_sender.send(TwsEvent::TickPrice { ticker_id: quote(&app, "VIX").req_id, tick_type: TICK_LAST, price: 19.5 }).unwrap();
    app.poll_tws();
    assert_eq!(quote(&app, "VIX").last, Some(19.5));
}

#[test]
fn a_volatility_index_without_ticks_while_the_market_is_open_is_fed_by_its_one_minute_bars() {
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    drain(&commands);
    let start = quote(&app, "VIX").requested_at;
    app.request_unanswered_history(start + QUOTE_ACK_TIMEOUT);
    let asked: Vec<(i32, String)> = drain(&commands)
        .iter()
        .filter_map(|c| if let TwsCommand::RequestLiveBars { req_id, contract } = c { Some((*req_id, contract.symbol.clone())) } else { None })
        .collect();
    assert_eq!(asked.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["VIX", "VIX9D"], "SPX is traded on and is never fed by bars");
    app.request_unanswered_history(start + QUOTE_ACK_TIMEOUT * 3);
    assert!(!drain(&commands).iter().any(|c| matches!(c, TwsCommand::RequestLiveBars { .. })), "asked only once");

    // The bars arrive oldest first and the one still forming keeps updating the newest.
    let vix_req = asked.first().map(|(id, _)| *id).unwrap();
    for (date, close) in [("20261117 09:30:00", 23.0), ("20261117 09:31:00", 23.07)] {
        app.tws_sender.send(TwsEvent::HistoricalBar { req_id: vix_req, date: date.into(), high: close, low: close, close }).unwrap();
    }
    app.poll_tws();
    assert_eq!(quote(&app, "VIX").last, Some(23.07));
    assert!(quote(&app, "VIX").acknowledged, "the subscription is no longer reported as silent");
    assert_eq!(quote(&app, "SPX").last, None);
    assert_eq!(app.condition_snapshot().vix, Some(Decimal::new(2307, 2)), "a condition on the VIX can be checked now");
}

#[test]
fn the_daily_close_is_asked_for_right_after_the_first_timeout_not_after_the_last_retry() {
    // The retry of the live request restarts its clock every 5 s; the daily close must not
    // wait for those retries to stop.
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    drain(&commands);
    let start = quote(&app, "VIX9D").requested_at;
    app.retry_unanswered_quotes(start + QUOTE_ACK_TIMEOUT, true);
    drain(&commands);
    app.request_unanswered_history(start + QUOTE_ACK_TIMEOUT);
    let asked = drain(&commands).iter().filter(|c| matches!(c, TwsCommand::RequestDailyBars { .. })).count();
    assert_eq!(asked, 4, "all four unanswered symbols, right after the first retry");
}

#[test]
fn silent_subscriptions_are_not_re_requested_while_the_market_is_closed() {
    // The real session of Saturday 14-11-2026: no ticks for SPX and VIX, five retries each and
    // a hint about missing permissions - while nothing was wrong.
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    drain(&commands);
    let vix_id = quote(&app, "VIX").req_id;
    let mut now = quote(&app, "VIX9D").requested_at;
    for _ in 0..QUOTE_MAX_ATTEMPTS + 2 {
        now += QUOTE_ACK_TIMEOUT;
        app.retry_unanswered_quotes(now, false);
    }
    assert!(drain(&commands).is_empty(), "no retry outside the market hours");
    assert_eq!((quote(&app, "VIX").req_id, quote(&app, "VIX").attempts), (vix_id, 1));
    assert!(!app.log_lines.iter().any(|l| l.contains("market data permissions")), "no wrong hint");
    // The latest daily close is still asked for, once.
    app.request_unanswered_history(now);
    assert!(drain(&commands).iter().any(|c| matches!(c, TwsCommand::RequestDailyBars { .. })));
    // The market opens: the long-silent subscriptions are re-requested at once.
    app.retry_unanswered_quotes(now, true);
    let re_requested = requested_symbols(&drain(&commands));
    assert!(re_requested.iter().any(|(_, s)| s == "VIX"), "{re_requested:?}");
    assert_eq!(quote(&app, "VIX").attempts, 2);
}

#[test]
fn a_quote_tws_refuses_for_a_missing_subscription_is_not_asked_for_again_and_says_why() {
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    drain(&commands);
    let dax_id = quote(&app, "DAX").req_id;
    app.tws_sender
        .send(TwsEvent::RequestError {
            req_id: dax_id,
            code: 10168,
            message: "Requested market data is not subscribed. Delayed market data is not enabled".into(),
        })
        .unwrap();
    app.poll_tws();
    assert!(quote(&app, "DAX").refused);
    let start = quote(&app, "DAX").requested_at;
    app.retry_unanswered_quotes(start + QUOTE_ACK_TIMEOUT, true);
    let re_requested = requested_symbols(&drain(&commands));
    assert!(!re_requested.iter().any(|(_, s)| s == "DAX"), "{re_requested:?}");
    assert_eq!(quote(&app, "DAX").req_id, dax_id);
}

#[test]
fn a_subscription_tws_never_answers_is_re_requested_under_a_new_id() {
    // Reproduces the real session: TWS answered SPX (tickReqParams/tickString) but sent
    // nothing at all for VIX and VIX9D.
    let (mut app, commands) = connected_app();
    app.request_live_data_once();
    drain(&commands);
    let spx_id = quote(&app, "SPX").req_id;
    let old_vix_id = quote(&app, "VIX").req_id;
    let old_vix9d_id = quote(&app, "VIX9D").req_id;
    let old_dax_id = quote(&app, "DAX").req_id;
    app.tws_sender.send(TwsEvent::MarketDataAck { ticker_id: spx_id }).unwrap();
    app.poll_tws();

    // The latest of the three request times, so every row's timeout has fully elapsed below.
    let start = quote(&app, "VIX9D").requested_at;
    app.retry_unanswered_quotes(start + Duration::from_secs(1), true);
    assert!(drain(&commands).is_empty(), "must wait for the timeout before retrying");

    app.retry_unanswered_quotes(start + QUOTE_ACK_TIMEOUT, true);
    let sent = drain(&commands);
    let cancelled: Vec<i32> = sent
        .iter()
        .filter_map(|c| match c {
            TwsCommand::CancelMarketData { req_id } => Some(*req_id),
            _ => None,
        })
        .collect();
    assert_eq!(cancelled, [old_vix_id, old_vix9d_id, old_dax_id]);
    let re_requested = requested_symbols(&sent);
    assert_eq!(re_requested.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["VIX", "VIX9D", "DAX"]);
    assert_eq!(quote(&app, "SPX").req_id, spx_id, "an answered subscription is left alone");
    assert_ne!(quote(&app, "VIX").req_id, old_vix_id);
    assert_eq!(quote(&app, "VIX").req_id, re_requested[0].0);
    assert_eq!(quote(&app, "VIX9D").req_id, re_requested[1].0);

    // TWS now answers the retried VIX request: its ticks reach the VIX row.
    let new_vix_id = quote(&app, "VIX").req_id;
    app.tws_sender.send(TwsEvent::TickPrice { ticker_id: new_vix_id, tick_type: TICK_DELAYED_LAST, price: 17.12 }).unwrap();
    app.poll_tws();
    assert_eq!(quote(&app, "VIX").last, Some(17.12));
    assert!(quote(&app, "VIX").acknowledged);
}

#[test]
fn after_the_user_disconnects_maintain_connection_does_not_reconnect_until_connect_is_clicked() {
    let mut app = offline_app("Always");
    let start = app.session.last_broker_check;
    let stop = Arc::new(AtomicBool::new(false));
    app.session.stop = Some(stop.clone());
    app.disconnect_by_user();
    assert!(stop.load(Ordering::Relaxed), "session told to end");
    app.session.stop = None; // the worker has ended
    for minute in 1..=5 {
        assert_eq!(app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL * minute, true), MaintainConnectionAction::None, "minute {minute}");
    }
    // Clicking Connect (as the top bar's "Connect" action does) re-arms Maintain Connection.
    app.link.user_disconnected = false;
    assert_eq!(app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL * 7, true), MaintainConnectionAction::Reconnect { notify: false });
}

#[test]
fn maintain_always_reconnects_once_a_minute_and_notifies_on_the_third_attempt() {
    let mut app = offline_app("Always");
    let start = app.session.last_broker_check;
    assert_eq!(app.maintain_connection_due(start + Duration::from_secs(59), false), MaintainConnectionAction::None);
    let results: Vec<MaintainConnectionAction> =
        (1..=4).map(|minute| app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL * minute, false)).collect();
    assert_eq!(
        results,
        [
            MaintainConnectionAction::Reconnect { notify: false },
            MaintainConnectionAction::Reconnect { notify: false },
            MaintainConnectionAction::Reconnect { notify: true },
            MaintainConnectionAction::Reconnect { notify: false },
        ]
    );
}

#[test]
fn maintain_market_hours_only_reconnects_while_the_market_is_open() {
    let mut app = offline_app("Market Hours");
    let start = app.session.last_broker_check;
    assert_eq!(app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL, false), MaintainConnectionAction::None);
    assert_eq!(app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL * 2, true), MaintainConnectionAction::Reconnect { notify: false });
}

#[test]
fn maintain_disabled_never_reconnects() {
    let mut app = offline_app("Disabled");
    let start = app.session.last_broker_check;
    for minute in 1..=5 {
        assert_eq!(app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL * minute, true), MaintainConnectionAction::None);
    }
}

#[test]
fn maintain_leaves_an_active_or_connecting_session_alone_and_a_connect_resets_the_count() {
    let mut app = offline_app("Always");
    let start = app.session.last_broker_check;
    app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL, false);
    app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL * 2, false);
    assert_eq!(app.session.broker_connection_retries, 2);
    app.session.stop = Some(Arc::new(AtomicBool::new(false)));
    assert_eq!(app.maintain_connection_due(start + MAINTAIN_CONNECTION_INTERVAL * 3, false), MaintainConnectionAction::None);
    assert!(app.gauge_sweep().is_none(), "no sweep before connecting");
    app.tws_sender.send(TwsEvent::Connected { server_version: "200".to_string() }).unwrap();
    app.poll_tws();
    assert_eq!(app.session.broker_connection_retries, 0);
    // Connecting starts the gauges' sweep; a few seconds later it is over.
    assert!(app.gauge_sweep().is_some_and(|t| t < 1.0));
    app.gauge_sweep_start = Instant::now().checked_sub(Duration::from_secs(5));
    assert!(app.gauge_sweep().is_none());
}

#[test]
fn a_saved_enabled_maintain_setting_from_earlier_builds_becomes_always() {
    let mut app = offline_app("Disabled");
    let mut settings = app.current_settings();
    settings.settings_maintain_connection = "Enabled".to_string();
    app.apply_settings(settings);
    assert_eq!(app.settings.settings_maintain_connection, "Always");
}

#[test]
fn account_dropdown_preselects_the_second_account_when_there_are_several() {
    let (mut app, _commands) = connected_app();
    app.link.trading_live = true;
    app.settings.settings_ignore_accounts.clear();
    app.tws_sender.send(TwsEvent::ManagedAccounts(accounts(&["U1111111", "U2222222"]))).unwrap();
    app.poll_tws();
    assert_eq!(app.session.managed_accounts, ["U1111111", "U2222222"]);
    assert_eq!(app.instant.account, "U2222222");
}

#[test]
fn account_dropdown_preselects_the_only_account() {
    let (mut app, _commands) = connected_app();
    app.settings.settings_ignore_accounts.clear();
    app.apply_managed_accounts(accounts(&["DU1234567"]));
    assert_eq!(app.instant.account, "DU1234567");
}

#[test]
fn quotes_of_the_estimate_refused_by_tws_switch_the_estimate_off_without_a_market_data_warning() {
    let (mut app, commands) = connected_app();
    app.settings.misc_flags.estimate_spx_extended_hours = true;
    app.link.live_data_requested = true;
    app.request_estimate_quote();
    let req_id = app.quotes.iter().find(|q| q.label == "SPY").map(|q| q.req_id).expect("SPY is asked for");
    drain(&commands);
    app.tws_sender.send(TwsEvent::RequestError { req_id, code: 354, message: "Requested market data is not subscribed".into() }).unwrap();
    app.poll_tws();
    assert!(app.quotes.iter().all(|q| q.label != "SPY"), "the row is gone");
    assert_eq!(app.session.market_data_error, None, "the other prices are fine: no warning");
    assert!(app.log_lines.iter().any(|line| line.contains("estimate is off for this session")));
    app.request_estimate_quote();
    assert!(drain(&commands).is_empty(), "not asked for again in this session");
}

/// A symbol saved or deleted in Settings > Market Data while TWS is connected takes effect at once, and only for that symbol: SPX keeps
/// its lines, a new symbol gets its underlying asked for, a removed one has its lines cancelled. A line TWS refused (10168) is not
/// cancelled, TWS would answer 300 "Can't find `EId`".
#[test]
fn a_changed_symbol_configuration_reloads_only_the_changed_symbols() {
    let (mut app, commands) = connected_app();
    app.start_option_chains();
    app.chains.contracts.push(crate::option_chain::OptionContract {
        con_id: 1000,
        symbol: "SPX".into(),
        right: "P".into(),
        strike: 6600.0,
        expiry: expiry(0),
        local_symbol: String::new(),
        req_id: Some(77),
        bid: Some(1.0),
        ask: Some(1.1),
        delta: None,
        implied_vol: None,
        updated: None,
        updated_at: None,
    });
    drain(&commands);
    // Nothing changed: nothing is cancelled or asked for again.
    app.follow_symbol_configs();
    assert!(drain(&commands).is_empty());

    let config = |symbol: &str| crate::storage::SymbolConfig { symbol: symbol.into() };
    let cancelled = |sent: &[TwsCommand]| {
        sent.iter().filter_map(|c| if let TwsCommand::CancelMarketData { req_id } = c { Some(*req_id) } else { None }).collect::<Vec<_>>()
    };
    let asked = |sent: &[TwsCommand]| {
        sent.iter()
            .filter_map(|c| if let TwsCommand::RequestMarketData { contract, .. } = c { Some(contract.symbol.clone()) } else { None })
            .collect::<Vec<_>>()
    };

    app.settings.symbol_configs = vec![config("INTC"), config("DAX")];
    app.follow_symbol_configs();
    let sent = drain(&commands);
    assert_eq!(cancelled(&sent), Vec::<i32>::new(), "SPX did not change");
    assert_eq!(asked(&sent), ["INTC", "DAX"]);
    assert_eq!(app.chains.contracts.len(), 1, "the SPX chain stays");
    assert_eq!(app.chains.symbols.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>(), ["SPX", "INTC", "DAX"]);

    let intc = app.chains.underlyings.iter().find(|u| u.symbol == "INTC").unwrap().req_id;
    let dax = app.chains.underlyings.iter().find(|u| u.symbol == "DAX").unwrap().req_id;
    app.tws_sender.send(TwsEvent::RequestError { req_id: dax, code: 10168, message: "Requested market data is not subscribed.".into() }).unwrap();
    app.poll_tws();
    app.settings.symbol_configs.clear();
    app.follow_symbol_configs();
    let sent = drain(&commands);
    assert_eq!(cancelled(&sent), [intc], "the refused DAX line is not cancelled");
    assert_eq!(asked(&sent), Vec::<String>::new());
    assert_eq!(app.chains.symbols.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>(), ["SPX"]);
}

/// Saving a symbol writes only the symbol list: the other unsaved changes of the Settings page stay unsaved.
#[test]
fn saving_a_symbol_saves_the_symbol_list_and_leaves_the_other_changes_unsaved() {
    let (mut app, _commands) = connected_app();
    app.settings_saved = app.current_settings();
    app.settings.risk_max_daily_loss = "12345".to_string();
    app.settings.symbol_configs.push(crate::storage::SymbolConfig { symbol: "SPY".into() });
    app.save_symbol_configs();
    assert!(app.settings_saved.symbol_configs == app.settings.symbol_configs);
    assert_ne!(app.settings_saved.risk_max_daily_loss, "12345", "not saved with the symbols");
    assert!(app.settings_dirty(), "the other change is still unsaved");
    assert!(app.file_log_lines.iter().any(|l| l.ends_with("Settings saved: market data symbols SPY")));
}

/// Subscribed options that all lack a delta for two minutes in an open session are reported once as a warning, and their return
/// once as information. A young session to TWS is not judged.
#[test]
fn options_that_all_lack_a_delta_for_two_minutes_are_reported_and_their_return_too() {
    let (mut app, _commands) = connected_app();
    app.chains.symbols = ChainSymbol::from_settings(&[]);
    app.chains.underlyings.push(Underlying { symbol: "SPX".into(), req_id: 1, price: Some(6700.0), price_at: Some(Instant::now()), chain_requested: true });
    app.chains.contracts.push(crate::option_chain::OptionContract {
        con_id: 1000,
        symbol: "SPX".into(),
        right: "P".into(),
        strike: 6600.0,
        expiry: expiry(0),
        local_symbol: String::new(),
        req_id: Some(77),
        bid: Some(1.0),
        ask: Some(1.1),
        delta: None,
        implied_vol: None,
        updated: None,
        updated_at: None,
    });
    let start = Instant::now();
    app.session.connected_at = Some(start);
    let warnings = |app: &App| app.file_log_lines.iter().filter(|l| l.contains("Market data")).cloned().collect::<Vec<_>>();
    app.check_expected_data(start + Duration::from_secs(30));
    assert!(warnings(&app).is_empty(), "the session is too young to judge");

    let later = start + Duration::from_secs(200);
    app.check_expected_data(later);
    app.check_expected_data(later + Duration::from_secs(60));
    assert!(warnings(&app).is_empty(), "missing for one minute only");
    app.check_expected_data(later + Duration::from_secs(121));
    app.check_expected_data(later + Duration::from_secs(122));
    let lines = warnings(&app);
    assert_eq!(lines.len(), 1, "reported once: {lines:?}");
    assert!(lines[0].ends_with("WARN WARNING: Market data missing for 2 minutes: SPX: none of the 1 subscribed options has a delta from TWS"), "{}", lines[0]);

    app.chains.on_delta(77, 13, Some(-0.2), None);
    app.check_expected_data(later + Duration::from_secs(130));
    let lines = warnings(&app);
    assert_eq!(lines.len(), 2);
    assert!(lines[1].ends_with("INFO Market data no longer missing: SPX: none of the 1 subscribed options has a delta from TWS"), "{}", lines[1]);
}

/// A configured symbol has its expiries looked up from TWS once (the underlying's contract id, then the expiries and strikes), and
/// the nearest expiry from today on is loaded.
#[test]
fn a_configured_symbol_has_its_expiries_looked_up_and_the_nearest_loaded() {
    let (mut app, commands) = connected_app();
    app.chains.symbols = ChainSymbol::from_settings(&[crate::storage::SymbolConfig { symbol: "spy".into() }]);
    app.request_chain_lookups("SPY");
    app.request_chain_lookups("SPY");
    let lookups: Vec<(i32, IbContract)> = drain(&commands)
        .into_iter()
        .filter_map(|c| if let TwsCommand::RequestContractDetails { req_id, contract } = c { Some((req_id, contract)) } else { None })
        .collect();
    assert_eq!(lookups.len(), 1, "once per symbol");
    let (req_id, contract) = &lookups[0];
    assert_eq!((contract.symbol.as_str(), contract.sec_type.as_str(), contract.exchange.as_str()), ("SPY", "STK", "SMART"));
    let underlying = broker::ContractData {
        req_id: *req_id,
        con_id: 756_733,
        symbol: "SPY".into(),
        sec_type: "STK".into(),
        expiry: String::new(),
        strike: 0.0,
        right: String::new(),
        exchange: "SMART".into(),
        currency: "USD".into(),
        local_symbol: "SPY".into(),
        trading_class: "SPY".into(),
    };
    app.tws_sender.send(TwsEvent::ContractDetails(underlying)).unwrap();
    app.poll_tws();
    let params_id = drain(&commands)
        .into_iter()
        .find_map(|c| if let TwsCommand::RequestOptionParams { req_id, underlying_con_id: 756_733, .. } = c { Some(req_id) } else { None })
        .expect("the expiries are asked for with the contract id");
    // An expiry that has passed, the nearest from today on and a later one, from the day of the test clock.
    let day = |days: i64| (test_today() + chrono::Duration::days(days)).format("%Y%m%d").to_string();
    let expirations = vec![day(-3), day(2), day(4)];
    app.tws_sender
        .send(TwsEvent::OptionParams {
            req_id: params_id,
            exchange: "SMART".into(),
            underlying_con_id: 756_733,
            trading_class: "SPY".into(),
            multiplier: "100".into(),
            expirations,
            strikes: vec![580.0, 590.0],
        })
        .unwrap();
    app.tws_sender.send(TwsEvent::OptionParamsEnd { req_id: params_id }).unwrap();
    app.poll_tws();
    let chains: Vec<IbContract> =
        drain(&commands).into_iter().filter_map(|c| if let TwsCommand::RequestContractDetails { contract, .. } = c { Some(contract) } else { None }).collect();
    assert_eq!(chains.len(), 1);
    assert_eq!((chains[0].sec_type.as_str(), chains[0].last_trade_date_or_contract_month.as_str()), ("OPT", day(2).as_str()), "the first expiry from today on");
    assert!(app.instant.params.state == crate::option_params::LookupState::Idle, "the Instant Order lookup is not touched");
}

/// The expiry the Quotes page shows is looked up when it is not loaded, also when it was kept from the symbol shown before and not
/// picked in the list (a real session showed "waiting for the option chain" for SPX on an expiry chosen for INTC before). Once only:
/// an expiry TWS has no options for is said so and not asked for again.
#[test]
fn the_expiry_the_quotes_page_shows_is_looked_up_once_however_it_was_chosen() {
    let (mut app, commands) = connected_app();
    app.chains.symbols = ChainSymbol::from_settings(&[crate::storage::SymbolConfig { symbol: "INTC".into() }]);
    let later = (test_today() + chrono::Duration::days(4)).format("%Y%m%d").to_string();
    app.quotes_view.symbol = "SPX".into();
    app.quotes_view.expiry = later.clone();
    app.load_quotes_chain();
    app.load_quotes_chain();
    let lookups: Vec<(i32, IbContract)> = drain(&commands)
        .into_iter()
        .filter_map(|c| if let TwsCommand::RequestContractDetails { req_id, contract } = c { Some((req_id, contract)) } else { None })
        .collect();
    assert_eq!(lookups.len(), 1, "once");
    let (req_id, contract) = &lookups[0];
    assert_eq!((contract.symbol.as_str(), contract.sec_type.as_str(), contract.last_trade_date_or_contract_month.as_str()), ("SPX", "OPT", later.as_str()));
    app.tws_sender.send(TwsEvent::ContractDetailsEnd { req_id: *req_id }).unwrap();
    app.poll_tws();
    app.load_quotes_chain();
    assert!(drain(&commands).is_empty(), "no options for it: not asked again");
    assert_eq!(app.quotes_empty_text(&app.quotes_shown()), "TWS sent no options for this expiry.");
}

/// A chain an open trade has asked for already is not asked for again by the configured DTEs (a real session asked for the SPX
/// chain of the day twice at every start).
#[test]
fn a_chain_already_asked_for_is_not_asked_for_again() {
    let (mut app, commands) = connected_app();
    app.chains.symbols = ChainSymbol::from_settings(&[]);
    let today = app.clock.local().date_naive();
    let expiry = expiry_for_dte(today, 0).expect("the test day is a weekday");
    app.chains.pending_lookups.push((4711, "SPX".into(), expiry));
    app.chains.symbols[0].dtes = vec![0];
    app.request_chain_lookups("SPX");
    assert!(!drain(&commands).iter().any(|c| matches!(c, TwsCommand::RequestContractDetails { contract, .. } if contract.sec_type == "OPT")));
}
