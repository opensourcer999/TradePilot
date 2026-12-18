//! Helpers for the tests of this crate.

use rust_decimal::Decimal;

/// The number written in `text` ("1.25", "-3"), for figures in tests.
pub fn d(text: &str) -> Decimal {
    text.parse().unwrap()
}
