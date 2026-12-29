use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, TimeDelta, Utc};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use umber::{Caller, Context, sqlx};

use crate::App;
use crate::fx::{BASES, Converted, Points, RateBook, convert, convert_points};
use crate::history::{Bars, RANGES, cut, thin};
use crate::intraday::{self, Intraday, Span};
use crate::list::List;
use crate::yahoo::{Yahoo, iso};

/// Yahoo requests in flight; a history fetch is three of them.
const CONCURRENCY: usize = 6;

/// Enough for the longest horizon on each bar size.
const HOURLY_DAYS: i64 = 100;
const DAILY_DAYS: i64 = 400;
const WEEKLY_DAYS: i64 = 1898;

/// `ChartRange` in shared/api.ts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Intraday(Span),
    History,
}

/// Sized so a regular session lands near the target point count; 24/7 markets thin further.
struct Source {
    minutes: usize,
    interval: &'static str,
    lookback: TimeDelta,
}

impl From<Span> for Source {
    fn from(span: Span) -> Self {
        let (minutes, interval, days) = match span {
            Span::Session => (5, "5m", 5),
            Span::Day => (15, "15m", 3),
            // Five sessions can take two weeks.
            Span::Week => (30, "30m", 14),
        };
        Self { minutes, interval, lookback: TimeDelta::days(days) }
    }
}

impl Range {
    pub fn named(name: &str) -> Option<Self> {
        let all = [Span::Session, Span::Day, Span::Week].map(Self::Intraday);
        all.into_iter().chain([Self::History]).find(|range| range.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Intraday(Span::Session) => "1d",
            Self::Intraday(Span::Day) => "24h",
            Self::Intraday(Span::Week) => "1w",
            Self::History => "history",
        }
    }

    fn ttl(self) -> TimeDelta {
        match self {
            Self::Intraday(_) => TimeDelta::minutes(1),
            Self::History => TimeDelta::hours(6),
        }
    }
}

/// `VantageHistory` in shared/api.ts, before its conversion.
struct History {
    symbol: String,
    currency: Option<String>,
    ranges: Vec<(&'static str, Bars, Points)>,
}

enum Series {
    Intraday(Box<Intraday>),
    History(History),
}

/// USD→currency; of an intraday range the first, of history the others.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Rates {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    intraday: Points,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    daily: Points,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    weekly: Points,
}

struct Cached {
    fetched_at: DateTime<Utc>,
    data: Value,
}

async fn history(yahoo: &Yahoo, symbol: &str, now: DateTime<Utc>) -> anyhow::Result<History> {
    let fetch = async |days, interval, bars| {
        let chart = yahoo.chart(symbol, now - TimeDelta::days(days), interval, false).await?;
        let points = if bars == Bars::Hourly { chart.by_time() } else { chart.by_day() };
        anyhow::Ok((points, chart.currency))
    };
    // All or nothing: Yahoo has every bar size of a listing, so one that fails is there again soon, and until then an older history says more than a gap.
    let (daily, weekly, hourly) = tokio::try_join!(
        fetch(DAILY_DAYS, "1d", Bars::Daily),
        fetch(WEEKLY_DAYS, "1wk", Bars::Weekly),
        fetch(HOURLY_DAYS, "1h", Bars::Hourly),
    )?;
    if [&daily, &weekly, &hourly].iter().all(|(points, _)| points.is_empty()) {
        anyhow::bail!("No history returned");
    }
    let ranges = RANGES.map(|(name, bars, months)| {
        let (points, _) = match bars {
            Bars::Hourly => &hourly,
            Bars::Daily => &daily,
            Bars::Weekly => &weekly,
        };
        (name, bars, cut(points, bars, months, now))
    });
    let currency = daily.1.or(weekly.1).or(hourly.1);
    Ok(History { symbol: symbol.into(), currency, ranges: ranges.into() })
}

async fn intraday(
    yahoo: &Yahoo,
    symbol: &str,
    span: Span,
    now: DateTime<Utc>,
) -> anyhow::Result<Intraday> {
    let source = Source::from(span);
    let chart = yahoo.chart(symbol, now - source.lookback, source.interval, true).await?;
    let mut series = intraday::series(symbol, &chart, span, Utc::now());
    let (points, step) = thin(&series.points);
    series.points = points;
    series.interval_minutes = source.minutes * step;
    Ok(series)
}

