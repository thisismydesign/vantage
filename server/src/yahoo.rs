use std::time::Duration;

use anyhow::{Context, bail};
use chrono::serde::ts_seconds;
use chrono::{DateTime, SecondsFormat, Utc};
use chrono_tz::Tz;
use reqwest::{Client, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::fx::Points;

pub const API: &str = "https://query2.finance.yahoo.com";

#[derive(Clone)]
pub struct Yahoo {
    client: Client,
    api: Url,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Period {
    #[serde(with = "ts_seconds")]
    pub start: DateTime<Utc>,
    #[serde(with = "ts_seconds")]
    pub end: DateTime<Utc>,
}

/// The day Yahoo considers current.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct Hours {
    pub pre: Option<Period>,
    pub regular: Option<Period>,
    pub post: Option<Period>,
}

#[derive(Clone, Debug)]
pub struct Chart {
    pub currency: Option<String>,
    pub time_zone: Tz,
    pub previous_close: Option<f64>,
    pub hours: Hours,
    /// Merged where they touch.
    pub open_periods: Vec<Period>,
    /// Regular hours only, so a previous close skips after-hours bars.
    pub regular_periods: Vec<Period>,
    /// Closes, by time.
    pub quotes: Vec<(DateTime<Utc>, f64)>,
}

#[derive(Debug, Deserialize)]
pub struct Listing {
    #[serde(default)]
    pub symbol: String,
    #[serde(rename = "longname")]
    long_name: Option<String>,
    #[serde(rename = "shortname")]
    short_name: Option<String>,
    #[serde(rename = "exchDisp")]
    exchange_name: Option<String>,
    exchange: Option<String>,
    #[serde(default, rename = "quoteType")]
    pub kind: String,
}

impl Listing {
    pub fn name(&self) -> &str {
        self.long_name.as_ref().or(self.short_name.as_ref()).unwrap_or(&self.symbol)
    }

    pub fn exchange(&self) -> &str {
        self.exchange_name.as_ref().or(self.exchange.as_ref()).map_or("", String::as_str)
    }
}

impl Yahoo {
    pub fn new(api: &str) -> anyhow::Result<Self> {
        let client = Client::builder()
            .user_agent("Mozilla/5.0 (compatible; vantage)")
            .timeout(Duration::from_secs(15));
        Ok(Self { client: client.build()?, api: api.parse()? })
    }

    pub async fn chart(
        &self,
        symbol: &str,
        from: DateTime<Utc>,
        interval: &str,
        extended_hours: bool,
    ) -> anyhow::Result<Chart> {
        let mut url = self.api.clone();
        url.path_segments_mut()
            .expect("a web address has a path")
            .extend(["v8", "finance", "chart", symbol]);
        url.query_pairs_mut()
            .append_pair("period1", &from.timestamp().to_string())
            .append_pair("period2", &Utc::now().timestamp().to_string())
            .append_pair("interval", interval)
            .append_pair("includePrePost", &extended_hours.to_string());
        self.get::<ChartAnswer>(url).await?.try_into()
    }

    pub async fn search(&self, query: &str, count: u8) -> anyhow::Result<Vec<Listing>> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(default)]
            quotes: Vec<Listing>,
        }
        let url = Url::parse_with_params(
            self.api.join("/v1/finance/search")?.as_str(),
            [
                ("q", query),
                ("quotesCount", &count.to_string()),
                ("newsCount", "0"),
                ("listsCount", "0"),
            ],
        )?;
        let mut listings = self.get::<Answer>(url).await?.quotes;
        listings.retain(|listing| !listing.symbol.is_empty());
        Ok(listings)
    }

    async fn get<T: DeserializeOwned>(&self, url: Url) -> anyhow::Result<T> {
        let answer = self.client.get(url).send().await.context("Yahoo did not answer")?;
        if !answer.status().is_success() {
            bail!("Yahoo responded {}", answer.status().as_u16());
        }
        answer.json().await.context("Yahoo's answer could not be read")
    }
}

impl Chart {
    pub fn day(&self, at: DateTime<Utc>) -> chrono::NaiveDate {
        at.with_timezone(&self.time_zone).date_naive()
    }

    pub fn by_time(&self) -> Points {
        self.quotes.iter().map(|(at, close)| (iso(*at), *close)).collect()
    }

    pub fn by_day(&self) -> Points {
        self.quotes.iter().map(|(at, close)| (self.day(*at).to_string(), *close)).collect()
    }
}

/// As JavaScript writes it, since the app compares times as strings.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Deserialize)]
struct ChartAnswer {
    chart: Outcome,
}

#[derive(Deserialize)]
struct Outcome {
    result: Option<Vec<ChartResult>>,
    error: Option<Complaint>,
}

#[derive(Deserialize)]
struct Complaint {
    description: Option<String>,
}

#[derive(Deserialize)]
struct ChartResult {
    meta: Meta,
    #[serde(default)]
    timestamp: Vec<i64>,
    #[serde(default)]
    indicators: Indicators,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    currency: Option<String>,
    exchange_timezone_name: Tz,
    previous_close: Option<f64>,
    current_trading_period: Option<Hours>,
    trading_periods: Option<TradingPeriods>,
}

