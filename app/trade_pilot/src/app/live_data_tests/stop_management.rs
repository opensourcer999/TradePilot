//! The stop management of the settings against a fake TWS: the full stop split, the stop conversions, closing a trade beyond its stop
//! or after a margin rejection of its stop, and sending an entry again after a margin rejection.

use super::*;
use crate::test_support::d;

/// What was sent to TWS: the orders with their contracts.
fn sent_orders(commands: &[TwsCommand]) -> Vec<(i32, IbContract, IbOrder)> {
    commands
        .iter()
        .filter_map(
            |c| if let TwsCommand::PlaceOrder { order_id, contract, order } = c { Some((*order_id, contract.clone(), (**order).clone())) } else { None },
        )
        .collect()
}

/// The orders sent, readable in a failed assertion: id, type, action, quantity, prices and legs.
fn describe(placed: &[(i32, IbContract, IbOrder)]) -> String {
    placed
        .iter()
        .map(|(id, contract, order)| {
            format!(
                "#{id} {} {} {} aux {} lmt {} legs {:?}",
                order.order_type,
                order.action,
                order.total_quantity,
                order.aux_price,
                order.lmt_price,
                legs_of(contract)
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The legs an order's contract closes: the contract ids of a combo's legs, else the option itself by strike and right ("6690P"),
/// as TWS is sent a single option.
fn legs_of(contract: &IbContract) -> Vec<String> {
    if contract.combo_legs.is_empty() {
        vec![format!("{}{}", contract.strike, contract.right)]
    } else {
        contract.combo_legs.iter().map(|leg| leg.con_id.to_string()).collect()
    }
}

/// Moves the test clock on by `seconds` from New York 11:00 of the test day.
fn seconds_later(app: &mut App, seconds: u64) {
    let clock = crate::clock::TestClock::at_new_york(test_today().and_hms_opt(11, 0, 0).unwrap());
    clock.advance(Duration::from_secs(seconds));
    app.engine.clock = Box::new(clock);
}

/// Sets the bid and the ask of the option `con_id` of the chain.
fn quote_leg(app: &mut App, con_id: i32, bid: f64, ask: f64) {
    for contract in app.engine.chains.contracts.iter_mut().filter(|c| c.con_id == con_id) {
        contract.bid = Some(bid);
        contract.ask = Some(ask);
    }
}

fn chain_option(con_id: i32, right: &str, strike: f64, expiry: &str, bid: f64, ask: f64) -> crate::option_chain::OptionContract {
    crate::option_chain::OptionContract {
        con_id,
        symbol: "SPX".into(),
        right: right.into(),
        strike,
        expiry: expiry.to_string(),
        local_symbol: String::new(),
        req_id: Some(500 + con_id),
        bid: Some(bid),
        ask: Some(ask),
        delta: Some(0.1),
        implied_vol: None,
        updated: None,
        updated_at: Some(Instant::now()),
        requested_at: None,
    }
}

fn condor_fill(con_id: i32, side: &str, price: f64, expiry: &str) -> StoredExecution {
    StoredExecution {
        exec_id: format!("c{con_id}"),
        time: "20261116 10:00:00 America/New_York".into(),
        account: "DU1234567".into(),
        symbol: "SPX".into(),
        con_id,
        order_id: 40,
        order_ref: crate::trade_rebuild::order_ref(40, ""),
        sec_type: "OPT".into(),
        expiry: expiry.into(),
        right: String::new(),
        strike: d("0.0"),
        side: side.into(),
        quantity: rust_decimal::Decimal::from(1),
        price: crate::pricing::dec(price).unwrap(),
    }
}

/// An open IronCondor-Full #40 (1 contract at 3.00: put side 1.80, call side 1.20) with its Short stop #41 at 6.00 on both shorts and
/// its target #42 at 1.50, the template #9 behind it, the fills of its legs, and the full stop split switched on at 0.05.
fn app_with_a_full_condor() -> (App, mpsc::Receiver<TwsCommand>) {
    let (mut app, commands) = connected_app();
    let (_, expiry) = next_expiry();
    app.engine.chains.symbols = ChainSymbol::from_settings(&[]);
    app.engine.chains.underlyings.push(Underlying {
        symbol: "SPX".into(),
        req_id: 1,
        price: Some(6700.0),
        price_at: Some(Instant::now()),
        chain_requested: true,
    });
    app.engine.chains.contracts = vec![
        chain_option(1, "P", 6600.0, &expiry, 0.50, 0.60),
        chain_option(2, "P", 6590.0, &expiry, 0.00, 0.05),
        chain_option(3, "C", 6800.0, &expiry, 1.90, 2.00),
        chain_option(4, "C", 6810.0, &expiry, 0.20, 0.25),
    ];
    app.engine.templates = vec![TradeTemplate {
        id: 9,
        name: "ICF".into(),
        trade_type: "IronCondor-Full".into(),
        underlying_symbol: "SPX".into(),
        stop_type: "Short".into(),
        stop_order_type: "Market stop".into(),
        ..TradeTemplate::default()
    }];
    app.engine.exec_history = vec![
        condor_fill(1, "SLD", 2.10, &expiry),
        condor_fill(2, "BOT", 0.30, &expiry),
        condor_fill(3, "SLD", 1.40, &expiry),
        condor_fill(4, "BOT", 0.20, &expiry),
    ];
    let leg = |con_id: i32, strike: &str| Some(StoredLeg { con_id, strike: strike.into() });
    app.engine.trades_stored = vec![StoredTrade {
        day: "2026-11-16".into(),
        opened: "16-11-2026 10:00:00".into(),
        trade_type: "IronCondor-Full".into(),
        strikes: "6600/6590 P 6800/6810 C".into(),
        order_id: 40,
        qty: 1,
        price_open: d("3.00"),
        short_put: leg(1, "6600"),
        long_put: leg(2, "6590"),
        short_call: leg(3, "6800"),
        long_call: leg(4, "6810"),
        expiry: expiry.clone(),
        stop_order_id: Some(41),
        profit_order_id: Some(42),
        oca_group: Some("TradePilot-41".into()),
        stop_price: Some(d("6")),
        profit_price: Some(d("1.5")),
        adjustments: Some(StopAdjustments {
            order_type: "Market stop".into(),
            stop: Some("6".into()),
            legs: vec![(3, 1, false), (1, 1, false)],
            ..StopAdjustments::default()
        }),
        origin: Some(crate::storage::TradeOrigin { template_id: 9, root: 40, entries: 0, window_minutes: 0, trigger: 0, ratio_open: None }),
        ..stored_put_spread()
    }];
    app.engine.settings.convert_flags.iron_fly_stop_split_enabled = true;
    app.engine.settings.iron_fly_stop_split_price = "0.05".into();
    app.engine.next_order_id = Some(50);
    app.engine.session.account_is_paper = Some(true);
    (app, commands)
}

/// Lets the app look at its trades, as it does every second.
fn look(app: &mut App) {
    app.engine.refresh_trades(app.engine.clock.instant(), true);
}

fn cancelled(app: &mut App, order_id: i32) {
    app.engine.event_sender.send(order_status(order_id, "Cancelled", 0.0, 1.0)).unwrap();
    app.poll_tws();
}

#[test]
fn a_full_condor_whose_short_put_is_nearly_worthless_is_split_into_two_spreads_with_exits_of_their_own() {
    let (mut app, commands) = app_with_a_full_condor();
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    let first = drain(&commands);
    assert_eq!(cancelled_orders(&first), [41], "the stop goes first");
    assert!(sent_orders(&first).is_empty());

    cancelled(&mut app, 41);
    look(&mut app);
    let second = drain(&commands);
    assert_eq!(cancelled_orders(&second), [42], "then the target");
    assert!(app.engine.trades_stored.first().unwrap().is_open(), "not split while an order is working");

    cancelled(&mut app, 42);
    look(&mut app);
    let placed = sent_orders(&drain(&commands));

    let trades = &app.engine.trades_stored;
    assert_eq!(trades.len(), 3);
    assert!(trades[0].is_split(), "the condor is kept, as split");
    let (put, call) = (&trades[1], &trades[2]);
    assert_eq!((put.label().as_str(), put.price_open), ("SPX PutSpread 6600/6590 P", d("1.8")));
    assert_eq!((call.label().as_str(), call.price_open), ("SPX CallSpread 6800/6810 C", d("1.2")));

    // The put side costs 0.10 to close (0.10 ask of the short, no bid of the long): its target is lowered to 0.20; the call side
    // costs 1.80 and keeps 1.50.
    assert_eq!((put.profit_price, call.profit_price), (Some(d("0.2")), Some(d("1.5"))));
    assert_eq!((put.stop_price, call.stop_price), (Some(d("6")), Some(d("6"))), "the condor's stop on each side");
    assert_eq!(placed.len(), 4, "a target and a stop per side: {}", describe(&placed));
    for side in [put, call] {
        let (stop_id, target_id) = (side.stop_order_id.unwrap(), side.profit_order_id.unwrap());
        let (_, stop_contract, stop) = placed.iter().find(|(id, ..)| *id == stop_id).unwrap();
        let (_, target_contract, target) = placed.iter().find(|(id, ..)| *id == target_id).unwrap();
        let short = match (&side.short_put, &side.short_call) {
            (Some(put), _) => format!("{}P", put.strike),
            (_, Some(call)) => format!("{}C", call.strike),
            _ => unreachable!("a side has a short"),
        };
        assert_eq!((stop.order_type.as_str(), stop.aux_price, stop.total_quantity), ("STP", 6.0, 1.0));
        assert_eq!(legs_of(stop_contract), [short], "the stop buys back the side's short");
        assert_eq!(target.order_type, "LMT");
        assert_eq!(legs_of(target_contract).len(), 2, "the target closes both legs of the side");
        assert_eq!(stop.oca_group, target.oca_group, "stop and target of a side cancel each other");
    }
    assert_ne!(
        placed.iter().find(|(id, ..)| Some(*id) == put.stop_order_id).unwrap().2.oca_group,
        placed.iter().find(|(id, ..)| Some(*id) == call.stop_order_id).unwrap().2.oca_group,
        "the sides are apart"
    );

    // The Dashboard and the figures count the sides, not the condor.
    assert_eq!(app.trade_row_views().len(), 2);
    assert_eq!(app.engine.trades_today.len(), 2);
    assert!(app.engine.watch.split_pending.is_empty());
    look(&mut app);
    assert!(drain(&commands).is_empty(), "the sides are not split again");

    // After a restart the executions of the opening order are known: they bring back neither the condor nor a grown side.
    app.engine.import_trades_from_executions();
    assert_eq!(app.engine.trades_stored.len(), 3);
    assert!(app.engine.trades_stored[0].is_split() && app.engine.trades_stored[1].is_open() && app.engine.trades_stored[2].is_open());
}

#[test]
fn a_condor_with_a_level_hit_before_is_split_into_sides_whose_target_ends_what_is_left() {
    let (mut app, commands) = app_with_a_full_condor();
    {
        let condor = &mut app.engine.trades_stored[0];
        condor.qty = 2;
        condor.profit_order_id = Some(42);
        condor.exit_levels = Some(ExitLevels {
            qty: [1, 1, 0, 0],
            level: 1,
            order_ids: [Some(43), Some(42), None, None],
            closed: vec![(1, "-1.5".into())],
            prices: [Some("1.5".into()), Some("1".into()), None, None],
            legs: Vec::new(),
            outside_rth: false,
        });
    }
    for execution in &mut app.engine.exec_history {
        execution.quantity = rust_decimal::Decimal::from(2);
    }
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    cancelled(&mut app, 41);
    look(&mut app);
    cancelled(&mut app, 42);
    look(&mut app);
    drain(&commands);
    let call = app.engine.trades_stored[2].clone();
    assert_eq!((call.qty, call.remaining_qty()), (2, 1), "one contract was closed by the level before");
    assert_eq!(call.profit_price, Some(d("1")), "the target of the level that was next");
    let target = call.profit_order_id.unwrap();
    assert_eq!(call.exit_levels.as_ref().unwrap().order_ids[1], Some(target), "the target is the next level");
    fill(&mut app, target, 1.0, 1.0);
    let call = &app.engine.trades_stored[2];
    assert_eq!(call.status, "Closed", "the fill of the target ends the side");
    assert_eq!(call.remaining_qty(), 0);
}

#[test]
fn a_side_that_is_stopped_ends_alone_and_the_other_side_stays_open() {
    let (mut app, commands) = app_with_a_full_condor();
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    cancelled(&mut app, 41);
    look(&mut app);
    cancelled(&mut app, 42);
    look(&mut app);
    drain(&commands);
    let call_stop = app.engine.trades_stored[2].stop_order_id.unwrap();
    fill(&mut app, call_stop, 1.0, 6.0);
    assert_eq!(app.engine.trades_stored[2].status, "Stopped");
    assert!(app.engine.trades_stored[1].is_open(), "the put side carries on");
    assert!(app.engine.trades_stored[0].is_split());
}

#[test]
fn no_split_when_switched_off_above_the_price_or_without_the_fills_of_the_legs() {
    let (mut app, commands) = app_with_a_full_condor();
    look(&mut app);
    assert!(drain(&commands).is_empty(), "both shorts are worth more than 0.05");

    quote_leg(&mut app, 1, 0.05, 0.10);
    app.engine.settings.convert_flags.iron_fly_stop_split_enabled = false;
    look(&mut app);
    assert!(drain(&commands).is_empty(), "switched off");

    app.engine.settings.convert_flags.iron_fly_stop_split_enabled = true;
    app.engine.exec_history.clear();
    look(&mut app);
    assert!(drain(&commands).is_empty(), "without the fills the sides could not be priced: the stop stays");

    let (mut vertical, commands) = app_with_a_full_condor();
    quote_leg(&mut vertical, 1, 0.05, 0.10);
    vertical.engine.templates[0].stop_type = "Vertical".into();
    look(&mut vertical);
    assert!(drain(&commands).is_empty(), "only a Short stop is split");
}

#[test]
fn a_trade_whose_target_fills_while_the_split_waits_is_not_split() {
    let (mut app, commands) = app_with_a_full_condor();
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    cancelled(&mut app, 41);
    look(&mut app);
    fill(&mut app, 42, 1.0, 1.5);
    assert_eq!(app.engine.trades_stored[0].status, "Closed");
    drain(&commands);
    look(&mut app);
    assert!(sent_orders(&drain(&commands)).is_empty());
    assert_eq!(app.engine.trades_stored.len(), 1, "nothing is split");
    assert!(app.engine.watch.split_pending.is_empty());
}

#[test]
fn a_cancel_of_the_split_that_is_not_confirmed_is_sent_again_after_thirty_seconds() {
    let (mut app, commands) = app_with_a_full_condor();
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [41]);
    look(&mut app);
    assert!(drain(&commands).is_empty(), "waits for TWS");
    seconds_later(&mut app, 31);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [41]);
}

#[test]
fn the_cancelled_stop_of_a_split_raises_no_missing_stop_warning() {
    let (mut app, commands) = app_with_a_full_condor();
    app.engine.settings.alert_flags.missing_stop_notifications_enabled = true;
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    cancelled(&mut app, 41);
    drain(&commands);
    assert!(!app.engine.log_book.lines.iter().any(|line| line.contains("WARNING: the stop 41")), "{:?}", app.engine.log_book.lines);
}

/// A put spread filled with a Vertical stop (#11 on both legs) at 0.90 and a target (#12). The spread costs 0.40 to close, the short
/// alone 0.65: below the stop, so a stop on the short alone would not fire at once.
fn put_spread_with_a_vertical_stop() -> (App, mpsc::Receiver<TwsCommand>) {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    for template in &mut app.engine.templates {
        template.stop_type = "Vertical".into();
    }
    {
        let template = &mut app.engine.template_orders.first_mut().unwrap().template;
        template.stop_type = "Vertical".into();
        template.stop_multiple = 2.0;
        template.stop_order_type = "Market stop".into();
        template.profit_target_type = "Percentage".into();
        template.profit_target = Some(50.0);
    }
    app.engine.trades_stored.clear();
    drain(&commands);
    fill(&mut app, 10, 1.0, -0.3);
    drain(&commands);
    quote_leg(&mut app, 100, 0.60, 0.65);
    quote_leg(&mut app, 101, 0.25, 0.30);
    let trade = app.engine.trades_stored.last().unwrap();
    assert_eq!(trade.adjustments.as_ref().unwrap().legs.len(), 2, "the stop sells the long too");
    (app, commands)
}

#[test]
fn a_vertical_stop_whose_long_falls_to_the_price_is_placed_again_on_the_short_alone() {
    let (mut app, commands) = put_spread_with_a_vertical_stop();
    app.engine.settings.convert_flags.convert_vertical_to_short_enabled = true;
    app.engine.settings.convert_vertical_to_short_price = "0.05".into();
    let stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    look(&mut app);
    assert!(drain(&commands).is_empty(), "the long is worth 0.25");

    quote_leg(&mut app, 101, 0.05, 0.10);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [stop]);
    let trade = app.engine.trades_stored.last().unwrap();
    assert!(trade.adjustments.as_ref().unwrap().replace_pending);
    assert_eq!(trade.adjustments.as_ref().unwrap().legs, [(100, 1, false)]);

    cancelled(&mut app, stop);
    let placed = sent_orders(&drain(&commands));
    assert_eq!(placed.len(), 1, "{}", describe(&placed));
    let (id, contract, order) = &placed[0];
    assert_eq!(legs_of(contract), ["6690P"], "the short put alone");
    assert_eq!(order.aux_price, 0.9, "the stop keeps its price");
    assert_eq!(app.engine.trades_stored.last().unwrap().stop_order_id, Some(*id));
}

#[test]
fn a_conversion_after_which_the_stop_would_fire_at_once_is_held_back_and_logged_once() {
    let (mut app, commands) = put_spread_with_a_vertical_stop();
    app.engine.settings.convert_flags.convert_vertical_to_short_enabled = true;
    app.engine.settings.convert_vertical_to_short_price = "0.05".into();
    let stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    quote_leg(&mut app, 101, 0.05, 0.10);
    quote_leg(&mut app, 100, 0.85, 0.90);
    look(&mut app);
    seconds_later(&mut app, 40);
    look(&mut app);
    assert!(drain(&commands).is_empty(), "the short alone costs the stop price: the old stop stays");
    let held = app.engine.log_book.lines.iter().filter(|line| line.contains("held back")).count();
    assert_eq!(held, 1, "{:?}", app.engine.log_book.lines);
    assert_eq!(app.engine.trades_stored.last().unwrap().adjustments.as_ref().unwrap().legs.len(), 2);

    // No ask for the short: what the new stop would cost cannot be told, so it is not risked either.
    for contract in app.engine.chains.contracts.iter_mut().filter(|c| c.con_id == 100) {
        contract.ask = None;
    }
    seconds_later(&mut app, 80);
    look(&mut app);
    assert!(drain(&commands).is_empty());

    quote_leg(&mut app, 100, 0.80, 0.85);
    seconds_later(&mut app, 120);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [stop], "below the stop again: converted");
}