impl Rates {
    async fn fetch(
        yahoo: &Yahoo,
        currency: &str,
        range: Range,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Self> {
        // Yahoo quotes `XXX=X` as USD→XXX.
        let symbol = format!("{currency}=X");
        let chart = |back, interval| yahoo.chart(&symbol, now - back, interval, false);
        if let Range::Intraday(span) = range {
            let source = Source::from(span);
            let chart = chart(source.lookback, source.interval).await?;
            return Ok(Self { intraday: chart.by_time(), ..Self::default() });
        }
        let (daily, weekly) = tokio::try_join!(
            chart(TimeDelta::days(DAILY_DAYS), "1d"),
            chart(TimeDelta::days(WEEKLY_DAYS), "1wk"),
        )?;
        Ok(Self { daily: daily.by_day(), weekly: weekly.by_day(), ..Self::default() })
    }
}

impl Series {
    fn currency(&self) -> &str {
        match self {
            // Nameless, so nothing converts it.
            Self::Intraday(series) => series.currency.as_deref().unwrap_or_default(),
            Self::History(history) => history.currency.as_deref().unwrap_or("USD"),
        }
    }

    fn converted(self, rates: &HashMap<String, Rates>) -> anyhow::Result<Value> {
        let native = self.currency().to_owned();
        let book = |pick: fn(&Rates) -> &Points| -> RateBook {
            rates.iter().map(|(currency, rates)| (currency.as_str(), &pick(rates)[..])).collect()
        };
        match self {
            Self::Intraday(mut series) => {
                let rates = book(|rates| &rates.intraday);
                let first = series.points.first().map(|(at, _)| at);
                let at = series.previous_close_at.as_ref().or(first).map_or("", String::as_str);
                let close = |base| convert(series.previous_close?, &native, base, at, &rates);
                series.previous_close_converted =
                    Converted::from(BASES.map(|base| (base, close(base))));
                series.converted = convert_points(&series.points, &native, &rates);
                Ok(serde_json::to_value(series)?)
            }
            Self::History(History { symbol, currency, ranges }) => {
                // Hourly bars convert at their day's rate: a date key sorts before that day's times, so the daily rates serve them.
                let (daily, weekly) = (book(|rates| &rates.daily), book(|rates| &rates.weekly));
                let range = |(name, bars, points): (&str, Bars, Points)| {
                    let rates = if bars == Bars::Weekly { &weekly } else { &daily };
                    let converted = convert_points(&points, &native, rates);
                    (name.to_owned(), json!({ "points": points, "converted": converted }))
                };
                let ranges: Map<_, _> = ranges.into_iter().map(range).collect();
                Ok(json!({ "symbol": symbol, "currency": currency, "ranges": ranges }))
            }
        }
    }
}

const FX: &str = "fx:";

/// How long a history without its exchange rates is kept.
const UNCONVERTED_TTL: TimeDelta = TimeDelta::minutes(5);

impl Cached {
    fn is_current(&self, symbol: &str, range: Range, now: DateTime<Utc>) -> bool {
        let ttl = if self.is_converted() { range.ttl() } else { range.ttl().min(UNCONVERTED_TTL) };
        now - self.fetched_at <= ttl && (range != Range::History || self.is_whole(symbol, now))
    }

    /// Whether the ranges of a history had exchange rates.
    fn is_converted(&self) -> bool {
        let mut ranges = self.data["ranges"].as_object().into_iter().flat_map(Map::values);
        ranges.all(|range| {
            let first = |base| &range["converted"][base][0];
            range["points"][0].is_null() || !BASES.into_iter().any(|base| first(base).is_null())
        })
    }

