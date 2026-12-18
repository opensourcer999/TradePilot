//! The number fields of the settings: for each one its name, its range and what an empty field means, read in one place.
//!
//! "Save Settings" refuses a value that does not fit (`problems`), and a settings file with such a value is reported when it is read.
//! A feature whose number cannot be read does nothing; it never falls back to another value.

use crate::storage::PersistedSettings;
use rust_decimal::Decimal;

/// A number field of the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberField {
    /// Settings > Logs: the days of log files kept.
    CleanupDays,
    /// Settings > Appearance: the font size of the tables, in points.
    GridFont,
    /// Settings > Trading: the daily profit target in dollars (0 = off).
    DailyProfitTarget,
    /// Settings > Trading: the seconds the profit must stay above the target.
    ProfitTargetDelay,
    /// Settings > Trading: the net liquidation value used instead of the one TWS reports (0 = off).
    NetLiquidityOverride,
    /// Settings > Trading Features: the price of the full stop split.
    SplitPrice,
    /// Settings > Trading Features: the bid price of "Convert Vertical to Short".
    VerticalToShortPrice,
    /// Settings > Safety: the most contracts open in one symbol (0 = no limit).
    MaxContractsPerSymbol,
    /// Settings > Safety: the loss of today in dollars from which on no position is opened (0 = no limit).
    MaxDailyLoss,
    /// Settings > Safety: the most new opening orders within a minute (0 = no limit).
    MaxOrdersPerMinute,
    /// Settings > Safety: how far, in percent, the cost to close must be above the stop before the trade is closed.
    BeyondStopPercent,
    /// Settings > Safety: the seconds the cost to close must stay that far above the stop.
    BeyondStopWait,
    /// Settings > Trading: the slippage of a stop fill, in percent of the stop, that is reported (0 = off).
    HighSlippage,
}

/// What a number field accepts.
struct Spec {
    /// The name of the field in messages.
    name: &'static str,
    /// The smallest value.
    min: i64,
    /// The largest value, if there is one.
    max: Option<i64>,
    /// Whether only whole numbers are taken.
    whole: bool,
    /// The value an empty field stands for, as the help of the field says; `None`: it must be filled in.
    when_empty: Option<i64>,
}

impl NumberField {
    /// Every number field.
    pub const ALL: [Self; 13] = [
        Self::CleanupDays,
        Self::GridFont,
        Self::DailyProfitTarget,
        Self::ProfitTargetDelay,
        Self::NetLiquidityOverride,
        Self::SplitPrice,
        Self::VerticalToShortPrice,
        Self::MaxContractsPerSymbol,
        Self::MaxDailyLoss,
        Self::MaxOrdersPerMinute,
        Self::BeyondStopPercent,
        Self::BeyondStopWait,
        Self::HighSlippage,
    ];

    fn spec(self) -> Spec {
        let (name, min, max, whole, when_empty) = match self {
            Self::CleanupDays => ("log cleanup interval (days)", 1, None, true, Some(90)),
            Self::GridFont => ("grid font size", 10, Some(24), true, None),
            Self::DailyProfitTarget => ("daily profit target", 0, None, false, Some(0)),
            Self::ProfitTargetDelay => ("daily profit target delay (seconds)", 0, None, true, Some(15)),
            Self::NetLiquidityOverride => ("net liquidity override", 0, None, false, Some(0)),
            Self::SplitPrice => ("full stop split price", 0, None, false, None),
            Self::VerticalToShortPrice => ("Convert Vertical to Short bid price", 0, None, false, None),
            Self::MaxContractsPerSymbol => ("maximum open contracts", 0, None, true, Some(0)),
            Self::MaxDailyLoss => ("daily loss limit", 0, None, false, Some(0)),
            Self::MaxOrdersPerMinute => ("maximum orders per minute", 0, None, true, Some(0)),
            Self::BeyondStopPercent => ("close beyond stop (percent)", 0, None, false, None),
            Self::BeyondStopWait => ("close beyond stop wait (seconds)", 0, None, true, Some(60)),
            Self::HighSlippage => ("high slippage (percent)", 0, None, false, Some(0)),
        };
        Spec { name, min, max, whole, when_empty }
    }