#[test]
fn an_unusable_conversion_price_converts_nothing_and_is_logged_once() {
    let (mut app, commands) = put_spread_with_a_vertical_stop();
    app.engine.settings.convert_flags.convert_vertical_to_short_enabled = true;
    app.engine.settings.convert_vertical_to_short_price = "abc".into();
    quote_leg(&mut app, 101, 0.00, 0.05);
    look(&mut app);
    seconds_later(&mut app, 40);
    look(&mut app);
    assert!(drain(&commands).is_empty());
    let warned = app.engine.log_book.lines.iter().filter(|line| line.contains("is not a number of 0 or more")).count();
    assert_eq!(warned, 1, "{:?}", app.engine.log_book.lines);

    app.engine.settings.convert_vertical_to_short_price = "0.05".into();
    look(&mut app);
    assert!(!app.engine.watch.conversion_price_warned);
    assert_eq!(cancelled_orders(&drain(&commands)).len(), 1);
}

#[test]
fn a_short_stop_takes_the_long_back_once_it_has_a_bid_of_ten_cents_but_not_after_the_zero_dte_time() {
    let (mut app, commands) = put_spread_with_a_vertical_stop();
    app.engine.settings.convert_flags.convert_vertical_to_short_enabled = true;
    app.engine.settings.convert_vertical_to_short_price = "0.05".into();
    app.engine.settings.convert_flags.convert_short_to_vertical_enabled = true;
    let stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    quote_leg(&mut app, 101, 0.05, 0.10);
    look(&mut app);
    cancelled(&mut app, stop);
    drain(&commands);
    let short_stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();

    quote_leg(&mut app, 101, 0.09, 0.12);
    app.engine.watch.conversion_tried.clear();
    look(&mut app);
    assert!(drain(&commands).is_empty(), "0.09 is not enough");

    quote_leg(&mut app, 101, 0.10, 0.12);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [short_stop]);
    cancelled(&mut app, short_stop);
    let placed = sent_orders(&drain(&commands));
    assert_eq!(legs_of(&placed[0].1), ["100", "101"], "the long is back in the stop");

    // After the 0-DTE time (15:00 by default) the long does not come back.
    let (mut late, commands) = put_spread_with_a_vertical_stop();
    late.engine.settings.convert_flags.convert_vertical_to_short_enabled = true;
    late.engine.settings.convert_vertical_to_short_price = "0.05".into();
    late.engine.settings.convert_flags.convert_short_to_vertical_enabled = true;
    let stop = late.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    quote_leg(&mut late, 101, 0.05, 0.10);
    look(&mut late);
    cancelled(&mut late, stop);
    drain(&commands);
    at_new_york(&mut late, 15, 30, 0);
    quote_leg(&mut late, 101, 0.50, 0.60);
    late.engine.watch.conversion_tried.clear();
    look(&mut late);
    assert_eq!(cancelled_orders(&drain(&commands)), Vec::<i32>::new());
}

