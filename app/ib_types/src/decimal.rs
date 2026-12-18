//! Numbers as TWS sends them, read straight from the text into a `Decimal`, so no binary rounding enters. Quantities can have
//! decimals: from server version 101 (`MIN_SERVER_VER_FRACTIONAL_POSITIONS`) the API sends positions, fills, remaining
//! quantities and execution sizes as decimal numbers, before that as whole numbers (`ibapi/decoder.py`). Prices come as
//! decimal numbers; an unset price is the largest double (`UNSET_DOUBLE`), which no `Decimal` holds.

use rust_decimal::Decimal;
use std::str::FromStr;

/// The number a TWS field holds ("3", "-2", "1.5", "0.0", "1E2"), normalized ("2.0" is 2); `None` for an empty field,
/// a text that is no number or a number too large for a `Decimal` (an unset price).
#[must_use]
pub fn parse_decimal(text: &str) -> Option<Decimal> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Decimal::from_str(text).or_else(|_| Decimal::from_scientific(text)).ok().map(|value| value.normalize())
}

/// A figure that TWS may leave unset: `Some(Some(number))`, `Some(None)` for its unset value (`UNSET_DOUBLE`, the largest double,
/// `ibapi/common.py`), `None` for a text that is no number.
#[must_use]
pub fn parse_figure(text: &str) -> Option<Option<Decimal>> {
    match parse_decimal(text) {
        Some(number) => Some(Some(number)),
        None => text.trim().parse::<f64>().ok().filter(|number| number.total_cmp(&f64::MAX).is_eq()).map(|_| None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_read_exactly_from_its_text() {
        assert_eq!(parse_decimal("3"), Some(Decimal::new(3, 0)));
        assert_eq!(parse_decimal(" -2 "), Some(Decimal::new(-2, 0)));
        assert_eq!(parse_decimal("2.0"), Some(Decimal::new(2, 0)));
        assert_eq!(parse_decimal("2.0").map(|q| q.to_string()), Some("2".to_string()));
        assert_eq!(parse_decimal("0.1"), Some(Decimal::new(1, 1)), "no binary rounding");
        assert_eq!(parse_decimal("1E2"), Some(Decimal::new(100, 0)));
        assert_eq!(parse_decimal(""), None);
        assert_eq!(parse_decimal("abc"), None);
        assert_eq!(parse_decimal("1.7976931348623157E308"), None, "an unset price");
    }

    #[test]
    fn a_figure_tells_the_unset_value_of_tws_from_a_garbled_one() {
        assert_eq!(parse_figure("61.2"), Some(Some(Decimal::new(612, 1))));
        assert_eq!(parse_figure("1.7976931348623157E308"), Some(None), "unset");
        assert_eq!(parse_figure("x"), None, "garbled");
        assert_eq!(parse_figure(""), None);
        assert_eq!(parse_figure("1E300"), None, "too large, but not the unset value");
    }
}
