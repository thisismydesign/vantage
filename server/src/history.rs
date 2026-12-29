use chrono::{DateTime, Datelike, Months, NaiveDate, NaiveTime, TimeDelta, Utc};

use crate::fx::Points;

const TARGET_POINTS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bars {
    Hourly,
    Daily,
    Weekly,
}

/// Mirrors `RANGE_SOURCE` in shared/ranges.ts: the server cuts each range and the app labels it.
/// 0 months is the year to date.
pub const RANGES: [(&str, Bars, u32); 6] = [
    ("1m", Bars::Hourly, 1),
    ("3m", Bars::Hourly, 3),
    ("6m", Bars::Daily, 6),
    ("ytd", Bars::Daily, 0),
    ("1y", Bars::Daily, 12),
    ("5y", Bars::Weekly, 60),
];

fn window_start(months: u32, now: DateTime<Utc>) -> DateTime<Utc> {
    if months > 0 {
        return now - Months::new(months);
    }
    let new_year = NaiveDate::from_ymd_opt(now.year(), 1, 1).expect("every year has one");
    new_year.and_time(NaiveTime::MIN).and_utc()
}

/// Daily bars are dated their day and close at its end; weekly bars are dated their Monday and close on Friday.
fn close_time(key: &str, bars: Bars) -> Option<DateTime<Utc>> {
    let days = match bars {
        Bars::Hourly => return key.parse().ok(),
        Bars::Daily => 1,
        Bars::Weekly => 5,
    };
    let day: NaiveDate = key.parse().ok()?;
    Some(day.and_time(NaiveTime::MIN).and_utc() + TimeDelta::days(days))
}

/// Anchored on the last point so the latest bar survives. Also how many points became one.
pub fn thin<T: Clone>(points: &[T]) -> (Vec<T>, usize) {
    let step = (points.len() / TARGET_POINTS).max(1);
    let kept = |i: usize| i == 0 || (points.len() - 1 - i).is_multiple_of(step);
    let thinned = points.iter().enumerate().filter(|(i, _)| kept(*i));
    (thinned.map(|(_, point)| point.clone()).collect(), step)
}

/// Starts one close before the window so the change spans it and the line enters from the left edge.
pub fn cut(points: &Points, bars: Bars, months: u32, now: DateTime<Utc>) -> Points {
    let start = window_start(months, now);
    match points.iter().position(|(key, _)| close_time(key, bars) > Some(start)) {
        Some(first) => thin(&points[first.saturating_sub(1)..]).0,
        None => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: &str) -> DateTime<Utc> {
        time.parse().unwrap()
    }

    fn start(months: u32, now: &str) -> String {
        window_start(months, at(now)).date_naive().to_string()
    }

    #[test]
    fn thinning_keeps_both_ends_and_lands_between_the_target_and_twice_it() {
        for n in [10, 49, 50, 78, 147, 441, 720, 2200] {
            let (points, _) = thin(&(0..n).collect::<Vec<_>>());
            assert_eq!((points[0], points[points.len() - 1]), (0, n - 1));
            let expected = if n >= 50 { 50..100 } else { n..n + 1 };
            assert!(expected.contains(&points.len()), "{n} -> {}", points.len());
        }
        assert!(thin::<u8>(&[]).0.is_empty());
    }

    #[test]
    fn the_window_counts_calendar_months_back() {
        assert_eq!(start(1, "2026-10-16T12:00:00Z"), "2026-09-16");
        assert_eq!(start(12, "2026-10-16T12:00:00Z"), "2025-10-16");
        assert_eq!(start(60, "2026-10-16T12:00:00Z"), "2021-10-16");
        assert_eq!(start(0, "2026-10-16T12:00:00Z"), "2026-01-01");
    }

    #[test]
    fn the_window_clamps_to_the_last_day_of_the_month() {
        assert_eq!(start(1, "2026-03-31T12:00:00Z"), "2026-02-28");
        assert_eq!(start(12, "2024-02-29T12:00:00Z"), "2023-02-28");
    }

    #[test]
    fn a_daily_close_is_at_the_end_of_its_day_and_a_weekly_one_on_friday() {
        let close = |key, bars| close_time(key, bars).unwrap();
        assert_eq!(close("2026-10-15", Bars::Daily), at("2026-10-16T00:00:00Z"));
        assert_eq!(close("2026-10-12", Bars::Weekly), at("2026-10-17T00:00:00Z"));
        assert_eq!(close("2026-10-15T13:30:00.000Z", Bars::Hourly), at("2026-10-15T13:30:00Z"));
    }

    #[test]
    fn a_cut_leads_with_the_close_before_the_window() {
        let now = at("2026-10-16T12:00:00Z");
        let day = |i: i32| (now - TimeDelta::days(399 - i64::from(i))).date_naive().to_string();
        let daily: Points = (0..400).map(|i| (day(i), f64::from(i))).collect();
        let points = cut(&daily, Bars::Daily, 6, now);
        let start = window_start(6, now);
        assert!(close_time(&points[0].0, Bars::Daily).unwrap() < start);
        assert!(close_time(&points[1].0, Bars::Daily).unwrap() >= start);
        assert_eq!(points.last().unwrap().1, 399.0);
        assert!((50..100).contains(&points.len()));
    }

    #[test]
    fn the_year_to_date_starts_from_the_last_close_of_the_old_year() {
        let keys = ["2025-12-30", "2025-12-31", "2026-01-02", "2026-01-05"];
        let daily: Points = keys.map(|key| (key.into(), 1.0)).into();
        let points = cut(&daily, Bars::Daily, 0, at("2026-01-16T12:00:00Z"));
        assert_eq!(points, daily[1..]);
    }

    #[test]
    fn a_listing_without_bars_inside_the_window_has_no_points() {
        let old: Points = vec![("2024-01-02".into(), 1.0), ("2024-01-03".into(), 2.0)];
        assert_eq!(cut(&old, Bars::Daily, 1, at("2026-10-16T12:00:00Z")), []);
    }
}