#[test]
fn on_the_expiration_day_from_the_set_time_the_stop_buys_back_the_short_only() {
    let (mut app, commands) = put_spread_with_a_vertical_stop();
    app.engine.settings.time_flags.convert_0dte_enabled = true;
    app.engine.settings.convert_0dte_hour = "3".into();
    app.engine.settings.convert_0dte_minute = "00".into();
    app.engine.settings.time_flags.convert_0dte_pm = true;
    let stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    at_new_york(&mut app, 14, 59, 0);
    look(&mut app);
    assert!(drain(&commands).is_empty(), "before 15:00");
    at_new_york(&mut app, 15, 0, 0);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [stop]);
    assert_eq!(app.engine.trades_stored.last().unwrap().adjustments.as_ref().unwrap().legs, [(100, 1, false)]);
}

/// Stop and target share an OCA group, so TWS cancels the target too once the conversion's cancel of the stop reaches it - seen in a
/// real session. `TradePilot` keeps the target on record before cancelling the stop, so once both have ended the target is placed
/// again, joining the group of the stop the conversion placed in its stead (not a fresh group of its own, which would leave the two
/// unable to protect each other again).
#[test]
fn the_target_tws_cancels_with_the_converted_stop_is_placed_again_joining_the_new_stops_group() {
    let (mut app, commands) = put_spread_with_a_vertical_stop();
    app.engine.settings.time_flags.convert_0dte_enabled = true;
    app.engine.settings.convert_0dte_hour = "3".into();
    app.engine.settings.convert_0dte_minute = "00".into();
    app.engine.settings.time_flags.convert_0dte_pm = true;
    let stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    let target = app.engine.trades_stored.last().unwrap().profit_order_id.unwrap();

    at_new_york(&mut app, 15, 0, 0);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [stop]);
    assert_eq!(app.engine.watch.kept_exits.len(), 1, "the target is kept before TWS confirms anything");
    assert_eq!(app.engine.watch.kept_exits[0].orders, vec![target]);

    cancelled(&mut app, stop);
    let placed = sent_orders(&drain(&commands));
    assert_eq!(placed.len(), 1, "the adjusted stop alone so far: {}", describe(&placed));
    let new_stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    let group = app.engine.trades_stored.last().unwrap().oca_group.clone().unwrap();
    assert_eq!(placed[0].2.oca_group, group, "the new stop keeps the trade's OCA group");

    // TWS cancels the target too, with the old stop (same OCA group): placed again at the group the new stop is in now.
    cancelled(&mut app, target);
    let placed = sent_orders(&drain(&commands));
    assert_eq!(placed.len(), 1, "{}", describe(&placed));
    let (new_target, contract, order) = &placed[0];
    assert_eq!(order.order_type, "LMT");
    assert_eq!(order.oca_group, group, "joins the replaced stop's group, not a fresh one");
    assert_eq!(legs_of(contract), ["101", "100"], "closes the whole spread, as a target always does");
    let trade = app.engine.trades_stored.last().unwrap();
    assert_eq!((trade.profit_order_id, trade.stop_order_id), (Some(*new_target), Some(new_stop)));
    assert!(app.engine.watch.kept_exits.is_empty());
}

