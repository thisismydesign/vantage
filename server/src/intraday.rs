use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::Serialize;

use crate::fx::{Converted, Points};
use crate::yahoo::{Chart, Period, iso};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Session,
    Day,
    Week,
}

/// `IntradaySeries` in shared/api.ts.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Intraday {
    pub ticker: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub time_zone: String,
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market_open: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market_close: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extended_open: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extended_close: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regular_periods: Option<Vec<(String, String)>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_periods: Option<Vec<(String, String)>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_close_at: Option<String>,
    pub previous_close: Option<f64>,
    pub previous_close_converted: Converted<Option<f64>>,
    pub interval_minutes: usize,
    pub points: Points,
    pub converted: Converted<Vec<Option<f64>>>,
}

const OUTSIDE_HOURS: TimeDelta = TimeDelta::hours(1);

/// Yahoo's regular hours can end before a closing auction (Seoul, London), so only a listing that trades well beyond
/// them gets `periods`. Otherwise `early` and `late` stretch them over the prints just outside.
#[derive(Default)]
struct RegularHours<'a> {
    periods: Option<&'a [Period]>,
    early: TimeDelta,
    late: TimeDelta,
}

impl<'a> RegularHours<'a> {
    fn of(chart: &'a Chart) -> Self {
        let periods = &chart.regular_periods[..];
        let mut hours = Self::default();
        if periods.is_empty() {
            return hours;
        }
        for (at, _) in &chart.quotes {
            if periods.iter().any(|period| (period.start..period.end).contains(at)) {
                continue;
            }
            let before =
                periods.iter().map(|period| period.start - at).filter(|it| *it > TimeDelta::zero());
            let after =
                periods.iter().map(|period| *at - period.end).filter(|it| *it >= TimeDelta::zero());
            let before = before.min().unwrap_or(TimeDelta::MAX);
            let after = after.min().unwrap_or(TimeDelta::MAX);
            if before.min(after) > OUTSIDE_HOURS {
                return Self { periods: Some(periods), ..Self::default() };
            }
            if before < after {
                hours.early = hours.early.max(before);
            } else {
                hours.late = hours.late.max(after);
            }
        }
        hours
    }

    fn cover(&self, at: DateTime<Utc>) -> bool {
        self.periods
            .is_none_or(|all| all.iter().any(|period| (period.start..period.end).contains(&at)))
    }
}

fn written<'a>(periods: impl Iterator<Item = &'a Period>) -> Vec<(String, String)> {
    periods.map(|period| (iso(period.start), iso(period.end))).collect()
}

