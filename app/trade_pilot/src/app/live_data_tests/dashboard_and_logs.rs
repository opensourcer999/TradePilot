//! The log, the list of trades, the SPX curve and the top bar.

use super::*;
use crate::clock::test_days::expiry;

#[test]
fn the_text_of_the_logs_page_is_built_again_only_after_a_new_line() {
    let (mut app, _commands) = connected_app();
    let before = app.engine.log_book.version;
    app.debug("a line the page does not show");
    assert_eq!(app.engine.log_book.version, before, "a hidden debug line changes nothing on the page");
    app.log("a new line");
    let after_line = app.engine.log_book.version;
    assert!(after_line > before, "a new line makes the text stale");
    app.engine.clear_logs();
    assert!(app.engine.log_book.version > after_line, "so does clearing");
}

#[test]
fn log_messages_go_to_the_file_for_their_local_day() {
    let (mut app, _commands) = connected_app();
    let folder = crate::test_support::TempDir::new("daily-app-log");
    app.engine.log_book.dir = Some(folder.join("configured"));
    let first_day = app.engine.clock.local().date_naive();
    app.log("first message");
    app.log("second message");

    let next_day = first_day.succ_opt().unwrap();
    let next_time = chrono::NaiveDate::from_ymd_opt(2026, 11, 17).unwrap().and_hms_opt(11, 0, 0).unwrap();
    app.engine.clock = Box::new(crate::clock::TestClock::at_new_york(next_time));
    assert_eq!(app.engine.clock.local().date_naive(), next_day);
    app.log("third message");

    let dir = folder.join("configured");
    let first = std::fs::read_to_string(dir.join(format!("TradePilot-{}.log", first_day.format("%d-%m-%Y")))).unwrap();
    let second = std::fs::read_to_string(dir.join(format!("TradePilot-{}.log", next_day.format("%d-%m-%Y")))).unwrap();
    assert_eq!(first.lines().count(), 2);
    assert!(first.starts_with(&first_day.format("%d.%m.%Y ").to_string()));
    assert!(first.contains("first message"));
    assert!(first.contains("second message"));
    assert_eq!(second.lines().count(), 1);
    assert!(second.contains("third message"));
}

#[test]
fn log_files_include_complete_text_at_all_display_levels() {
    let (mut app, _commands) = connected_app();
    let folder = crate::test_support::TempDir::new("complete-app-log");
    app.engine.log_book.dir = Some(folder.to_path_buf());
    app.engine.log_book.file_lines.clear();

    let detail = r"account TEST-123, C:\Users\Example\trades";
    for debug in [false, true] {
        app.engine.settings.view_flags.settings_logging_debug = debug;
        app.engine.log_book.lines.clear();
        app.log(detail);
        app.debug(detail);
        assert_eq!(app.engine.log_book.lines.iter().any(|line| line.contains("  DEBUG ")), debug);
        app.log(&format!("WARNING: {detail}"));
    }

    let path = crate::storage::daily_log_path(&folder, app.engine.clock.local().date_naive());
    let saved = std::fs::read_to_string(path).unwrap();
    assert_eq!(saved.lines().collect::<Vec<_>>(), app.engine.log_book.file_lines.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(saved.lines().count(), 6);
    for level in ["INFO ", "WARN WARNING: ", "DEBUG "] {
        let suffix = format!("  {level}{detail}");
        assert_eq!(saved.lines().filter(|line| line.ends_with(&suffix)).count(), 2);
    }
}

#[test]
fn broker_log_entries_preserve_raw_payload_and_line_breaks() {
    let (mut app, _commands) = connected_app();
    let folder = crate::test_support::TempDir::new("broker-log");
    app.engine.log_book.dir = Some(folder.to_path_buf());
    app.engine.settings.lang = Lang::De;
    app.engine.chains.pending_lookups.push((5007, "SPX".into(), expiry(24)));
    app.engine.chains.underlyings.push(Underlying { symbol: "DAX".into(), req_id: 5008, price: None, price_at: None, chain_requested: false });
    let warning = "TWS 10168 (reqId 5008): Requested market data is not subscribed. Delayed market data is not enabled";
    let raw = "TWS raw updatePortfolio message: example portfolio payload\nsecond line";
    app.engine.event_sender.send(TwsEvent::Log(warning.into())).unwrap();
    app.engine.event_sender.send(TwsEvent::Log(raw.into())).unwrap();
    app.poll_tws();

    let saved = std::fs::read_to_string(crate::storage::daily_log_path(&folder, app.engine.clock.local().date_naive())).unwrap();
    assert!(saved.contains(&format!("WARN {warning} [DAX Indexkurs, EUREX]")));
    assert!(saved.contains(&format!("INFO {raw}")));
}

#[test]
fn clearing_the_log_view_preserves_the_file_and_export_history() {
    let (mut app, _commands) = connected_app();
    let folder = crate::test_support::TempDir::new("clear-log-view");
    app.engine.log_book.dir = Some(folder.to_path_buf());
    app.log("something happened");
    let path = crate::storage::daily_log_path(&folder, app.engine.clock.local().date_naive());
    let saved = std::fs::read_to_string(&path).unwrap();
    let exported = app.engine.log_book.file_lines.clone();

    app.engine.clear_logs();

    assert!(app.engine.log_book.lines.is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    assert_eq!(app.engine.log_book.file_lines, exported);
}

#[test]
fn the_first_log_message_after_start_appends_one_restart_marker() {
    let (mut app, _commands) = connected_app();
    let folder = crate::test_support::TempDir::new("restart-log");
    app.engine.log_book.dir = Some(folder.to_path_buf());
    app.log("previous run");
    app.engine.log_book.restart_pending = true;
    app.log("first message after restart");
    app.log("second message after restart");

    let path = crate::storage::daily_log_path(&folder, app.engine.clock.local().date_naive());
    let saved = std::fs::read_to_string(path).unwrap();
    let lines: Vec<_> = saved.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].ends_with("INFO previous run"));
    assert_eq!(lines[1], format!("------------ Restart: {} ------------", app.engine.clock.local().format("%H:%M:%S")));
    assert!(app.engine.log_book.lines.iter().all(|line| !line.contains("Restart:")));
    assert!(lines[2].ends_with("INFO first message after restart"));
    assert!(lines[3].ends_with("INFO second message after restart"));
}

