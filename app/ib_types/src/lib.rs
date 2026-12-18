//! The data the TWS API exchanges about contracts, orders and positions, as plain types without any I/O: the connection
//! (`broker`) and the trading logic (`strategy`) both use them, so the logic does not depend on the connection.
#![forbid(unsafe_code)]

mod decimal;
mod order;
mod order_state;
mod rows;

pub use decimal::*;
pub use order::*;
pub use order_state::*;
pub use rows::*;