#[test]
fn a_trade_far_enough_beyond_its_stop_for_the_wait_is_closed_at_market() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.settings.stop_flags.close_beyond_stop_enabled = true;
    app.engine.settings.close_beyond_stop_pct = "10".into();
    app.engine.settings.close_beyond_stop_wait_seconds = "5".into();
    app.engine.settings.stop_flags.close_beyond_stop_market_order = true;
    // The stop is at 0.90; the trade is valued at the short's bid less the long's ask: 2.65 - 1.65 = 1.00 (11 % above it).
    quote_leg(&mut app, 100, 2.65, 2.75);
    quote_leg(&mut app, 101, 1.55, 1.65);
    app.engine.run_watchers();
    assert!(sent_orders(&drain(&commands)).is_empty(), "not for the wait yet");
    seconds_later(&mut app, 6);
    app.engine.run_watchers();
    let placed = sent_orders(&drain(&commands));
    assert_eq!(placed.len(), 1, "{}", describe(&placed));
    assert_eq!(placed[0].2.order_type, "MKT");
    assert_eq!(app.engine.trades_stored.last().unwrap().close_order_id, Some(placed[0].0));
    seconds_later(&mut app, 20);
    app.engine.run_watchers();
    assert!(sent_orders(&drain(&commands)).is_empty(), "closed once");
}