    /// The text of the field in `settings`.
    fn text(self, settings: &PersistedSettings) -> &str {
        match self {
            Self::CleanupDays => &settings.settings_cleanup_interval,
            Self::GridFont => &settings.settings_grid_font,
            Self::DailyProfitTarget => &settings.daily_profit_target,
            Self::ProfitTargetDelay => &settings.daily_profit_target_delay_seconds,
            Self::NetLiquidityOverride => &settings.net_liquidity_override,
            Self::SplitPrice => &settings.iron_fly_stop_split_price,
            Self::VerticalToShortPrice => &settings.convert_vertical_to_short_price,
            Self::MaxContractsPerSymbol => &settings.risk_max_contracts_per_symbol,
            Self::MaxDailyLoss => &settings.risk_max_daily_loss,
            Self::MaxOrdersPerMinute => &settings.risk_max_orders_per_minute,
            Self::BeyondStopPercent => &settings.close_beyond_stop_pct,
            Self::BeyondStopWait => &settings.close_beyond_stop_wait_seconds,
            Self::HighSlippage => &settings.high_slippage_pct,
        }
    }

    /// The value typed as `text` (a comma taken as the decimal point).
    ///
    /// # Errors
    /// The message names the field and what it takes when the text is not a number in its range, not whole where it must be,
    /// or empty where it must be filled in.
    pub fn parse(self, text: &str) -> Result<Decimal, String> {
        let spec = self.spec();
        let text = text.trim();
        if let (true, Some(value)) = (text.is_empty(), spec.when_empty) {
            return Ok(Decimal::from(value));
        }
        let kind = if spec.whole { "a whole number" } else { "a number" };
        let range = match spec.max {
            Some(max) => format!("from {} to {max}", spec.min),
            None => format!("from {} up", spec.min),
        };
        let fits = |value: &Decimal| {
            *value >= Decimal::from(spec.min) && spec.max.is_none_or(|max| *value <= Decimal::from(max)) && (!spec.whole || value.fract().is_zero())
        };
        crate::pricing::parse_decimal(text).filter(fits).ok_or_else(|| format!("{} must be {kind} {range}", spec.name))
    }

    /// The value of the field in `settings` (see `parse`).
    ///
    /// # Errors
    /// As `parse`.
    pub fn value(self, settings: &PersistedSettings) -> Result<Decimal, String> {
        self.parse(self.text(settings))
    }

    /// The value of a whole-number field in `settings`.
    ///
    /// # Errors
    /// As `parse`, and when the number does not fit a `u32`.
    pub fn count(self, settings: &PersistedSettings) -> Result<u32, String> {
        let value = self.value(settings)?;
        u32::try_from(value).map_err(|_| format!("{} is too large", self.spec().name))
    }
}

/// Every value of `settings` that cannot be used: the number fields, the TWS host and port, the client id and the SMTP port (when
/// there is an SMTP server). Empty when all of them are fine.
#[must_use]
pub fn problems(settings: &PersistedSettings) -> Vec<String> {
    let mut problems: Vec<String> = NumberField::ALL.iter().filter_map(|field| field.value(settings).err()).collect();
    if let Err(error) = broker::parse_tws_endpoint(&settings.tws_host, &settings.tws_port) {
        problems.push(error);
    }
    if let Err(error) = broker::parse_client_id(&settings.settings_client_id) {
        problems.push(error);
    }
    problems.extend(smtp_port_problem(&settings.smtp_host, &settings.smtp_port));
    problems
}

