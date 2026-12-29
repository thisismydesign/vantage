use anyhow::{Context as _, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};
use umber::{Caller, Context, sqlx};
use uuid::Uuid;

use crate::App;
use crate::yahoo::Yahoo;

/// Id and label.
type Theme = (String, String);
/// The fields of [`Item`].
type ItemRow = (String, String, Option<String>, Option<String>, Vec<String>, Vec<String>);

#[derive(Default)]
pub struct List {
    pub themes: Vec<Theme>,
    pub items: Vec<Item>,
}

pub struct Item {
    pub ticker: String,
    pub name: String,
    pub quote_symbol: Option<String>,
    pub currency: Option<String>,
    pub themes: Vec<String>,
    pub aliases: Vec<String>,
}

/// `GroupInput` in shared/api.ts.
#[derive(Deserialize)]
pub struct GroupInput {
    #[serde(default)]
    id: Option<String>,
    label: String,
}

/// `ItemInput` in shared/api.ts.
#[derive(Deserialize)]
pub struct ItemInput {
    ticker: String,
    name: Option<String>,
    symbol: Option<String>,
    currency: Option<String>,
    groups: Option<Vec<String>>,
}

impl List {
    pub async fn load(context: &Context, owner: Uuid) -> sqlx::Result<Self> {
        let mut tx = context.begin(&Caller::service()).await?;
        let themes = sqlx::query_as(
            "select id, label from public.watchlist_themes where owner = $1 order by position",
        )
        .bind(owner)
        .fetch_all(&mut *tx)
        .await?;
        let items: Vec<ItemRow> = sqlx::query_as(
            "select ticker, name, quote_symbol, currency, themes, aliases from public.watchlist
                 where owner = $1 and not disabled order by position, ticker",
        )
        .bind(owner)
        .fetch_all(&mut *tx)
        .await?;
        let item = |(ticker, name, quote_symbol, currency, themes, aliases)| Item {
            ticker,
            name,
            quote_symbol,
            currency,
            themes,
            aliases,
        };
        Ok(Self { themes, items: items.into_iter().map(item).collect() })
    }

    /// For symbols a signed-out caller names; each prices under its own symbol.
    pub fn of_symbols(symbols: Vec<String>) -> Self {
        let item = |symbol: String| Item {
            ticker: symbol.clone(),
            name: symbol.clone(),
            quote_symbol: Some(symbol),
            currency: None,
            themes: vec![],
            aliases: vec![],
        };
        Self { themes: vec![], items: symbols.into_iter().map(item).collect() }
    }

    /// `OnboardResponse["list"]` in shared/api.ts.
    pub fn described(&self) -> Value {
        let group = |(id, label): &Theme| json!({ "id": id, "label": label });
        let item = |item: &Item| {
            json!({
                "ticker": item.ticker, "name": item.name, "symbol": item.quote_symbol,
                "currency": item.currency, "groups": item.themes,
            })
        };
        json!({
            "groups": self.themes.iter().map(group).collect::<Vec<_>>(),
            "items": self.items.iter().map(item).collect::<Vec<_>>(),
        })
    }
}

pub async fn seed_defaults(context: &Context, owner: Uuid) -> sqlx::Result<()> {
    let mut tx = context.begin(&Caller::service()).await?;
    for seed in [
        "insert into public.watchlist_themes (owner, id, label, position)
         select $1, id, label, position from public.default_themes",
        "insert into public.watchlist
           (owner, ticker, name, quote_symbol, currency, themes, aliases, disabled, position)
         select $1, ticker, name, quote_symbol, currency, themes, aliases, disabled, position
         from public.default_watchlist where not disabled",
    ] {
        sqlx::query(seed).bind(owner).execute(&mut *tx).await?;
    }
    tx.commit().await
}

fn slug(label: &str) -> String {
    let lower = label.to_lowercase();
    let words = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join("-")
}

fn given(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty())
}

pub async fn add_group(context: &Context, owner: Uuid, group: GroupInput) -> anyhow::Result<()> {
    let label = group.label.trim();
    let id = given(group.id).unwrap_or_else(|| slug(label));
    ensure!(!id.is_empty() && !label.is_empty(), "A group needs a label.");
    let mut tx = context.begin(&Caller::service()).await?;
    sqlx::query(
        "insert into public.watchlist_themes (owner, id, label, position)
         select $1, $2, $3, count(*) from public.watchlist_themes where owner = $1
         on conflict (owner, id) do update set label = excluded.label, position = excluded.position",
    )
    .bind(owner)
    .bind(id)
    .bind(label)
    .execute(&mut *tx)
    .await?;
    Ok(tx.commit().await?)
}

/// Symbol and name of the listing that fits best.
async fn resolve(
    yahoo: &Yahoo,
    query: &str,
    deadline: Instant,
) -> anyhow::Result<(String, String)> {
    let listings = timeout_at(deadline, yahoo.search(query, 6)).await;
    let listings = listings.context("Yahoo took too long to look it up")??;
    let exact = listings.iter().find(|listing| listing.symbol.eq_ignore_ascii_case(query));
    let pick = exact
        .or_else(|| listings.iter().find(|listing| listing.kind != "ETF"))
        .or(listings.first())
        .with_context(|| format!("No listing found for {query}"))?;
    Ok((pick.symbol.clone(), pick.name().into()))
}

/// Looks up what the item leaves out, up to the deadline.
pub async fn add_item(
    app: &App,
    owner: Uuid,
    item: ItemInput,
    deadline: Instant,
) -> anyhow::Result<()> {
    let ticker = item.ticker.trim().to_uppercase();
    ensure!(!ticker.is_empty(), "An item needs a ticker.");
    let (symbol, name) = match (given(item.symbol), given(item.name)) {
        (Some(symbol), Some(name)) => (symbol, name),
        (symbol, name) => {
            let found = resolve(&app.yahoo, symbol.as_deref().unwrap_or(&ticker), deadline).await?;
            (symbol.unwrap_or(found.0), name.unwrap_or(found.1))
        }
    };
    let mut tx = app.context.begin(&Caller::service()).await?;
    sqlx::query(
        "insert into public.watchlist
           (owner, ticker, name, quote_symbol, currency, themes, disabled, position)
         select $1, $2, $3, $4, $5, $6, false, count(*) from public.watchlist where owner = $1
         on conflict (owner, ticker) do update set
           name = excluded.name, quote_symbol = excluded.quote_symbol, currency = excluded.currency,
           themes = excluded.themes, disabled = false, position = excluded.position",
    )
    .bind(owner)
    .bind(ticker)
    .bind(name)
    .bind(symbol)
    .bind(item.currency)
    .bind(item.groups.unwrap_or_default())
    .execute(&mut *tx)
    .await?;
    Ok(tx.commit().await?)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_slug_is_the_words_of_a_label() {
        assert_eq!(slug("AI infrastructure"), "ai-infrastructure");
        assert_eq!(slug(" Robotics / EV! "), "robotics-ev");
        assert_eq!(slug("…"), "");
    }

    #[tokio::test]
    async fn a_lookup_ends_at_the_deadline() {
        // Takes connections and never answers.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        crate::install_tls();
        let yahoo = Yahoo::new(&format!("http://{}", silent.local_addr().unwrap())).unwrap();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(50);
        let error = resolve(&yahoo, "NVDA", deadline).await.unwrap_err();
        assert_eq!(error.to_string(), "Yahoo took too long to look it up");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