#[test]
fn a_trade_far_beyond_its_stop_is_not_closed_while_the_market_is_closed() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.settings.stop_flags.close_beyond_stop_enabled = true;
    app.engine.settings.close_beyond_stop_pct = "10".into();
    app.engine.settings.close_beyond_stop_wait_seconds = "5".into();
    // The clock runs on from before the open into the session, never back.
    let mut elapsed = 0;
    let mut step = |app: &mut App, seconds: u64| {
        elapsed += seconds;
        let clock = crate::clock::TestClock::at_new_york(test_today().and_hms_opt(9, 28, 0).unwrap());
        clock.advance(Duration::from_secs(elapsed));
        app.engine.clock = Box::new(clock);
        quote_leg(app, 100, 2.65, 2.75);
        quote_leg(app, 101, 1.55, 1.65);
        app.engine.run_watchers();
    };
    step(&mut app, 0);
    assert!(!app.engine.market_is_open());
    step(&mut app, 60);
    step(&mut app, 59);
    assert!(sent_orders(&drain(&commands)).is_empty(), "no market order before the session");
    step(&mut app, 1);
    assert!(app.engine.market_is_open());
    assert!(sent_orders(&drain(&commands)).is_empty(), "the wait begins when the market opens");
    step(&mut app, 6);
    assert_eq!(sent_orders(&drain(&commands)).len(), 1);
}

