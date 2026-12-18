//! The kill switch: what it cancels and what it leaves working, over a reconnect and a restart, and how TWS's answers are followed.

use super::*;

/// The first order of `sent` that is a stop (`STP`).
fn placed_stop(sent: &[TwsCommand]) -> Option<i32> {
    placed_orders(sent).into_iter().find(|(_, order)| order.order_type == "STP").map(|(id, _)| id)
}

/// TWS lists `listed` as the working orders of this connection (after the account summary and the executions).
fn listing_of(app: &mut App, commands: &mpsc::Receiver<TwsCommand>, listed: Vec<TwsEvent>) -> Vec<TwsCommand> {
    app.engine.event_sender.send(TwsEvent::AccountSummaryEnd).unwrap();
    app.engine.event_sender.send(TwsEvent::ExecutionsEnd).unwrap();
    app.poll_tws();
    assert!(drain(commands).iter().any(|c| matches!(c, TwsCommand::RequestOpenOrders)), "the working orders are asked for");
    for event in listed {
        app.engine.event_sender.send(event).unwrap();
    }
    app.engine.event_sender.send(TwsEvent::OpenOrderEnd).unwrap();
    app.poll_tws();
    let mut sent = drain(commands);
    answer_listing_of_all_clients(app, &mut sent);
    sent
}

#[test]
fn the_kill_switch_cancels_an_unfilled_template_order_and_says_when_tws_has_confirmed_it() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    drain(&commands);
    app.engine.trip_kill_switch();
    assert_eq!(cancelled_orders(&drain(&commands)), [10]);
    // The fill attempts are over: no new price later, and no new order at all.
    app.engine.process_fill_attempts(Instant::now() + Duration::from_secs(60));
    assert!(drain(&commands).is_empty());
    assert!(!app.engine.trading_allowed());
    app.engine.event_sender.send(order_status(10, "Cancelled", 0.0, 1.0)).unwrap();
    app.poll_tws();
    assert!(app.engine.log_book.lines.iter().any(|l| l.contains("KILL SWITCH: TWS confirmed 1 cancel(s)")), "{:?}", app.engine.log_book.lines);
    assert!(app.engine.template_status.as_deref().is_some_and(|s| s.contains("1 cancel(s) confirmed by TWS")), "{:?}", app.engine.template_status);
}

#[test]
fn the_kill_switch_leaves_the_stops_and_targets_of_open_trades_working() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.trip_kill_switch();
    // Stop #11 and target #12 stay; the filled opening order #10 has ended and is not touched either.
    assert_eq!(cancelled_orders(&drain(&commands)), Vec::<i32>::new());
    assert!(
        app.engine.log_book.lines.iter().any(|l| l.contains("the stops, targets and close orders of open trades stay working")),
        "{:?}",
        app.engine.log_book.lines
    );
    // Whatever happens next, nothing new is placed and nothing is cancelled - not even for an adjusted stop.
    app.engine.check_stop_adjustments(new_york_noon(&app.engine.trades_stored.first().unwrap().expiry.clone()));
    let sent = drain(&commands);
    assert!(placed_orders(&sent).is_empty() && cancelled_orders(&sent).is_empty());
}

#[test]
fn a_kill_switch_cancel_that_cannot_be_sent_is_sent_again_once_tws_is_connected() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    drop(commands);
    app.engine.trip_kill_switch();
    assert!(
        app.engine.log_book.lines.iter().any(|l| l.contains("the cancel of [10] could not be sent") && l.contains("sent again once TWS is connected")),
        "{:?}",
        app.engine.log_book.lines
    );
    assert!(app.engine.kill_switch.is_tripped(), "new orders are blocked anyway");
    // Connected again: TWS still lists the order, and its cancel goes out now.
    let (sender, commands) = mpsc::channel();
    app.engine.tws_cmd_sender = Some(sender);
    let sent = reconnect_with_working_orders(&mut app, &commands, &[10]);
    assert_eq!(cancelled_orders(&sent), [10]);
}

#[test]
fn every_opening_order_of_this_app_tws_lists_is_cancelled_also_one_of_an_earlier_run() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.session.client_id = Some(broker::IB_CLIENT_ID);
    app.engine.trip_kill_switch();
    drain(&commands);
    let listed = vec![
        working_with(11, "STP", None, Some(1.0), |o| o.order_ref = "TraPi-11 (SL)".into()),
        working_with(12, "LMT", Some(0.1), None, |o| o.order_ref = "TraPi-12 (TP)".into()),
        working_with(20, "LMT", Some(0.5), None, |o| o.order_ref = "TraPi-20".into()),
        working_with(21, "LMT", Some(0.5), None, |o| o.order_ref = String::new()),
        working_with(22, "STP", None, Some(2.0), |o| o.order_ref = "TraPi-22 (SL)".into()),
        working_with(30, "LMT", Some(0.5), None, |o| {
            o.order_ref = "TraPi-30".into();
            o.client_id = 7;
        }),
    ];
    let sent = listing_of(&mut app, &commands, listed);
    // The opening order of an earlier run (#20) and an Instant Order (#21, no reference); not the exits, not another client's order.
    assert_eq!(cancelled_orders(&sent), [20, 21]);
}

#[test]
fn a_cancel_tws_does_not_confirm_in_time_is_named() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    drain(&commands);
    app.engine.trip_kill_switch();
    app.engine.check_kill_cancels(app.engine.clock.instant() + Duration::from_secs(10));
    assert!(!app.engine.log_book.lines.iter().any(|l| l.contains("has not confirmed")), "not yet");
    app.engine.check_kill_cancels(app.engine.clock.instant() + crate::app::kill_switch::CONFIRM_WAIT);
    assert!(
        app.engine.log_book.lines.iter().any(|l| l.contains("WARNING: KILL SWITCH: TWS has not confirmed the cancel of [10]")),
        "{:?}",
        app.engine.log_book.lines
    );
}