#[test]
fn the_options_of_open_trades_with_exit_orders_are_marked_with_the_side_of_those_orders() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    let sides = app.engine.working_exit_sides("");
    let trade = app.engine.trades_stored.first().unwrap();
    let (short, long) = (trade.short_put.as_ref().unwrap().con_id, trade.long_put.as_ref().unwrap().con_id);
    assert_eq!(sides.get(&short), Some(&trade_entry::WorkingSide::Buy), "the short put is bought back");
    assert_eq!(sides.get(&long), Some(&trade_entry::WorkingSide::Sell), "the long put is sold");
    assert!(app.engine.working_exit_sides("another account").is_empty());
}

#[test]
fn the_spx_day_curve_comes_from_one_minute_bars_and_the_forming_bar_replaces_its_point() {
    let (mut app, commands) = connected_app();
    app.engine.request_live_data_once();
    let asked: Vec<(i32, String)> = drain(&commands)
        .iter()
        .filter_map(|c| if let TwsCommand::RequestLiveBars { req_id, contract } = c { Some((*req_id, contract.symbol.clone())) } else { None })
        .collect();
    assert_eq!(asked.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["SPX"], "only SPX has a curve");
    let id = asked[0].0;
    for (date, close) in [("20261117 15:30:00", 7400.0), ("20261117 15:31:00", 7402.0), ("20261117 15:31:00", 7403.5)] {
        app.engine.event_sender.send(TwsEvent::HistoricalBar { req_id: id, date: date.into(), high: close, low: close, close }).unwrap();
    }
    app.poll_tws();
    let spx = quote(&app, "SPX");
    assert_eq!(spx.curve, [("20261117 15:30:00".to_string(), 7400.0), ("20261117 15:31:00".to_string(), 7403.5)]);
    assert_eq!(spx.last, None, "a bar is never taken for the price SPX is traded on");
    assert_eq!(percent_change(7425.0, 7500.0).map(|p| (p * 100.0).round()), Some(-100.0));
    assert_eq!(percent_change(7425.0, 0.0), None);
}

/// A one-minute bar of `day` days after the test day at `time`, as TWS writes its time.
fn bar_at(day: i64, time: &str) -> String {
    let date = crate::clock::test_days::test_day() + chrono::Duration::days(day);
    format!("{} {time}", date.format("%Y%m%d"))
}

#[test]
fn a_bar_of_a_new_day_starts_the_spx_curve_anew() {
    let mut curve = Vec::new();
    push_curve_point(&mut curve, bar_at(0, "15:30:00"), 7400.0);
    push_curve_point(&mut curve, bar_at(0, "15:31:00"), 7401.0);
    push_curve_point(&mut curve, bar_at(1, "15:30:00"), 7390.0);
    assert_eq!(curve, [(bar_at(1, "15:30:00"), 7390.0)], "yesterday's bars are gone");
}