#[test]
fn an_unreadable_wait_or_percent_closes_nothing_instead_of_using_a_value_of_its_own() {
    for (pct, wait) in [("10", "ten"), ("10", "-5"), ("x", "5"), ("", "5")] {
        let (mut app, commands) = app_with_a_sent_template_order(true);
        filled_trade_with_exits(&mut app, &commands);
        app.engine.settings.stop_flags.close_beyond_stop_enabled = true;
        app.engine.settings.close_beyond_stop_pct = pct.into();
        app.engine.settings.close_beyond_stop_wait_seconds = wait.into();
        quote_leg(&mut app, 100, 2.65, 2.75);
        quote_leg(&mut app, 101, 1.55, 1.65);
        app.engine.run_watchers();
        seconds_later(&mut app, 600);
        app.engine.run_watchers();
        assert!(sent_orders(&drain(&commands)).is_empty(), "{pct:?} / {wait:?}");
        assert!(app.engine.settings_input_problem().is_some(), "the settings page names it");
    }
}

#[test]
fn a_trade_beyond_its_stop_by_less_than_the_percent_or_switched_off_stays_open() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.settings.close_beyond_stop_pct = "10".into();
    app.engine.settings.close_beyond_stop_wait_seconds = "0".into();
    quote_leg(&mut app, 100, 2.65, 2.75);
    quote_leg(&mut app, 101, 1.55, 1.65);
    app.engine.run_watchers();
    seconds_later(&mut app, 2);
    app.engine.run_watchers();
    assert!(sent_orders(&drain(&commands)).is_empty(), "switched off: a warning only");
    app.engine.settings.stop_flags.close_beyond_stop_enabled = true;
    quote_leg(&mut app, 100, 2.60, 2.70);
    seconds_later(&mut app, 4);
    app.engine.run_watchers();
    seconds_later(&mut app, 6);
    app.engine.run_watchers();
    assert!(sent_orders(&drain(&commands)).is_empty(), "0.95 is only 5.6 % above the stop");
    quote_leg(&mut app, 100, 2.65, 2.75);
    seconds_later(&mut app, 8);
    app.engine.run_watchers();
    assert_eq!(sent_orders(&drain(&commands)).len(), 1, "at 1.00 it is closed (wait 0)");
}

#[test]
fn a_stop_refused_for_margin_closes_the_trade_at_market_but_a_margin_warning_does_not() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    filled_trade_with_exits(&mut app, &commands);
    app.engine.settings.stop_flags.close_on_stop_margin_rejection = true;
    let stop = app.engine.trades_stored.last().unwrap().stop_order_id.unwrap();
    app.engine
        .event_sender
        .send(TwsEvent::RequestError { req_id: stop, code: 2148, message: "Margin warning: the account is close to a margin call".into() })
        .unwrap();
    app.poll_tws();
    assert!(sent_orders(&drain(&commands)).is_empty(), "a warning leaves the stop working");
    app.engine.event_sender.send(TwsEvent::RequestError { req_id: stop, code: 201, message: "Order rejected - reason: insufficient margin".into() }).unwrap();
    app.poll_tws();
    let placed = sent_orders(&drain(&commands));
    assert_eq!(placed.len(), 1, "{}", describe(&placed));
    assert_eq!(placed[0].2.order_type, "MKT");
}

#[test]
fn an_entry_refused_for_margin_is_sent_again_three_times_then_given_up() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    app.engine.settings.alert_flags.retry_on_margin_rejection = true;
    drain(&commands);
    let mut order_id = 10;
    for attempt in 1..=3 {
        app.engine
            .event_sender
            .send(TwsEvent::RequestError { req_id: order_id, code: 201, message: "Order rejected - reason: insufficient margin".into() })
            .unwrap();
        app.engine.event_sender.send(order_status(order_id, "Cancelled", 0.0, 1.0)).unwrap();
        app.poll_tws();
        app.engine.margin_retry_tick(app.engine.clock.instant());
        assert!(sent_orders(&drain(&commands)).is_empty(), "attempt {attempt}: waits 20 seconds");
        seconds_later(&mut app, 21 * attempt);
        app.engine.margin_retry_tick(app.engine.clock.instant());
        let placed = sent_orders(&drain(&commands));
        assert_eq!(placed.len(), 1, "attempt {attempt}: {}", describe(&placed));
        assert_ne!(placed[0].0, order_id, "a new order id");
        assert_eq!(placed[0].2.lmt_price, app.engine.template_orders[0].entry.limit.to_f64().unwrap(), "at the limit the entry started with");
        order_id = placed[0].0;
    }
    app.engine
        .event_sender
        .send(TwsEvent::RequestError { req_id: order_id, code: 201, message: "Order rejected - reason: insufficient margin".into() })
        .unwrap();
    app.poll_tws();
    seconds_later(&mut app, 200);
    app.engine.margin_retry_tick(app.engine.clock.instant());
    assert!(sent_orders(&drain(&commands)).is_empty(), "used up");
}

#[test]
fn an_entry_refused_for_margin_is_not_sent_again_when_switched_off() {
    let (mut app, commands) = app_with_a_sent_template_order(true);
    drain(&commands);
    app.engine.event_sender.send(TwsEvent::RequestError { req_id: 10, code: 201, message: "Order rejected - reason: insufficient margin".into() }).unwrap();
    app.poll_tws();
    seconds_later(&mut app, 60);
    app.engine.margin_retry_tick(app.engine.clock.instant());
    assert!(sent_orders(&drain(&commands)).is_empty());
}

#[test]
fn the_stops_of_both_sides_of_one_order_are_converted_in_the_same_look() {
    let (mut app, commands) = put_spread_with_a_vertical_stop();
    with_a_second_side(&mut app);
    if let Some(adjustments) = app.engine.trades_stored[1].adjustments.as_mut() {
        adjustments.legs = vec![(102, 1, false), (103, 1, true)];
    }
    app.engine.settings.convert_flags.convert_vertical_to_short_enabled = true;
    app.engine.settings.convert_vertical_to_short_price = "0.05".into();
    let put_stop = app.engine.trades_stored[0].stop_order_id.unwrap();
    quote_leg(&mut app, 101, 0.05, 0.10);
    quote_leg(&mut app, 103, 0.05, 0.10);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [put_stop, 21], "one side's conversion does not hold up the other's");
}