    /// Rows written by older builds may have another shape or a shorter span.
    fn is_whole(&self, symbol: &str, now: DateTime<Utc>) -> bool {
        if !symbol.starts_with(FX) {
            return self.data["ranges"].is_object();
        }
        let first = (now - TimeDelta::days(380)).date_naive().to_string();
        self.data["daily"][0][0].as_str().is_some_and(|day| day < &*first)
    }
}

async fn cached(
    context: &Context,
    range: Range,
    symbols: &[&str],
) -> sqlx::Result<HashMap<String, Cached>> {
    let mut tx = context.begin(&Caller::service()).await?;
    let rows: Vec<(String, DateTime<Utc>, Value)> = sqlx::query_as(
        "select symbol, fetched_at, data from public.chart_cache
         where range = $1 and (symbol = any($2) or starts_with(symbol, $3))",
    )
    .bind(range.name())
    .bind(symbols)
    .bind(FX)
    .fetch_all(&mut *tx)
    .await?;
    let row = |(symbol, fetched_at, data)| (symbol, Cached { fetched_at, data });
    Ok(rows.into_iter().map(row).collect())
}

async fn keep(
    context: &Context,
    range: Range,
    now: DateTime<Utc>,
    (symbols, data): (Vec<String>, Vec<Value>),
) -> sqlx::Result<()> {
    let mut tx = context.begin(&Caller::service()).await?;
    sqlx::query(
        "insert into public.chart_cache (symbol, range, fetched_at, data)
         select symbol, $1, $2, data from unnest($3::text[], $4::jsonb[]) as fresh (symbol, data)
         on conflict (symbol, range)
         do update set fetched_at = excluded.fetched_at, data = excluded.data",
    )
    .bind(range.name())
    .bind(now)
    .bind(symbols)
    .bind(data)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// `ChartsResponse` in shared/api.ts.
pub async fn prices(app: &App, range: Range, list: &List) -> anyhow::Result<Value> {
    let App { context, yahoo } = app;
    let symbols = list.items.iter().filter_map(|item| item.quote_symbol.as_deref());
    let symbols: Vec<&str> =
        symbols.filter(|it| !it.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
    let mut cache = cached(context, range, &symbols).await?;
    let now = Utc::now();
    let is_stale = |cache: &HashMap<String, Cached>, symbol: &str| {
        !cache.get(symbol).is_some_and(|hit| hit.is_current(symbol, range, now))
    };

    let stale = symbols.into_iter().filter(|symbol| is_stale(&cache, symbol));
    let stale: Vec<String> = stale.map(str::to_owned).collect();
    let fetch = async |symbol: String| {
        let series = match range {
            Range::Intraday(span) => {
                intraday(yahoo, &symbol, span, now).await.map(|it| Series::Intraday(Box::new(it)))
            }
            Range::History => history(yahoo, &symbol, now).await.map(Series::History),
        };
        (symbol, series)
    };
    let at_once = if range == Range::History { CONCURRENCY / 3 } else { CONCURRENCY };
    let fetched: Vec<_> = stream::iter(stale).map(fetch).buffered(at_once).collect().await;

    let mut errors = BTreeMap::new();
    let mut fresh = vec![];
    for (symbol, series) in fetched {
        match series {
            Ok(series) => fresh.push((symbol, series)),
            Err(error) => _ = errors.insert(symbol, error.to_string()),
        }
    }

    let mut updates = vec![];
    if !fresh.is_empty() {
        let currencies = fresh.iter().map(|(_, series)| series.currency()).chain(BASES);
        let currencies: BTreeSet<_> = currencies.filter(|it| !matches!(*it, "" | "USD")).collect();
        let mut rates = HashMap::new();
        let stale = currencies.iter().filter(|it| is_stale(&cache, &format!("{FX}{it}")));
        let stale: Vec<String> = stale.map(|it| it.to_string()).collect();
        let fetch = async |it: String| {
            let fetched = Rates::fetch(yahoo, &it, range, now).await;
            (it, fetched)
        };
        let fetched: Vec<_> =
            stream::iter(stale).map(fetch).buffered(CONCURRENCY / 2).collect().await;
        for (currency, fetched) in fetched {
            let symbol = format!("{FX}{currency}");
            match fetched {
                Ok(fetched) => {
                    updates.push((symbol, serde_json::to_value(&fetched)?));
                    rates.insert(currency, fetched);
                }
                Err(error) => _ = errors.insert(symbol, error.to_string()),
            }
        }
        for currency in currencies {
            if !rates.contains_key(currency)
                && let Some(hit) = cache.get(&format!("{FX}{currency}"))
            {
                rates.insert(currency.into(), Rates::deserialize(&hit.data).unwrap_or_default());
            }
        }
        for (symbol, series) in fresh {
            let data = series.converted(&rates)?;
            updates.push((symbol, data));
        }
        if let Err(error) = keep(context, range, now, updates.iter().cloned().unzip()).await {
            tracing::error!(%error, "prices are not cached");
        }
    }
    let update = |(symbol, data)| (symbol, Cached { fetched_at: now, data });
    cache.extend(updates.into_iter().map(update));

    let (mut series, mut fetched_at, mut failed) = (Map::new(), Map::new(), Map::new());
    for item in &list.items {
        let Some(symbol) = &item.quote_symbol else { continue };
        if let Some(hit) = cache.get(symbol) {
            series.insert(item.ticker.clone(), hit.data.clone());
            fetched_at.insert(item.ticker.clone(), iso(hit.fetched_at).into());
        }
        if let Some(error) = errors.get(symbol) {
            failed.insert(item.ticker.clone(), error.as_str().into());
        }
    }
    let of_rates = errors.into_iter().filter(|(symbol, _)| symbol.starts_with(FX));
    failed.extend(of_rates.map(|(symbol, error)| (symbol, error.into())));
    let theme = |(id, label): &(String, String)| json!({ "id": id, "label": label });
    let items = list.items.iter().map(|item| {
        json!({
            "ticker": item.ticker, "name": item.name, "quoteSymbol": item.quote_symbol,
            "currency": item.currency, "themes": item.themes, "aliases": item.aliases,
        })
    });
    Ok(json!({
        "asOf": iso(now),
        "range": range.name(),
        "ttlMs": range.ttl().num_milliseconds(),
        "themes": list.themes.iter().map(theme).collect::<Vec<_>>(),
        "items": items.collect::<Vec<_>>(),
        "series": series,
        "fetchedAt": fetched_at,
        "errors": failed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path, Query};
    use axum::http::StatusCode;
    use axum::{Json, Router, routing::get};

    const BAR: DateTime<Utc> = DateTime::from_timestamp(1_792_076_400, 0).unwrap();

    /// Has a listing of one bar, but not in bars of the size `broken`.
    async fn yahoo_without(broken: &'static str) -> Yahoo {
        let chart = async move |Path(_): Path<String>,
                                Query(asked): Query<HashMap<String, String>>| {
            if asked["interval"] == broken {
                return Err(StatusCode::BAD_GATEWAY);
            }
            Ok(Json(json!({ "chart": { "result": [{
                "meta": { "currency": "USD", "exchangeTimezoneName": "America/New_York" },
                "timestamp": [BAR.timestamp()],
                "indicators": { "quote": [{ "close": [100.0] }] },
            }] } })))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new().route("/v8/finance/chart/{symbol}", get(chart));
        tokio::spawn(async { axum::serve(listener, router).await });
        crate::install_tls();
        Yahoo::new(&format!("http://{address}")).unwrap()
    }

    #[tokio::test]
    async fn a_history_that_lacks_a_bar_size_is_an_error_rather_than_a_gap() {
        let now = BAR + TimeDelta::days(1);
        let whole = history(&yahoo_without("none").await, "NVDA", now).await.unwrap();
        assert!(whole.ranges.iter().all(|(_, _, points)| points.len() == 1));
        for broken in ["1h", "1d", "1wk"] {
            let error = history(&yahoo_without(broken).await, "NVDA", now).await.err();
            assert_eq!(error.unwrap().to_string(), "Yahoo responded 502", "{broken}");
        }
    }

    #[test]
    fn a_history_without_its_exchange_rates_is_soon_fetched_again() {
        let now = Utc::now();
        let is_current = |minutes, points: Value, eur: Value| {
            let year = json!({ "points": points, "converted": { "EUR": eur, "USD": [100.0] } });
            let data = json!({ "ranges": { "1y": year } });
            let row = Cached { fetched_at: now - TimeDelta::minutes(minutes), data };
            row.is_current("NVDA", Range::History, now)
        };
        let points = json!([["2026-10-15", 100.0]]);
        assert!(is_current(300, points.clone(), json!([90.0])));
        assert!(is_current(4, points.clone(), json!([null])));
        assert!(!is_current(6, points, json!([null])));
        assert!(is_current(300, json!([]), json!([])));
    }
}
