//! Which strikes the Quotes page shows for one expiry: a number of strikes around the underlying price, the strikes within a
//! number of standard deviations of the expected move, a hand-picked set, or all of them.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

/// The choice of strikes for one symbol.
#[derive(Clone, Debug, PartialEq)]
pub enum StrikeFilter {
    /// The given number of strikes nearest to the underlying price.
    Nearest(usize),
    /// The strikes within this many standard deviations of the expected move up to expiry.
    StdDevs(f64),
    /// The strikes ticked one by one.
    Picked(Vec<f64>),
    All,
}

impl Default for StrikeFilter {
    fn default() -> Self {
        Self::Nearest(10)
    }
}

/// The counts offered next to "custom".
pub const NEAREST_CHOICES: [usize; 4] = [4, 6, 8, 10];
/// The standard deviations offered next to "custom".
pub const STD_DEV_CHOICES: [f64; 4] = [1.0, 1.5, 2.0, 2.5];

/// Two strikes closer than this are the same strike.
const SAME_STRIKE: f64 = 1e-6;

const MINUTES_PER_YEAR: f64 = 365.0 * 24.0 * 60.0;

/// US equity and index options stop trading at the 16:00 New York close of their expiry day.
const EXPIRY_CLOSE: NaiveTime = match NaiveTime::from_hms_opt(16, 0, 0) {
    Some(time) => time,
    None => panic!("16:00 is a valid time"),
};

fn same_strike(a: f64, b: f64) -> bool {
    (a - b).abs() < SAME_STRIKE
}

/// What the filter can not work out without data that is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// No underlying price yet.
    Price,
    /// No option near the price has an implied volatility from TWS yet (or the expiry has passed).
    ImpliedVol,
}

/// The strikes of `strikes` (ascending, each once) that `filter` shows, ascending. `one_std_dev` is the expected move in points
/// (see `one_std_dev`); `before` are the strikes shown until now.
pub fn shown_strikes(filter: &StrikeFilter, strikes: &[f64], price: Option<f64>, one_std_dev: Option<f64>, before: &[f64]) -> Result<Vec<f64>, Missing> {
    match filter {
        StrikeFilter::All => Ok(strikes.to_vec()),
        StrikeFilter::Picked(picked) => Ok(strikes.iter().copied().filter(|s| picked.iter().any(|p| same_strike(*p, *s))).collect()),
        StrikeFilter::Nearest(count) => {
            let price = price.ok_or(Missing::Price)?;
            let distance = |strike: f64| distance(strike, price, strikes, before);
            let mut nearest = strikes.to_vec();
            nearest.sort_by(|a, b| distance(*a).total_cmp(&distance(*b)).then(a.total_cmp(b)));
            nearest.truncate(*count);
            nearest.sort_by(f64::total_cmp);
            Ok(nearest)
        }
        StrikeFilter::StdDevs(devs) => {
            let price = price.ok_or(Missing::Price)?;
            let reach = devs * one_std_dev.ok_or(Missing::ImpliedVol)?;
            Ok(strikes.iter().copied().filter(|s| distance(*s, price, strikes, before) <= reach).collect())
        }
    }
}

/// How far `strike` is from `price`, in points. A strike that is shown already (`before`) counts as half a strike step nearer (the
/// step to its neighbour on the side of the price): a price or a volatility that moves back and forth a little must not add and drop
/// the line at the edge again and again.
fn distance(strike: f64, price: f64, strikes: &[f64], before: &[f64]) -> f64 {
    let distance = (strike - price).abs();
    if !before.iter().any(|s| same_strike(*s, strike)) {
        return distance;
    }
    let neighbour = if strike > price {
        strikes.iter().copied().filter(|s| *s < strike - SAME_STRIKE).max_by(f64::total_cmp)
    } else {
        strikes.iter().copied().filter(|s| *s > strike + SAME_STRIKE).min_by(f64::total_cmp)
    };
    distance - neighbour.map_or(0.0, |n| (strike - n).abs() / 2.0)
}

/// One standard deviation of the underlying's move until the close of `expiry` (yyyyMMdd), in points:
/// price x implied volatility x square root of the time left in years. `None` once the expiry has closed.
pub fn one_std_dev(price: f64, implied_vol: f64, expiry: &str, now_new_york: NaiveDateTime) -> Option<f64> {
    let close = NaiveDate::parse_from_str(expiry, "%Y%m%d").ok()?.and_time(EXPIRY_CLOSE);
    #[allow(clippy::cast_precision_loss)] // minutes to an expiry are far below 2^52
    let minutes = (close - now_new_york).num_minutes() as f64;
    (minutes > 0.0).then(|| price * implied_vol * (minutes / MINUTES_PER_YEAR).sqrt())
}

/// The implied volatility at the money: the average over the options (`(strike, implied volatility)`) of the strike nearest to
/// `price` among those that have one.
pub fn at_the_money_vol(options: &[(f64, f64)], price: f64) -> Option<f64> {
    let nearest = options.iter().map(|(strike, _)| *strike).min_by(|a, b| (a - price).abs().total_cmp(&(b - price).abs()))?;
    let vols: Vec<f64> = options.iter().filter(|(strike, _)| same_strike(*strike, nearest)).map(|(_, vol)| *vol).collect();
    #[allow(clippy::cast_precision_loss)] // two options per strike at most
    Some(vols.iter().sum::<f64>() / vols.len() as f64)
}