/// Per day: pre-market, regular and after-hours, or just the regular ones.
#[derive(Deserialize)]
#[serde(untagged)]
enum TradingPeriods {
    Regular(Vec<Vec<Period>>),
    Extended {
        #[serde(default)]
        pre: Vec<Vec<Period>>,
        #[serde(default)]
        regular: Vec<Vec<Period>>,
        #[serde(default)]
        post: Vec<Vec<Period>>,
    },
}

#[derive(Default, Deserialize)]
struct Indicators {
    #[serde(default)]
    quote: Vec<Quote>,
}

#[derive(Deserialize)]
struct Quote {
    #[serde(default)]
    close: Vec<Option<f64>>,
}

impl TryFrom<ChartAnswer> for Chart {
    type Error = anyhow::Error;

    fn try_from(ChartAnswer { chart }: ChartAnswer) -> anyhow::Result<Self> {
        let Some(result) = chart.result.into_iter().flatten().next() else {
            let reason = chart.error.and_then(|error| error.description);
            bail!(reason.unwrap_or("No chart data".into()));
        };
        let meta = result.meta;
        // London quotes arrive in pence.
        let (currency, unit) = match meta.currency.as_deref() {
            Some("GBp") => (Some("GBP".into()), 100.0),
            _ => (meta.currency, 1.0),
        };
        let (open, regular) = match meta.trading_periods {
            Some(TradingPeriods::Regular(regular)) => (regular.clone(), regular),
            Some(TradingPeriods::Extended { pre, regular, post }) => {
                ([pre, regular.clone(), post].concat(), regular)
            }
            None => (vec![], vec![]),
        };
        let closes = result.indicators.quote.into_iter().next().map_or(vec![], |quote| quote.close);
        let mut quotes: Vec<_> = result
            .timestamp
            .into_iter()
            .zip(closes)
            .filter_map(|(at, close)| Some((DateTime::from_timestamp(at, 0)?, close? / unit)))
            .collect();
        quotes.sort_by_key(|(at, _)| *at);
        Ok(Self {
            currency,
            time_zone: meta.exchange_timezone_name,
            previous_close: meta.previous_close.map(|close| close / unit),
            hours: meta.current_trading_period.unwrap_or_default(),
            open_periods: merge_touching(open.concat()),
            regular_periods: merge_touching(regular.concat()),
            quotes,
        })
    }
}

fn merge_touching(mut periods: Vec<Period>) -> Vec<Period> {
    periods.retain(|period| period.end > period.start);
    periods.sort_by_key(|period| period.start);
    periods.dedup_by(|next, last| {
        let touch = last.end >= next.start;
        if touch {
            last.end = last.end.max(next.end);
        }
        touch
    });
    periods
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(answer: Value) -> anyhow::Result<Chart> {
        serde_json::from_value::<ChartAnswer>(answer)?.try_into()
    }

    fn answer(meta: Value) -> Value {
        json!({ "chart": { "error": null, "result": [{
            "meta": meta,
            "timestamp": [1200, 300, 600],
            "indicators": { "quote": [{ "close": [250.0, null, 200.0] }] },
        }] } })
    }

    fn times(periods: &[Period]) -> Vec<(i64, i64)> {
        periods.iter().map(|it| (it.start.timestamp(), it.end.timestamp())).collect()
    }

    #[test]
    fn pence_become_pounds_and_bars_without_a_close_go() {
        let meta = json!({
            "currency": "GBp", "exchangeTimezoneName": "Europe/London", "previousClose": 127.0,
            "tradingPeriods": [[{ "start": 100, "end": 200 }], [{ "start": 300, "end": 400 }]],
        });
        let chart = read(answer(meta)).unwrap();
        assert_eq!(chart.currency.as_deref(), Some("GBP"));
        assert_eq!(chart.previous_close, Some(1.27));
        let closes: Vec<_> =
            chart.quotes.iter().map(|(at, close)| (at.timestamp(), *close)).collect();
        assert_eq!(closes, [(600, 2.0), (1200, 2.5)]);
        assert_eq!(times(&chart.regular_periods), [(100, 200), (300, 400)]);
        assert_eq!(chart.open_periods, chart.regular_periods);
    }

    #[test]
    fn hours_that_touch_are_one_open_period() {
        let meta = json!({
            "currency": "USD", "exchangeTimezoneName": "America/New_York",
            "tradingPeriods": {
                "pre": [[{ "start": 100, "end": 200 }]],
                "regular": [[{ "start": 200, "end": 300 }], [{ "start": 900, "end": 900 }]],
                "post": [[{ "start": 300, "end": 400 }]],
            },
        });
        let chart = read(answer(meta)).unwrap();
        assert_eq!(times(&chart.open_periods), [(100, 400)]);
        assert_eq!(times(&chart.regular_periods), [(200, 300)]);
    }

    #[test]
    fn yahoos_own_words_say_why_there_is_no_chart() {
        let refusal = |error: Value| {
            read(json!({ "chart": { "result": null, "error": error } })).unwrap_err().to_string()
        };
        assert_eq!(refusal(json!({ "description": "Delisted" })), "Delisted");
        assert_eq!(refusal(Value::Null), "No chart data");
    }
}