/// The test app with its chain and template, ready to enter the template trade #4 (SPX), with the risk limits `limits`
/// (contracts per symbol, daily loss, orders per minute).
fn app_ready_to_enter(limits: (&str, &str, &str)) -> (App, mpsc::Receiver<TwsCommand>) {
    let (dte, expiry) = next_expiry();
    let (mut app, commands) = app_with_a_chain_and_a_template(&expiry, dte);
    app.engine.settings.risk_max_contracts_per_symbol = limits.0.into();
    app.engine.settings.risk_max_daily_loss = limits.1.into();
    app.engine.settings.risk_max_orders_per_minute = limits.2.into();
    app.instant.template_id = Some(4);
    app.instant.template_qty = "1".into();
    app.template_order_flags.instant_template_transmit = true;
    app.instant.account = "DU1234567".into();
    (app, commands)
}

/// Enters the template trade; whether an opening order went out.
fn enter(app: &mut App) -> bool {
    let before = app.engine.template_orders.len();
    app.enter_template_trade();
    app.engine.confirm_template_order();
    app.engine.template_orders.len() > before
}

#[test]
fn a_new_position_beyond_the_contracts_of_its_symbol_is_refused() {
    let (mut app, _commands) = app_ready_to_enter(("2", "0", "0"));
    app.engine.trades_stored.push(StoredTrade { symbol: "SPX".into(), qty: 2, ..stored_put_spread() });
    assert!(!enter(&mut app), "2 open + 1 new is more than 2");
    assert!(
        app.engine.log_book.lines.iter().any(|line| line.contains("risk check: SPX x1 refused") && line.contains("limit of 2")),
        "{:?}",
        app.engine.log_book.lines
    );
    let (mut app, _commands) = app_ready_to_enter(("3", "0", "0"));
    app.engine.trades_stored.push(StoredTrade { symbol: "SPX".into(), qty: 2, ..stored_put_spread() });
    assert!(enter(&mut app), "2 open + 1 new is within 3");
}

#[test]
fn entries_still_working_count_towards_the_contracts_of_their_symbol_until_they_end() {
    let (mut app, _commands) = app_ready_to_enter(("2", "0", "0"));
    assert!(enter(&mut app));
    assert!(enter(&mut app), "1 working + 1 new is within 2");
    assert!(!enter(&mut app), "2 working, not filled yet + 1 new is more than 2");
    assert!(
        app.engine.log_book.lines.iter().any(|line| line.contains("risk check: SPX x1 refused") && line.contains("limit of 2")),
        "{:?}",
        app.engine.log_book.lines
    );
    let first = app.engine.template_orders.first().unwrap().order_id;
    app.engine
        .event_sender
        .send(TwsEvent::OrderStatus {
            order_id: first,
            status: "Cancelled".into(),
            filled: Decimal::from(0),
            remaining: Decimal::from(1),
            avg_fill_price: Some(d("0.0")),
        })
        .unwrap();
    app.poll_tws();
    assert!(!app.engine.watch.entries_working.contains_key(&first));
    assert!(enter(&mut app), "the cancelled entry no longer counts");
}

#[test]
fn after_the_daily_loss_limit_no_new_position_is_opened_for_the_rest_of_the_day() {
    let (mut app, _commands) = app_ready_to_enter(("0", "1000", "0"));
    app.engine.trades_stored.push(StoredTrade {
        day: "2026-11-16".into(),
        status: "Closed".into(),
        price_close: Some(Decimal::new(-700, 2)),
        ..stored_put_spread()
    });
    app.engine.refresh_trades(app.engine.clock.instant(), true);
    assert!(!enter(&mut app), "a loss of 1,200 (2 contracts: 1.00 in, 7.00 out) reaches the limit of 1,000");
    // The loss is made good again: the day stays closed for new positions.
    app.engine.trades_stored.clear();
    app.engine.refresh_trades(app.engine.clock.instant(), true);
    assert!(!enter(&mut app), "no new position for the rest of the day");
    assert_eq!(app.engine.watch.loss_stop_day.as_deref(), Some(app.engine.clock.new_york_today().as_str()));
}

#[test]
fn a_loss_in_euros_is_not_counted_against_the_daily_loss_limit_in_dollars() {
    let (mut app, _commands) = app_ready_to_enter(("0", "1000", "0"));
    let dax_loss = StoredTrade {
        symbol: "DAX".into(),
        day: "2026-11-16".into(),
        status: "Closed".into(),
        price_close: Some(Decimal::new(-700, 2)),
        ..stored_put_spread()
    };
    app.engine.trades_stored.push(dax_loss);
    app.engine.refresh_trades(app.engine.clock.instant(), true);
    assert!(enter(&mut app), "1,200 EUR are not 1,200 dollars");
    assert_eq!(app.engine.watch.loss_stop_day, None);
}