#[test]
fn an_entry_that_fills_before_its_cancel_is_reported() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    drain(&commands);
    app.engine.trip_kill_switch();
    app.engine.event_sender.send(order_status(10, "Filled", 1.0, 0.0)).unwrap();
    app.poll_tws();
    assert!(app.engine.log_book.lines.iter().any(|l| l.contains("order 10 filled before its cancel took effect")), "{:?}", app.engine.log_book.lines);
    assert!(app.engine.log_book.lines.iter().any(|l| l.contains("filled before the cancel: [10]")), "{:?}", app.engine.log_book.lines);
}

#[test]
fn only_the_opening_orders_that_have_not_ended_are_cancelled() {
    let (mut app, commands) = connected_app();
    app.engine.count_entry_sent(41, "SPX", 1);
    app.engine.count_entry_sent(42, "SPX", 1);
    app.engine.event_sender.send(order_status(41, "Filled", 1.0, 0.0)).unwrap();
    app.poll_tws();
    drain(&commands);
    app.engine.trip_kill_switch();
    assert_eq!(cancelled_orders(&drain(&commands)), [42], "the second Instant Order too, not only the last one");
}

#[test]
fn the_kill_switch_holds_over_a_restart_and_an_unreadable_file_counts_as_on() {
    let dir = std::env::temp_dir().join(format!("tradepilot-kill-switch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("kill_switch.json");
    let (mut app, _commands) = connected_app();
    app.engine.kill.file = Some(file.clone());
    app.engine.trip_kill_switch();
    let (mut restarted, _commands) = connected_app();
    restarted.engine.kill.file = Some(file.clone());
    restarted.engine.read_kill_switch();
    assert!(restarted.engine.kill_switch.is_tripped(), "still on after the restart");
    assert!(restarted.engine.log_book.lines.iter().any(|l| l.contains("still on from the last run")), "{:?}", restarted.engine.log_book.lines);
    restarted.engine.reset_kill_switch();
    let (mut again, _commands) = connected_app();
    again.engine.kill.file = Some(file.clone());
    again.engine.read_kill_switch();
    assert!(!again.engine.kill_switch.is_tripped(), "switched off before the restart");
    std::fs::write(&file, "not json").unwrap();
    let (mut broken, _commands) = connected_app();
    broken.engine.kill.file = Some(file);
    broken.engine.read_kill_switch();
    assert!(broken.engine.kill_switch.is_tripped(), "unreadable: on, to be safe");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn deleting_one_exit_waits_while_the_kill_switch_is_on_since_tws_would_cancel_the_other_one_too() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.trip_kill_switch();
    drain(&commands);
    app.engine.delete_exit_orders(0, false);
    assert_eq!(cancelled_orders(&drain(&commands)), Vec::<i32>::new(), "the target stays, and with it the stop");
    assert!(app.engine.log_book.lines.iter().any(|l| l.contains("Delete profit target") && l.contains("not done")), "{:?}", app.engine.log_book.lines);
}

#[test]
fn an_expired_profit_target_is_cancelled_with_its_stop_placed_again_and_waits_while_the_kill_switch_is_on() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.trades_stored.first_mut().unwrap().profit_cancel = Some("2026-11-16 11:45".to_string());
    at_new_york(&mut app, 11, 45, 0);
    app.engine.trip_kill_switch();
    drain(&commands);
    app.engine.check_profit_target_cancels(app.engine.clock.new_york());
    assert_eq!(cancelled_orders(&drain(&commands)), Vec::<i32>::new(), "the kill switch is on: the target stays");
    assert!(app.engine.trades_stored.first().unwrap().profit_cancel.is_some(), "it is tried again later");
    app.engine.reset_kill_switch();
    app.engine.check_profit_target_cancels(app.engine.clock.new_york());
    assert_eq!(cancelled_orders(&drain(&commands)), [12]);
    // TWS ends the stop with the target (one OCA group, as a real session showed): the stop is placed again.
    app.engine.event_sender.send(order_status(12, "Cancelled", 0.0, 1.0)).unwrap();
    app.engine.event_sender.send(order_status(11, "Cancelled", 0.0, 1.0)).unwrap();
    app.poll_tws();
    let stop = placed_stop(&drain(&commands));
    assert!(stop.is_some(), "{:?}", app.engine.log_book.lines);
    assert_eq!(app.engine.trades_stored.first().unwrap().stop_order_id, stop);
}

#[test]
fn a_timed_exit_does_not_cancel_its_limit_close_while_the_kill_switch_is_on() {
    let (mut app, commands) = filled_trade_with_a_timed_exit(true);
    at_new_york(&mut app, 11, 31, 0);
    app.engine.check_timed_exits(app.engine.clock.new_york());
    let limit_id = placed_orders(&drain(&commands)).first().map(|(id, _)| *id).expect("the limit close");
    app.engine.trip_kill_switch();
    drain(&commands);
    let long_ago = app.engine.clock.instant().checked_sub(Duration::from_secs(150)).unwrap();
    app.engine.watch.timed_limit_sent.insert(limit_id, long_ago);
    app.engine.check_timed_exits(app.engine.clock.new_york());
    // Its cancel would end the stop and target too (one OCA group), and the market order could not go out.
    assert_eq!(cancelled_orders(&drain(&commands)), Vec::<i32>::new());
    assert!(
        app.engine.log_book.lines.iter().any(|l| l.contains("replacing the timed exit's limit close by a market order waits")),
        "{:?}",
        app.engine.log_book.lines
    );
}
