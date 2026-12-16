//! The day the tests stand on (Monday 16-11-2026) and the expiries counted from it, so no test carries a fixed expiry date.

use chrono::NaiveDate;

/// The day the tests stand on.
pub fn test_day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 16).unwrap_or_default()
}

/// The expiry `days` after the test day, as TWS writes it (yyyyMMdd).
pub fn expiry(days: i64) -> String {
    (test_day() + chrono::Duration::days(days)).format("%Y%m%d").to_string()
}

/// The day `days` after the test day in `pattern` (chrono's format), for times worked out from an expiry.
pub fn day_text(days: i64, pattern: &str) -> String {
    (test_day() + chrono::Duration::days(days)).format(pattern).to_string()
}