/// What is wrong with the SMTP port `port` when there is an SMTP server `host`; without a server the port is not used.
#[must_use]
pub fn smtp_port_problem(host: &str, port: &str) -> Option<String> {
    let fine = port.trim().parse::<u16>().is_ok_and(|port| port != 0);
    (!host.trim().is_empty() && !fine).then(|| "SMTP port must be a whole number from 1 to 65535".to_string())
}

#[cfg(test)]
mod tests {
    use super::{problems, NumberField};
    use crate::test_support::d;
    use rust_decimal::Decimal;

    #[test]
    fn a_number_is_taken_with_a_comma_and_spaces_and_an_empty_field_is_the_value_its_help_names() {
        assert_eq!(NumberField::DailyProfitTarget.parse(" 12,5 "), Ok(d("12.5")));
        assert_eq!(NumberField::DailyProfitTarget.parse(""), Ok(Decimal::ZERO));
        assert_eq!(NumberField::MaxContractsPerSymbol.parse("  "), Ok(Decimal::ZERO));
        assert_eq!(NumberField::ProfitTargetDelay.parse(""), Ok(Decimal::from(15)));
        assert_eq!(NumberField::BeyondStopWait.parse(""), Ok(Decimal::from(60)));
        assert_eq!(NumberField::CleanupDays.parse(""), Ok(Decimal::from(90)));
        assert!(NumberField::SplitPrice.parse("").is_err(), "a price must be filled in");
        assert!(NumberField::BeyondStopPercent.parse("").is_err(), "a percent must be filled in");
        assert!(NumberField::GridFont.parse("").is_err());
    }

    #[test]
    fn values_outside_the_range_not_whole_or_not_numbers_are_refused_with_the_name_of_the_field() {
        assert_eq!(NumberField::GridFont.parse("10"), Ok(d("10")));
        assert_eq!(NumberField::GridFont.parse("24"), Ok(d("24")));
        assert_eq!(NumberField::GridFont.parse("25"), Err("grid font size must be a whole number from 10 to 24".to_string()));
        assert!(NumberField::GridFont.parse("9").is_err());
        assert!(NumberField::CleanupDays.parse("0").is_err());
        assert_eq!(NumberField::CleanupDays.parse("1"), Ok(Decimal::ONE));
        assert!(NumberField::BeyondStopWait.parse("1.5").is_err());
        assert!(NumberField::MaxOrdersPerMinute.parse("-3").is_err());
        assert_eq!(NumberField::HighSlippage.parse("abc"), Err("high slippage (percent) must be a number from 0 up".to_string()));
        assert!(NumberField::VerticalToShortPrice.parse("-0.05").is_err());
        assert_eq!(NumberField::VerticalToShortPrice.parse("0,05"), Ok(d("0.05")));
    }

    #[test]
    fn a_count_is_a_whole_number_that_fits() {
        let mut settings = crate::app::default_settings();
        settings.risk_max_orders_per_minute = "6".to_string();
        assert_eq!(NumberField::MaxOrdersPerMinute.count(&settings), Ok(6));
        settings.risk_max_orders_per_minute = "99999999999".to_string();
        assert!(NumberField::MaxOrdersPerMinute.count(&settings).is_err());
    }

    #[test]
    fn the_problems_name_every_unusable_field_and_nothing_when_all_are_fine() {
        let mut settings = crate::app::default_settings();
        assert_eq!(problems(&settings), Vec::<String>::new(), "the defaults are fine");
        settings.close_beyond_stop_wait_seconds = "ten".to_string();
        settings.tws_port = "0".to_string();
        settings.settings_client_id = "-1".to_string();
        settings.smtp_host = "smtp.example.com".to_string();
        settings.smtp_port = "x".to_string();
        let found = problems(&settings);
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.iter().any(|p| p.starts_with("close beyond stop wait")));
        assert!(found.iter().any(|p| p.contains("SMTP port")));
        settings.smtp_host.clear();
        assert_eq!(problems(&settings).len(), 3, "no SMTP server, so its port does not matter");
    }
}