/// The filter after ticking or unticking `strike` in the list: from then on the strikes are picked by hand, starting from those
/// shown before.
pub fn toggle(shown: &[f64], strike: f64) -> StrikeFilter {
    let mut picked: Vec<f64> = shown.to_vec();
    if picked.iter().any(|s| same_strike(*s, strike)) {
        picked.retain(|s| !same_strike(*s, strike));
    } else {
        picked.push(strike);
        picked.sort_by(f64::total_cmp);
    }
    StrikeFilter::Picked(picked)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRIKES: [f64; 7] = [6670.0, 6680.0, 6690.0, 6700.0, 6710.0, 6720.0, 6730.0];

    #[test]
    fn the_nearest_strikes_are_those_closest_to_the_price() {
        assert_eq!(shown_strikes(&StrikeFilter::Nearest(4), &STRIKES, Some(6702.0), None, &[]), Ok(vec![6690.0, 6700.0, 6710.0, 6720.0]));
        assert_eq!(shown_strikes(&StrikeFilter::Nearest(20), &STRIKES, Some(6702.0), None, &[]).map(|s| s.len()), Ok(7), "no more than there are");
        assert_eq!(shown_strikes(&StrikeFilter::Nearest(4), &STRIKES, None, None, &[]), Err(Missing::Price));
    }

    #[test]
    fn standard_deviations_keep_the_strikes_within_the_expected_move() {
        assert_eq!(shown_strikes(&StrikeFilter::StdDevs(1.5), &STRIKES, Some(6700.0), Some(10.0), &[]), Ok(vec![6690.0, 6700.0, 6710.0]));
        assert_eq!(shown_strikes(&StrikeFilter::StdDevs(1.0), &STRIKES, Some(6700.0), None, &[]), Err(Missing::ImpliedVol));
    }

    /// Strikes five points apart.
    const FIVES: [f64; 6] = [6690.0, 6695.0, 6700.0, 6705.0, 6710.0, 6715.0];

    #[test]
    fn a_strike_shown_already_stays_until_it_is_half_a_step_beyond_the_edge() {
        // 2.5 x 1.6 = 4 points around the price.
        let filter = StrikeFilter::StdDevs(2.5);
        let shown = shown_strikes(&filter, &FIVES, Some(6700.5), Some(1.6), &[]).unwrap();
        assert_eq!(shown, [6700.0], "6705 is 4.5 away");
        let shown = shown_strikes(&filter, &FIVES, Some(6701.5), Some(1.6), &shown).unwrap();
        assert_eq!(shown, [6700.0, 6705.0], "6705 comes in at 3.5");
        let shown = shown_strikes(&filter, &FIVES, Some(6700.5), Some(1.6), &shown).unwrap();
        assert_eq!(shown, [6700.0, 6705.0], "4.5 away again, but less than half a step beyond the edge: it stays");
        assert_eq!(shown_strikes(&filter, &FIVES, Some(6698.0), Some(1.6), &shown).unwrap(), [6695.0, 6700.0], "7 away: dropped");
    }

    #[test]
    fn the_nearest_strikes_do_not_swap_while_the_price_sways_around_the_middle() {
        let filter = StrikeFilter::Nearest(2);
        let shown = shown_strikes(&filter, &FIVES, Some(6703.0), None, &[]).unwrap();
        assert_eq!(shown, [6700.0, 6705.0]);
        // 6710 is nearer than 6700 from 6705 on, but 6700 is shown: it is swapped only half a step later.
        assert_eq!(shown_strikes(&filter, &FIVES, Some(6706.0), None, &shown).unwrap(), [6700.0, 6705.0]);
        assert_eq!(shown_strikes(&filter, &FIVES, Some(6708.0), None, &shown).unwrap(), [6705.0, 6710.0]);
    }

    #[test]
    fn all_and_picked_strikes_need_no_price() {
        assert_eq!(shown_strikes(&StrikeFilter::All, &STRIKES, None, None, &[]).map(|s| s.len()), Ok(7));
        assert_eq!(shown_strikes(&StrikeFilter::Picked(vec![6730.0, 6670.0, 9999.0]), &STRIKES, None, None, &[]), Ok(vec![6670.0, 6730.0]));
    }

    #[test]
    fn one_standard_deviation_shrinks_with_the_time_left() {
        // The expiry is worked out from the moment of the test: 365 days after the close of a day, and that day itself.
        let close = NaiveDate::from_ymd_opt(2026, 3, 2).and_then(|day| day.and_hms_opt(16, 0, 0)).unwrap();
        let expiry = |days: i64| (close.date() + chrono::Duration::days(days)).format("%Y%m%d").to_string();
        // A year before the close: price x volatility.
        let year = one_std_dev(100.0, 0.2, &expiry(365), close).unwrap();
        assert!((year - 20.0).abs() < 1e-9, "{year}");
        // A quarter of a year: half of it.
        let quarter = one_std_dev(100.0, 0.2, &expiry(0), close - chrono::Duration::minutes(131_400)).unwrap();
        assert!((quarter - 10.0).abs() < 1e-9, "{quarter}");
        assert_eq!(one_std_dev(100.0, 0.2, &expiry(0), close), None, "closed");
        assert_eq!(one_std_dev(100.0, 0.2, "garbage", close), None);
    }

    #[test]
    fn the_at_the_money_volatility_averages_the_nearest_strike() {
        let options = [(6690.0, 0.30), (6700.0, 0.20), (6700.0, 0.10), (6720.0, 0.50)];
        let vol = at_the_money_vol(&options, 6703.0).unwrap();
        assert!((vol - 0.15).abs() < 1e-12, "{vol}");
        assert_eq!(at_the_money_vol(&[], 6703.0), None);
    }

    #[test]
    fn ticking_a_strike_switches_to_picked_strikes_from_those_shown() {
        assert_eq!(toggle(&[6690.0, 6700.0], 6710.0), StrikeFilter::Picked(vec![6690.0, 6700.0, 6710.0]));
        assert_eq!(toggle(&[6690.0, 6700.0], 6690.0), StrikeFilter::Picked(vec![6700.0]));
    }
}
