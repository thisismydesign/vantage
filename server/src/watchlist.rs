//! Edits go through the REST API, where row security scopes them to the caller; this adds what the database cannot:
//! prices and symbol search.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::middleware::map_response;
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use umber::Caller;

use crate::App;
use crate::http::{Failure, open, refuse, wrong_method};
use crate::list::List;
use crate::prices::{Range, prices};
use crate::throttle::{Limit, throttled};

/// Enough to set up a watchlist in a day; not enough to use the function as a search proxy.
const LOOKUPS: Limit = Limit { route: "lookup", max: 100, hours: 24 };

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(answer))
        .method_not_allowed_fallback(wrong_method)
        .with_state(app)
        .layer(map_response(open))
}

#[derive(Deserialize)]
struct Asked {
    lookup: Option<String>,
    range: Option<String>,
}

async fn answer(
    State(app): State<App>,
    Extension(caller): Extension<Caller>,
    Query(asked): Query<Asked>,
) -> Result<Json<Value>, Failure> {
    // API keys pass the gateway too, and are nobody.
    let Some(owner) = caller.user_id() else {
        return Err(refuse(StatusCode::UNAUTHORIZED, "Sign in first."));
    };
    if let Some(query) = asked.lookup.filter(|query| !query.is_empty()) {
        if throttled(&app.context, owner, &LOOKUPS).await? {
            let message =
                format!("That is {} lookups in the last day. Try again later.", LOOKUPS.max);
            return Err(refuse(StatusCode::TOO_MANY_REQUESTS, message));
        }
        let listings = app.yahoo.search(&query, 8).await?;
        let matches = listings.iter().map(|listing| {
            json!({
                "symbol": listing.symbol, "name": listing.name(),
                "exchange": listing.exchange(), "type": listing.kind,
            })
        });
        return Ok(Json(json!({ "results": matches.collect::<Vec<_>>() })));
    }
    let range = Range::named(asked.range.as_deref().unwrap_or("1d"))
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "Unsupported range."))?;
    let list = List::load(&app.context, owner.parse()?).await?;
    Ok(Json(prices(&app, range, &list).await?))
}