#[test]
fn the_spx_curve_spans_the_whole_session_and_grows_from_left_to_right() {
    // The open and the next two minutes of a regular session (390 minutes), the live price an hour after the open.
    let curve = [(bar_at(0, "15:30:00"), 7400.0), (bar_at(0, "15:31:00"), 7401.0), (bar_at(0, "15:32:00"), 7402.0)];
    let (values, shares) = day_curve(&curve, 390, Some((7405.0, 60)));
    assert_eq!(values, [7400.0, 7401.0, 7402.0, 7405.0]);
    let expected = [0.0, 1.0 / 390.0, 2.0 / 390.0, 60.0 / 390.0];
    assert!(shares.iter().zip(expected).all(|(share, want)| (share - want).abs() < 1e-6), "{shares:?}");
    // A missing minute keeps its place: the bar after it lies at its own minute.
    let gap = [(bar_at(0, "15:30:00"), 7400.0), (bar_at(0, "15:40:00"), 7401.0)];
    let (_, shares) = day_curve(&gap, 390, None);
    assert!((shares[1] - 10.0 / 390.0).abs() < 1e-6, "{shares:?}");
    // At the close the curve reaches the right edge; an early close (210 minutes) is a shorter day.
    let (_, shares) = day_curve(&curve, 210, Some((7405.0, 210)));
    assert!((shares[3] - 1.0).abs() < 1e-6, "{shares:?}");
}

#[test]
fn the_trade_list_shows_the_stop_and_the_profit_target_and_the_stop_as_adjusted() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    let row = &app.trade_row_views()[0];
    let trade = app.engine.trades_stored.first().unwrap().clone();
    assert_eq!(row.stop, "0.90", "the stop that was placed");
    assert_eq!(row.target, trade.profit_price.map(|p| format!("{p:.2}")).unwrap_or_default(), "the profit target");
    assert_ne!(row.target, "-");
    // Once the adjustments moved the stop, the list shows the moved one.
    let mut moved = trade;
    moved.adjustments = Some(StopAdjustments { stop: Some("1.20".into()), ..StopAdjustments::default() });
    app.engine.trades_stored[0] = moved;
    assert_eq!(app.trade_row_views()[0].stop, "1.20");
}

#[test]
fn a_stop_that_fills_far_beyond_its_price_and_a_missing_stop_are_reported_when_the_switches_are_on() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    app.engine.settings.alert_flags.high_slippage_notifications_enabled = true;
    app.engine.settings.alert_flags.missing_stop_notifications_enabled = true;
    app.engine.settings.high_slippage_pct = "50".to_string();
    filled_trade_with_exits(&mut app, &commands);
    // The stop is 0.90; it filled at 1.80: 100 % beyond it.
    app.engine
        .event_sender
        .send(TwsEvent::OrderStatus {
            order_id: 11,
            status: "Filled".into(),
            filled: Decimal::from(1),
            remaining: Decimal::from(0),
            avg_fill_price: Some(d("1.8")),
        })
        .unwrap();
    app.poll_tws();
    assert!(mail_lines(&app).iter().any(|l| l.contains("\"TradePilot: ALERT: Stop filled with high slippage (")), "{:?}", mail_lines(&app));

    let (mut app, commands) = app_with_a_sent_template_order(true);
    app.engine.settings.alert_flags.high_slippage_notifications_enabled = true;
    app.engine.settings.high_slippage_pct = "150".to_string();
    filled_trade_with_exits(&mut app, &commands);
    app.engine
        .event_sender
        .send(TwsEvent::OrderStatus {
            order_id: 11,
            status: "Filled".into(),
            filled: Decimal::from(1),
            remaining: Decimal::from(0),
            avg_fill_price: Some(d("1.8")),
        })
        .unwrap();
    app.poll_tws();
    assert!(!mail_lines(&app).iter().any(|l| l.contains("High Slippage")), "below the limit of 150 %");

    // The stop that was wanted but is gone in TWS after a connect.
    let (mut app, commands) = app_with_a_sent_template_order(true);
    app.engine.settings.alert_flags.missing_stop_notifications_enabled = true;
    filled_trade_with_exits(&mut app, &commands);
    app.engine.reconcile_open_orders(&[12]);
    app.poll_tws();
    assert!(mail_lines(&app).iter().any(|l| l.contains("\"TradePilot: ALERT: Trade without a stop\"")), "{:?}", mail_lines(&app));
}

#[test]
fn the_top_bar_names_when_the_market_closes_only_while_it_is_open() {
    let (mut app, _commands) = connected_app();
    let text = app.engine.market_close_text().expect("Monday 11:00 New York is open");
    assert!(text.starts_with("Closes ") && text.ends_with("(in 5h 00m 00s)"), "{text}");
    app.engine.clock = Box::new(crate::clock::TestClock::at_new_york(chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap().and_hms_opt(12, 30, 0).unwrap()));
    assert!(app.engine.market_close_text().is_some_and(|t| t.contains("(in 30m 00s, early close)")), "{:?}", app.engine.market_close_text());
    app.engine.clock = Box::new(crate::clock::TestClock::at_new_york(chrono::NaiveDate::from_ymd_opt(2026, 11, 16).unwrap().and_hms_opt(18, 0, 0).unwrap()));
    assert_eq!(app.engine.market_close_text(), None);
}