pub fn series(ticker: &str, chart: &Chart, span: Span, now: DateTime<Utc>) -> Intraday {
    let mut days: Vec<NaiveDate> = chart.quotes.iter().map(|(at, _)| chart.day(*at)).collect();
    days.dedup();
    let sessions = match span {
        Span::Session => 1,
        Span::Day => 3,
        Span::Week => 5,
    };
    let session = days.last().copied();
    let first = days.get(days.len().saturating_sub(sessions)).copied();
    let hours = RegularHours::of(chart);
    let mut quotes = chart.quotes.iter();
    let previous =
        quotes.rfind(|(at, _)| Some(chart.day(*at)) < session && hours.cover(*at)).copied();
    let mut points = chart.quotes.clone();
    points.retain(|(at, _)| Some(chart.day(*at)) >= first);

    let mut series = Intraday {
        ticker: ticker.into(),
        currency: chart.currency.clone(),
        time_zone: chart.time_zone.name().into(),
        session: session.map(|day| day.to_string()).unwrap_or_default(),
        previous_close_at: previous.map(|(at, _)| iso(at)),
        previous_close: chart.previous_close.or(previous.map(|(_, close)| close)),
        ..Intraday::default()
    };
    if span == Span::Day {
        let start = now - TimeDelta::days(1);
        points.retain(|(at, _)| (start..=now).contains(at));
        series.previous_close = None;
        let open = chart.open_periods.iter().filter(|it| it.end >= start && it.start <= now);
        series.open_periods = Some(written(open));
    }
    if span == Span::Session {
        // Until today's first bar the previous session shows, so Asian listings do not blank out after their midnight. Yahoo's previousClose is then that session's own close.
        if session.is_some_and(|session| session < chart.day(now))
            && let Some((_, close)) = previous
        {
            series.previous_close = Some(close);
        }
        if let Some(regular) = chart.hours.regular
            && Some(chart.day(regular.start)) == session
        {
            let (open, close) = (regular.start - hours.early, regular.end + hours.late);
            series.market_open = Some(iso(open));
            series.market_close = Some(iso(close));
            let extended = hours.periods.is_some();
            let pre = chart.hours.pre.filter(|_| extended).map_or(open, |pre| pre.start);
            let post = chart.hours.post.filter(|_| extended).map_or(close, |post| post.end);
            series.extended_open = (pre < open).then(|| iso(pre));
            series.extended_close = (post > close).then(|| iso(post));
            points.retain(|(at, _)| (pre..=post).contains(at));
        }
    } else if let Some((first, _)) = points.first() {
        let shown = |all: &[Period]| written(all.iter().filter(|period| period.end > *first));
        series.regular_periods = hours.periods.map(shown);
    }
    series.points = points.into_iter().map(|(at, close)| (iso(at), close)).collect();
    series
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: &str) -> DateTime<Utc> {
        time.parse().unwrap()
    }

    fn period((start, end): (&str, &str)) -> Period {
        Period { start: at(start), end: at(end) }
    }

    fn chart(currency: &str, time_zone: &str, quotes: &[(&str, f64)]) -> Chart {
        Chart {
            currency: Some(currency.into()),
            time_zone: time_zone.parse().unwrap(),
            previous_close: None,
            hours: Default::default(),
            open_periods: vec![],
            regular_periods: vec![],
            quotes: quotes.iter().map(|(time, close)| (at(time), *close)).collect(),
        }
    }

    fn new_york(quotes: &[(&str, f64)]) -> Chart {
        chart("USD", "America/New_York", quotes)
    }

    fn on(span: Span, chart: &Chart, now: &str) -> Intraday {
        series("TEST", chart, span, at(now))
    }

    fn closes(series: &Intraday) -> Vec<f64> {
        series.points.iter().map(|(_, close)| *close).collect()
    }

    fn pair(start: &str, end: &str) -> (String, String) {
        (start.into(), end.into())
    }

    /// Six sessions, 8 to 15 October, with bars at `times`.
    fn sessions(times: &[&str]) -> Chart {
        let days = ["08", "09", "12", "13", "14", "15"];
        let mut chart = new_york(&[]);
        for day in days {
            let of_day = |time: &&str| (at(&format!("2026-10-{day}T{time}:00Z")), 100.0);
            chart.quotes.extend(times.iter().map(of_day));
            let (start, end) =
                (format!("2026-10-{day}T13:30:00Z"), format!("2026-10-{day}T20:00:00Z"));
            chart.regular_periods.push(period((&start, &end)));
        }
        chart
    }

    #[test]
    fn selects_the_latest_exchange_local_day_across_utc_midnight() {
        let mut chart = new_york(&[
            ("2026-10-14T20:00:00Z", 100.0),
            ("2026-10-15T23:50:00Z", 105.0),
            ("2026-10-16T00:05:00Z", 106.0),
        ]);
        chart.previous_close = Some(100.0);
        let result = on(Span::Session, &chart, "2026-10-16T00:06:00Z");
        assert_eq!(result.session, "2026-10-15");
        assert_eq!(closes(&result), [105.0, 106.0]);
        assert_eq!(result.previous_close, Some(100.0));
    }

    #[test]
    fn falls_back_to_the_preceding_session_rather_than_the_first_bar() {
        let quotes = [
            ("2026-10-14T15:30:00Z", 100.0),
            ("2026-10-15T08:00:00Z", 95.0),
            ("2026-10-15T09:00:00Z", 96.0),
        ];
        let result =
            on(Span::Session, &chart("EUR", "Europe/Paris", &quotes), "2026-10-15T09:01:00Z");
        assert_eq!(result.previous_close, Some(100.0));
        assert_eq!(closes(&result), [95.0, 96.0]);
    }

    #[test]
    fn no_bars_do_not_make_a_session() {
        let result = on(Span::Session, &chart("USD", "UTC", &[]), "2026-10-15T10:00:00Z");
        assert_eq!((&*result.session, result.previous_close, result.points.len()), ("", None, 0));
    }

    #[test]
    fn a_week_keeps_five_sessions_across_a_weekend_and_their_regular_hours() {
        let regular = on(Span::Week, &sessions(&["14:00", "14:30"]), "2026-10-15T23:00:00Z");
        assert_eq!(regular.points.len(), 10);
        assert_eq!(regular.points[0].0, "2026-10-09T14:00:00.000Z");
        assert_eq!(regular.regular_periods, None);

        let extended =
            on(Span::Week, &sessions(&["09:00", "14:00", "22:00"]), "2026-10-15T23:00:00Z");
        assert_eq!(extended.points.len(), 15);
        let periods = extended.regular_periods.unwrap();
        assert_eq!(periods.len(), 5);
        assert_eq!(periods[0], pair("2026-10-09T13:30:00.000Z", "2026-10-09T20:00:00.000Z"));
    }

    #[test]
    fn a_session_is_the_latest_with_data_and_a_day_crosses_midnight() {
        let chart = new_york(&[
            ("2026-10-14T15:59:00Z", 90.0),
            ("2026-10-14T16:00:00Z", 100.0),
            ("2026-10-15T00:05:00Z", 101.0),
            ("2026-10-15T15:00:00Z", 102.0),
        ]);
        assert_eq!(closes(&on(Span::Session, &chart, "2026-10-15T16:00:00Z")), [102.0]);
        assert_eq!(closes(&on(Span::Day, &chart, "2026-10-15T16:00:00Z")), [100.0, 101.0, 102.0]);
        assert_eq!(closes(&on(Span::Session, &chart, "2026-10-16T16:00:00Z")), [102.0]);
    }

    #[test]
    fn a_session_keeps_the_opening_and_an_early_close_while_data_is_incomplete() {
        let mut chart = new_york(&[("2026-11-27T15:00:00Z", 100.0)]);
        chart.hours.regular = Some(period(("2026-11-27T14:30:00Z", "2026-11-27T18:00:00Z")));
        let result = on(Span::Session, &chart, "2026-11-27T15:01:00Z");
        assert_eq!(result.market_open.as_deref(), Some("2026-11-27T14:30:00.000Z"));
        assert_eq!(result.market_close.as_deref(), Some("2026-11-27T18:00:00.000Z"));
        assert_eq!(result.points.len(), 1);
    }

    #[test]
    fn a_session_says_when_the_previous_close_was() {
        let mut chart =
            new_york(&[("2026-10-09T19:55:00Z", 100.0), ("2026-10-12T13:35:00Z", 101.0)]);
        chart.previous_close = Some(100.5);
        let open = on(Span::Session, &chart, "2026-10-12T14:00:00Z");
        assert_eq!(open.previous_close_at.as_deref(), Some("2026-10-09T19:55:00.000Z"));
        assert_eq!((closes(&open), open.previous_close), (vec![101.0], Some(100.5)));

        let before_the_next = on(Span::Session, &chart, "2026-10-13T12:00:00Z");
        assert_eq!(before_the_next.session, "2026-10-12");
        assert_eq!(closes(&before_the_next), [101.0]);
        assert_eq!(before_the_next.previous_close_at, open.previous_close_at);
        assert_eq!(before_the_next.previous_close, Some(100.0));
    }

    #[test]
    fn a_day_keeps_the_open_periods_that_overlap_it() {
        let mut chart = new_york(&[("2026-10-15T14:00:00Z", 100.0)]);
        chart.open_periods = [
            ("2026-10-13T08:00:00Z", "2026-10-14T00:00:00Z"),
            ("2026-10-14T08:00:00Z", "2026-10-15T00:00:00Z"),
            ("2026-10-15T08:00:00Z", "2026-10-16T00:00:00Z"),
        ]
        .map(period)
        .into();
        let periods = on(Span::Day, &chart, "2026-10-15T20:00:00Z").open_periods.unwrap();
        assert_eq!(
            periods,
            [
                pair("2026-10-14T08:00:00.000Z", "2026-10-15T00:00:00.000Z"),
                pair("2026-10-15T08:00:00.000Z", "2026-10-16T00:00:00.000Z"),
            ]
        );
    }

    #[test]
    fn a_day_carries_the_regular_hours_it_overlaps() {
        let mut chart = new_york(&[
            ("2026-10-15T09:00:00Z", 99.0),
            ("2026-10-15T14:00:00Z", 100.0),
            ("2026-10-15T22:00:00Z", 101.0),
        ]);
        chart.regular_periods = [
            ("2026-10-14T13:30:00Z", "2026-10-14T20:00:00Z"),
            ("2026-10-15T13:30:00Z", "2026-10-15T20:00:00Z"),
        ]
        .map(period)
        .into();
        let periods = on(Span::Day, &chart, "2026-10-15T23:00:00Z").regular_periods.unwrap();
        assert_eq!(periods, [pair("2026-10-15T13:30:00.000Z", "2026-10-15T20:00:00.000Z")]);
    }

    #[test]
    fn a_session_keeps_extended_hours_and_the_previous_close_skips_them() {
        let mut chart = new_york(&[
            ("2026-10-14T19:55:00Z", 100.0),
            ("2026-10-14T23:55:00Z", 98.0),
            ("2026-10-15T08:00:00Z", 99.0),
            ("2026-10-15T14:00:00Z", 101.0),
            ("2026-10-15T22:00:00Z", 103.0),
        ]);
        chart.hours.pre = Some(period(("2026-10-15T08:00:00Z", "2026-10-15T13:30:00Z")));
        chart.hours.regular = Some(period(("2026-10-15T13:30:00Z", "2026-10-15T20:00:00Z")));
        chart.hours.post = Some(period(("2026-10-15T20:00:00Z", "2026-10-16T00:00:00Z")));
        chart.regular_periods = [
            ("2026-10-14T13:30:00Z", "2026-10-14T20:00:00Z"),
            ("2026-10-15T13:30:00Z", "2026-10-15T20:00:00Z"),
        ]
        .map(period)
        .into();
        let result = on(Span::Session, &chart, "2026-10-15T22:01:00Z");
        assert_eq!(closes(&result), [99.0, 101.0, 103.0]);
        assert_eq!(result.extended_open.as_deref(), Some("2026-10-15T08:00:00.000Z"));
        assert_eq!(result.extended_close.as_deref(), Some("2026-10-16T00:00:00.000Z"));
        assert_eq!(result.market_open.as_deref(), Some("2026-10-15T13:30:00.000Z"));
        assert_eq!(result.previous_close_at.as_deref(), Some("2026-10-14T19:55:00.000Z"));
        assert_eq!(result.previous_close, Some(100.0));
    }

    #[test]
    fn a_closing_auction_just_past_the_regular_hours_stays_in_the_session() {
        let quotes = [
            ("2026-10-15T05:55:00Z", 100.0),
            ("2026-10-15T06:30:00Z", 101.0),
            ("2026-10-16T05:55:00Z", 100.0),
            ("2026-10-16T06:30:00Z", 101.0),
        ];
        let mut chart = chart("KRW", "Asia/Seoul", &quotes);
        chart.regular_periods = [
            ("2026-10-15T00:00:00Z", "2026-10-15T06:00:00Z"),
            ("2026-10-16T00:00:00Z", "2026-10-16T06:00:00Z"),
        ]
        .map(period)
        .into();
        chart.hours.pre = Some(period(("2026-10-15T22:30:00Z", "2026-10-16T00:00:00Z")));
        chart.hours.regular = Some(period(("2026-10-16T00:00:00Z", "2026-10-16T06:00:00Z")));
        chart.hours.post = Some(period(("2026-10-16T06:00:00Z", "2026-10-16T09:00:00Z")));
        let session = on(Span::Session, &chart, "2026-10-16T07:00:00Z");
        assert_eq!(session.market_close.as_deref(), Some("2026-10-16T06:30:00.000Z"));
        assert_eq!(session.extended_close, None);
        assert_eq!(session.points.len(), 2);
        assert_eq!(session.previous_close_at.as_deref(), Some("2026-10-15T06:30:00.000Z"));
        let week = on(Span::Week, &chart, "2026-10-16T07:00:00Z");
        assert_eq!(week.regular_periods, None);
    }
}
