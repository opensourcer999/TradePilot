//! The order ids next to another API client, and what is left of an order TWS refuses as a duplicate (103). The numbers are those of a
//! real session: client 30 had order 4297 working while this app was about to send its order 81.

use super::*;

fn duplicate(order_id: i32) -> TwsEvent {
    TwsEvent::RequestError { req_id: order_id, code: 103, message: "Duplicate order id".into() }
}

fn order_of_client_30(order_id: i32) -> TwsEvent {
    let event = working_with(order_id, "LMT", Some(-1.75), None, |info| {
        info.client_id = 30;
        info.perm_id = 424_242;
        info.symbol = "COST".into();
        info.order_ref = "Entry".into();
    });
    let TwsEvent::OpenOrder { details: Some(info), .. } = event else { unreachable!() };
    TwsEvent::OtherClientOrder(info)
}

fn asked_for_the_next_id(sent: &[TwsCommand]) -> usize {
    sent.iter().filter(|c| matches!(c, TwsCommand::RequestNextOrderId)).count()
}

fn logged(app: &App, text: &str) -> bool {
    app.engine.log_book.lines.iter().any(|l| l.contains(text))
}

#[test]
fn an_order_sent_after_the_listing_of_all_clients_gets_an_id_above_theirs() {
    let (dte, expiry) = next_expiry();
    let (mut app, commands) = app_with_a_chain_and_a_template(&expiry, dte);
    app.engine.next_order_id = Some(81);
    app.engine.event_sender.send(order_of_client_30(4297)).unwrap();
    app.poll_tws();
    app.instant.template_id = Some(4);
    app.instant.template_qty = "1".into();
    app.template_order_flags.instant_template_transmit = true;
    app.instant.account = "DU1234567".into();
    app.enter_template_trade();
    app.engine.confirm_template_order();
    let sent = placed_orders(&drain(&commands));
    assert_eq!(sent.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [4298]);
    assert_eq!(sent[0].1.order_ref, "TraPi-4298");
    assert_eq!(app.engine.next_order_id, Some(4299));
}

#[test]
fn every_order_message_raises_the_next_id_and_none_lowers_it() {
    let (mut app, _commands) = connected_app();
    app.engine.next_order_id = Some(81);
    let steps = [
        (order_of_client_30(40), 81),
        (order_of_client_30(81), 82),
        (TwsEvent::OtherClientOrderStatus { order_id: 90, client_id: 30, perm_id: Some(1), status: "Submitted".into() }, 91),
        (TwsEvent::OpenOrder { order_id: 95, details: None }, 96),
        (order_status(99, "Submitted", 0.0, 1.0), 100),
        // Orders entered in TWS by hand have the id 0 or a negative one.
        (order_of_client_30(0), 100),
        (order_of_client_30(-7), 100),
        (TwsEvent::NextOrderId(50), 100),
        (TwsEvent::NextOrderId(4298), 4298),
    ];
    for (event, expected) in steps {
        app.engine.event_sender.send(event).unwrap();
        app.poll_tws();
        assert_eq!(app.engine.next_order_id, Some(expected));
    }
}

#[test]
fn without_a_session_an_order_message_makes_no_order_id() {
    let (mut app, _commands) = connected_app();
    app.engine.next_order_id = None;
    app.engine.event_sender.send(order_of_client_30(4297)).unwrap();
    app.poll_tws();
    assert_eq!(app.engine.next_order_id, None, "the first id of a session is the one TWS names");
    app.engine.event_sender.send(TwsEvent::NextOrderId(12)).unwrap();
    app.poll_tws();
    assert_eq!(app.engine.next_order_id, Some(12));
}

#[test]
fn an_entry_refused_as_a_duplicate_is_over_and_the_next_one_takes_the_id_tws_names() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    drain(&commands);
    app.engine.event_sender.send(duplicate(10)).unwrap();
    app.poll_tws();
    let sent = drain(&commands);
    assert_eq!(asked_for_the_next_id(&sent), 1);
    assert!(placed_orders(&sent).is_empty(), "nothing is sent again by itself");
    assert!(app.engine.template_orders[0].fill.as_ref().is_some_and(|fill| fill.finished), "no fill attempts for it");
    assert!(app.engine.template_status.as_deref().is_some_and(|s| s.contains("Duplicate order id")), "{:?}", app.engine.template_status);
    assert_eq!(app.engine.trades_stored, []);
    app.engine.event_sender.send(TwsEvent::NextOrderId(4298)).unwrap();
    app.poll_tws();
    app.enter_template_trade();
    app.engine.confirm_template_order();
    assert_eq!(placed_orders(&drain(&commands)).iter().map(|(id, _)| *id).collect::<Vec<_>>(), [4298]);
}

