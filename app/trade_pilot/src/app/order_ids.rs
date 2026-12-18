//! The order ids of `App`: the next id stays above every id TWS has reported, and an order refused for its id (103) is ended.
//!
//! IB requires it as soon as the orders of other API clients are listed: "subsequent orders placed by that client must have order IDs
//! greater than the order IDs of all orders returned" (TWS API, Placing Orders, The Next Valid Identifier). `nextValidId` at the start
//! of the session does not cover orders other clients place later.

use super::engine::Engine;
use super::{App, TwsCommand};
use broker::OrderState;
use rust_decimal::Decimal;

/// TWS error "Duplicate order id": "less than or equal to the order ID of a previous order from this client" (IB, Message Codes).
pub(super) const DUPLICATE_ORDER_ID: i32 = 103;

impl App {
    /// TWS refused `order_id` as a duplicate. No `orderStatus` follows for it, so it is ended here: the trade or the schedule run it
    /// belongs to no longer counts on it. It is not sent again by this; TWS is asked for the next id it accepts.
    pub(super) fn on_duplicate_order_id(&mut self, order_id: i32, message: &str) {
        let asked = self.engine.tws_cmd_sender.as_ref().is_some_and(|sender| sender.send(TwsCommand::RequestNextOrderId).is_ok());
        let note = if asked { "asked TWS for the next valid id" } else { "TWS could not be asked for the next valid id" };
        self.log(&format!("WARNING: TWS did not accept order {order_id} (TWS {DUPLICATE_ORDER_ID}: {message}) - {note}"));
        self.engine.on_template_order_status(order_id, &OrderState::Cancelled, Decimal::ZERO, Decimal::ZERO, Some(Decimal::ZERO));
        self.engine.on_exit_order_status(order_id, &OrderState::Cancelled, Decimal::ZERO, Some(Decimal::ZERO));
        let text = format!(
            "{} #{order_id}: TWS {DUPLICATE_ORDER_ID}: {message}",
            self.tr("The order was NOT accepted by TWS", "Die Order wurde von der TWS NICHT angenommen")
        );
        if self.engine.instant_order.order_id == Some(order_id) {
            // There is no order to cancel or to wait for.
            self.engine.instant_order.order_id = None;
            self.engine.instant_order.status = None;
            self.engine.instant_order.sent = None;
            self.instant.order_error = Some(text.clone());
        }
        self.engine.show_notice(text);
    }
}

impl Engine {
    /// TWS's `nextValidId`. The id never goes down within a session: orders handed to the connection may still be on their way.
    pub(super) fn on_next_order_id(&mut self, id: i32) {
        let next = self.next_order_id.map_or(id, |current| current.max(id));
        self.debug(&format!("TWS next valid order id {id}: the next order gets id {next}"));
        self.next_order_id = Some(next);
    }

    /// TWS reported an order with `order_id`, of this app or of another client: the next order gets a higher id. Without a session
    /// nothing changes, the next one starts with `nextValidId`.
    pub(super) fn keep_order_ids_above(&mut self, order_id: i32) {
        let Some(next) = self.next_order_id.filter(|next| order_id >= *next) else { return };
        let raised = order_id.saturating_add(1);
        self.next_order_id = Some(raised);
        self.log(&format!("TWS reported order {order_id}: the next order gets id {raised} instead of {next}"));
    }

    /// Whether TWS has `order_id` as a working order: what is refused then is a change of it, not the order itself.
    pub(super) fn is_known_working_order(&self, order_id: i32) -> bool {
        self.exit_coverage.remaining.contains_key(&order_id) || self.watch.exit_changes.contains_key(&order_id)
    }
}