#[test]
fn the_daily_loss_stop_holds_over_a_restart_on_the_same_day_and_an_unreadable_file_stops_too() {
    let guard = crate::test_support::TempDir::new("loss-stop");
    let dir = guard.to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("loss_stop.json");
    let (mut app, _commands) = app_ready_to_enter(("0", "1000", "0"));
    app.engine.watch.loss_stop_file = Some(file.clone());
    app.engine.trades_stored.push(StoredTrade {
        day: "2026-11-16".into(),
        status: "Closed".into(),
        price_close: Some(Decimal::new(-700, 2)),
        ..stored_put_spread()
    });
    app.engine.refresh_trades(app.engine.clock.instant(), true);
    assert!(!enter(&mut app), "the limit is reached");
    // Restarted with the loss made good: the day stays closed for new positions.
    let (mut restarted, _commands) = app_ready_to_enter(("0", "1000", "0"));
    restarted.engine.watch.loss_stop_file = Some(file.clone());
    restarted.engine.read_loss_stop();
    assert!(!enter(&mut restarted), "no new position after the restart");
    assert!(restarted.engine.log_book.lines.iter().any(|l| l.contains("reached earlier today (before the restart)")), "{:?}", restarted.engine.log_book.lines);
    // A day before today does not count any more.
    let earlier = (test_today() - chrono::Days::new(1)).format("%Y%m%d");
    std::fs::write(&file, format!(r#"{{"day":"{earlier}"}}"#)).unwrap();
    let (mut next_day, _commands) = app_ready_to_enter(("0", "1000", "0"));
    next_day.engine.watch.loss_stop_file = Some(file.clone());
    next_day.engine.read_loss_stop();
    assert!(enter(&mut next_day), "the stop of an earlier day is over");
    std::fs::write(&file, "not json").unwrap();
    let (mut broken, _commands) = app_ready_to_enter(("0", "1000", "0"));
    broken.engine.watch.loss_stop_file = Some(file);
    broken.engine.read_loss_stop();
    assert!(!enter(&mut broken), "unreadable: no new position today, to be safe");
}

#[test]
fn more_new_orders_in_a_minute_than_the_limit_are_refused_and_counted_again_a_minute_later() {
    let (mut app, _commands) = app_ready_to_enter(("0", "0", "2"));
    assert!(enter(&mut app));
    assert!(enter(&mut app));
    assert!(!enter(&mut app), "the third within a minute");
    assert!(app.engine.log_book.lines.iter().any(|line| line.contains("2 opening order(s) within the last minute")));
    seconds_later(&mut app, 61);
    // The quotes of the chain go on ticking meanwhile.
    let now = app.engine.clock.instant();
    for contract in &mut app.engine.chains.contracts {
        contract.updated_at = Some(now);
    }
    if let Some(underlying) = app.engine.chains.underlyings.first_mut() {
        underlying.price_at = Some(now);
    }
    assert!(enter(&mut app), "a minute later the count starts afresh: {:?}", app.engine.log_book.lines.iter().rev().take(3).collect::<Vec<_>>());
}

#[test]
fn an_instant_order_that_closes_a_trade_is_never_held_up_by_the_risk_limits() {
    let (mut app, _commands) = app_ready_to_enter(("1", "0", "0"));
    let trade = StoredTrade { symbol: "SPX".into(), qty: 5, ..stored_put_spread() };
    app.engine.trades_stored.push(trade.clone());
    let mut contract = IbContract { symbol: "SPX".into(), sec_type: "OPT".into(), right: "P".into(), strike: 6650.0, ..IbContract::default() };
    contract.last_trade_date_or_contract_month = trade.expiry.clone();
    assert!(app.engine.instant_order_closes(&contract, "BUY", "DU1234567"), "buying back the short of the trade");
    contract.strike = 6640.0;
    assert!(app.engine.instant_order_closes(&contract, "SELL", "DU1234567"), "selling its long");
    assert!(!app.engine.instant_order_closes(&contract, "BUY", "DU1234567"), "buying more of the long opens");
}

#[test]
fn a_split_that_has_started_waits_with_a_warning_while_the_kill_switch_is_on_and_goes_on_after() {
    let (mut app, commands) = app_with_a_full_condor();
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [41]);
    cancelled(&mut app, 41);
    app.engine.trip_kill_switch();
    look(&mut app);
    look(&mut app);
    assert!(drain(&commands).iter().all(|c| !matches!(c, TwsCommand::CancelOrder { .. } | TwsCommand::PlaceOrder { .. })));
    let warnings = app.engine.log_book.lines.iter().filter(|l| l.contains("full stop split of") && l.contains("waits: no order can be sent")).count();
    assert_eq!(warnings, 1, "said once: {:?}", app.engine.log_book.lines);
    // Switched off again: the split goes on where it stood, although the switch of the split is off now too.
    app.engine.reset_kill_switch();
    app.engine.settings.convert_flags.iron_fly_stop_split_enabled = false;
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [42], "then the target");
}

#[test]
fn a_split_starts_only_while_the_market_is_open() {
    let (mut app, commands) = app_with_a_full_condor();
    quote_leg(&mut app, 1, 0.05, 0.10);
    at_new_york(&mut app, 17, 0, 0);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [] as [i32; 0]);
    assert!(app.engine.watch.split_pending.is_empty());
}

#[test]
fn a_split_that_has_started_goes_on_after_a_restart() {
    let dir = std::env::temp_dir().join(format!("tradepilot-split-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("split_pending.json");
    let (mut app, commands) = app_with_a_full_condor();
    app.engine.watch.split_file = Some(file.clone());
    quote_leg(&mut app, 1, 0.05, 0.10);
    look(&mut app);
    assert_eq!(cancelled_orders(&drain(&commands)), [41]);
    // Restarted: the stop is gone in TWS, and the short has gained again - the split is finished all the same.
    let (mut restarted, commands) = app_with_a_full_condor();
    restarted.engine.trades_stored.first_mut().unwrap().stop_order_id = None;
    restarted.engine.watch.split_file = Some(file);
    restarted.engine.read_split_pending();
    assert!(restarted.engine.log_book.lines.iter().any(|l| l.contains("goes on after the restart")), "{:?}", restarted.engine.log_book.lines);
    quote_leg(&mut restarted, 1, 2.0, 2.1);
    look(&mut restarted);
    assert_eq!(cancelled_orders(&drain(&commands)), [42], "it goes on with the target");
    let _ = std::fs::remove_dir_all(dir);
}