#[test]
fn a_stop_and_target_refused_as_duplicates_are_not_shown_as_working() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    assert_eq!((app.engine.trades_stored[0].stop_order_id, app.engine.trades_stored[0].profit_order_id), (Some(11), Some(12)));
    app.engine.event_sender.send(duplicate(11)).unwrap();
    app.poll_tws();
    let trade = &app.engine.trades_stored[0];
    assert_eq!((trade.is_open(), trade.stop_order_id, trade.stop_now(), trade.profit_order_id), (true, None, None, Some(12)));
    assert!(logged(&app, "WARNING: TWS did not accept order 11"), "{:?}", app.engine.log_book.lines);
    assert!(logged(&app, "WARNING: the stop 11 of"), "{:?}", app.engine.log_book.lines);
    app.engine.event_sender.send(duplicate(12)).unwrap();
    app.poll_tws();
    assert_eq!((app.engine.trades_stored[0].profit_order_id, app.engine.trades_stored[0].profit_price), (None, None));
    assert!(placed_orders(&drain(&commands)).is_empty(), "nothing is sent again by itself");
}

#[test]
fn a_working_stop_stays_on_the_trade_when_only_its_change_is_refused() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.event_sender.send(order_status(11, "PreSubmitted", 0.0, 1.0)).unwrap();
    app.engine.event_sender.send(duplicate(11)).unwrap();
    app.poll_tws();
    assert_eq!(app.engine.trades_stored[0].stop_order_id, Some(11));
    assert!(app.engine.trades_stored[0].stop_now().is_some());
    // Also when TWS has sent no status since the connect: a change under way is a change of an order that exists.
    app.engine.exit_coverage.remaining.clear();
    app.engine.watch.exit_changes.insert(11, Decimal::ONE);
    app.engine.event_sender.send(duplicate(11)).unwrap();
    app.poll_tws();
    assert_eq!(app.engine.trades_stored[0].stop_order_id, Some(11));
}

#[test]
fn a_refused_instant_order_can_no_longer_be_cancelled() {
    let (mut app, commands) = connected_app();
    app.engine.next_order_id = Some(82);
    app.engine.instant_order.order_id = Some(81);
    app.engine.instant_order.status = Some("Sent to TWS".into());
    app.engine.event_sender.send(duplicate(81)).unwrap();
    app.poll_tws();
    assert_eq!((app.engine.instant_order.order_id, app.engine.instant_order.status.as_deref()), (None, None));
    assert!(app.instant.order_error.as_deref().is_some_and(|e| e.contains("#81") && e.contains("Duplicate order id")), "{:?}", app.instant.order_error);
    assert_eq!(asked_for_the_next_id(&drain(&commands)), 1);
}

#[test]
fn a_trade_just_filled_is_not_reported_gone_before_tws_lists_its_position() {
    let (mut app, _commands) = connected_app();
    let clock = crate::clock::TestClock::at_new_york(test_today().and_hms_opt(11, 0, 0).unwrap());
    let opened = crate::clock::Clock::local(&clock).format("%d-%m-%Y %H:%M:%S").to_string();
    app.engine.trades_stored.push(StoredTrade { opened, ..stored_put_spread() });
    app.engine.event_sender.send(TwsEvent::PositionsEnd).unwrap();
    app.poll_tws();
    for (seconds, gone) in [(0, false), (29, false), (30, true)] {
        let clock = crate::clock::TestClock::at_new_york(test_today().and_hms_opt(11, 0, 0).unwrap());
        clock.advance(Duration::from_secs(seconds));
        app.engine.clock = Box::new(clock);
        app.engine.check_closed_positions();
        assert_eq!(app.engine.position_gone(&app.engine.trades_stored[0]), gone, "after {seconds} s");
        assert_eq!(logged(&app, "no position left"), gone, "after {seconds} s");
    }
}
