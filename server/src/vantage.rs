//! Public: docs, onboarding, agent-key exchange, and prices for symbols a signed-out caller names.

use std::collections::HashSet;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::time::Instant;
use umber::{Caller, ClientAddr, Context, generate_key, sqlx};
use uuid::Uuid;

use crate::App;
use crate::http::{Failure, open, refuse, wrong_method};
use crate::list::{GroupInput, ItemInput, List, add_group, add_item, seed_defaults};
use crate::prices::{Range, prices};
use crate::throttle::{Limit, throttled};

/// Mirrored in shared/api.ts, as are the next two.
const MIN_PASSWORD_LENGTH: usize = 8;
const MAX_GROUPS: usize = 30;
/// Each without a symbol costs a Yahoo search.
const MAX_ITEMS: usize = 100;
/// For all searches of a sign-up. Cloudflare gives up on an answer after 100 seconds, and the credentials are in it.
const LOOKUP_TIME: Duration = Duration::from_secs(45);
/// Mirrored in shared/keys.ts.
const KEY_PREFIX: &str = "vk_";

const EXCHANGES: Limit = Limit { route: "token", max: 60, hours: 1 };
/// A few accounts suffice for a person and their agent, and starve anyone flooding the user table.
const SIGN_UPS: Limit = Limit { route: "onboard", max: 5, hours: 1 };
/// Signed out, the app never refreshes on its own; a page view costs one to three requests.
const SIGNED_OUT: Limit = Limit { route: "signed-out", max: 60, hours: 1 };
const SIGNED_OUT_SYMBOLS: usize = 25;

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(signed_out_prices))
        .route("/agent", get(instructions))
        .route("/openapi.json", get(openapi))
        .route("/rest-openapi.json", get(rest_openapi))
        .route("/onboard", post(onboard))
        .route("/token", post(exchange_key))
        .fallback(async || refuse(StatusCode::NOT_FOUND, "Not found."))
        .method_not_allowed_fallback(wrong_method)
        .with_state(app)
        .layer(map_response(open))
}

/// Where the API and the site are, and the publishable key.
type Addresses<'a> = [&'a str; 3];

fn addresses(context: &Context) -> Addresses<'_> {
    [&context.public_url, &context.site_url, &context.publishable_key]
}

/// Everything an agent needs to call.
fn endpoints([public_url, site_url, publishable_key]: Addresses) -> [(&'static str, String); 11] {
    let functions = format!("{public_url}/functions/v1");
    [
        ("onboard", format!("{functions}/vantage/onboard")),
        ("token", format!("{functions}/vantage/token")),
        ("prices", format!("{functions}/watchlist?range=1d")),
        ("lookup", format!("{functions}/watchlist?lookup=CRWD")),
        ("tokenRefresh", format!("{public_url}/auth/v1/token?grant_type=refresh_token")),
        ("rest", format!("{public_url}/rest/v1")),
        ("restOpenapi", format!("{functions}/vantage/rest-openapi.json")),
        ("openapi", format!("{functions}/vantage/openapi.json")),
        ("instructions", format!("{functions}/vantage/agent")),
        ("publishableKey", publishable_key.into()),
        ("site", site_url.into()),
    ]
}

fn described(context: &Context) -> Map<String, Value> {
    endpoints(addresses(context))
        .into_iter()
        .map(|(name, value)| (name.into(), value.into()))
        .collect()
}

fn filled(template: &str, addresses: Addresses) -> String {
    let functions = format!("{}/functions/v1", addresses[0]);
    let more = [("base", format!("{functions}/vantage")), ("functions", functions)];
    let fill = |text: String, (name, value): (&str, String)| {
        text.replace(&format!("{{{{{name}}}}}"), &value)
    };
    endpoints(addresses).into_iter().chain(more).fold(template.into(), fill)
}

async fn instructions(State(app): State<App>) -> impl IntoResponse {
    let kind = [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")];
    (kind, filled(include_str!("agent.md"), addresses(&app.context)))
}

async fn openapi(State(app): State<App>) -> impl IntoResponse {
    let kind = [(header::CONTENT_TYPE, "application/json")];
    (kind, filled(include_str!("openapi.json"), addresses(&app.context)))
}

const TABLES: [&str; 9] = [
    "watchlist",
    "watchlist_themes",
    "events",
    "news",
    "portfolio_snapshots",
    "snapshot_positions",
    "rpc/put_portfolio_snapshot",
    "nav_history",
    "trade_fills",
];

async fn rest_openapi(State(app): State<App>) -> Result<Json<Value>, Failure> {
    let mut spec = app.context.rest_description().await?;
    for part in ["paths", "definitions"] {
        if let Some(entries) = spec[part].as_object_mut() {
            entries.retain(|name, _| TABLES.contains(&name.trim_start_matches('/')));
        }
    }
    let api = described(&app.context);
    let (scheme, address) =
        app.context.public_url.split_once("://").unwrap_or(("https", &app.context.public_url));
    let (host, path) = address.split_once('/').unwrap_or((address, ""));
    spec["host"] = host.into();
    spec["basePath"] = format!("/{path}/rest/v1").replace("//", "/").into();
    spec["schemes"] = json!([scheme]);
    spec["info"] = json!({
        "title": "Vantage data",
        "version": "1",
        "description": "The user's own rows. Upsert with POST ?on_conflict=<the table's upsert columns> and header Prefer: resolution=merge-duplicates.",
    });
    spec["securityDefinitions"] = json!({
        "apikey": {
            "type": "apiKey",
            "in": "header",
            "name": "apikey",
            "description": format!("Always {}", app.context.publishable_key),
        },
        "session": {
            "type": "apiKey",
            "in": "header",
            "name": "Authorization",
            "description": format!(
                "Bearer <access_token>; see {} for getting a session",
                api["openapi"].as_str().unwrap_or_default(),
            ),
        },
    });
    spec["security"] = json!([{ "apikey": [], "session": [] }]);
    Ok(Json(spec))
}

async fn exchange_key(
    State(app): State<App>,
    Extension(ClientAddr(address)): Extension<ClientAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, Failure> {
    let context = &app.context;
    if throttled(context, &address.to_string(), &EXCHANGES).await? {
        let message = "Too many attempts from this address. Try again in an hour.";
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, message));
    }
    let given = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
    let key = given.unwrap_or_default();
    let key = match key.split_at_checked(7) {
        Some((scheme, key)) if scheme.eq_ignore_ascii_case("bearer ") => key.trim(),
        _ => key.trim(),
    };
    if !key.starts_with(KEY_PREFIX) {
        let message = "Send the agent key as Authorization: Bearer <key>.";
        return Err(refuse(StatusCode::UNAUTHORIZED, message));
    }
    let hash: String = Sha256::digest(key).iter().map(|byte| format!("{byte:02x}")).collect();
    let mut tx = context.begin(&Caller::service()).await?;
    let owner: Option<Uuid> = sqlx::query_scalar(
        "update public.api_keys set last_used_at = now()
         where key_hash = $1 and revoked_at is null returning owner",
    )
    .bind(hash)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let owner = owner.ok_or_else(|| refuse(StatusCode::UNAUTHORIZED, "Unknown or revoked key."))?;
    let user = context.user(owner).await?;
    let session = context.mint_session(&user.email).await?;
    Ok(Json(json!({ "session": session, "api": described(context) })))
}

/// `OnboardRequest` in shared/api.ts.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Onboarding {
    email: String,
    password: Option<String>,
    defaults: Option<bool>,
    /// Read one by one, so that a bad one is a warning.
    groups: Option<Vec<Value>>,
    items: Option<Vec<Value>>,
}

fn is_email(text: &str) -> bool {
    let domain_has_a_dot = |domain: &str| {
        domain.char_indices().any(|(i, c)| c == '.' && i > 0 && i + 1 < domain.len())
    };
    !text.contains(char::is_whitespace)
        && text.split_once('@').is_some_and(|(name, domain)| {
            !name.is_empty() && !domain.contains('@') && domain_has_a_dot(domain)
        })
}

/// New accounts only: an existing email never yields a session to an anonymous caller.
async fn onboard(
    State(app): State<App>,
    Extension(ClientAddr(address)): Extension<ClientAddr>,
    body: Bytes,
) -> Result<Response, Failure> {
    let bad = |message: String| refuse(StatusCode::BAD_REQUEST, message);
    let asked: Onboarding =
        serde_json::from_slice(&body).map_err(|error| bad(format!("Invalid request: {error}.")))?;
    let count = |list: &Option<Vec<Value>>| list.as_ref().map_or(0, Vec::len);
    let email = asked.email.trim().to_lowercase();
    if !is_email(&email) {
        return Err(bad("A valid email is required.".into()));
    }
    if asked.password.as_ref().is_some_and(|it| it.chars().count() < MIN_PASSWORD_LENGTH) {
        return Err(bad(format!("The password needs at least {MIN_PASSWORD_LENGTH} characters.")));
    }
    if count(&asked.groups) > MAX_GROUPS || count(&asked.items) > MAX_ITEMS {
        return Err(bad(format!("At most {MAX_GROUPS} groups and {MAX_ITEMS} items.")));
    }
    if throttled(&app.context, &address.to_string(), &SIGN_UPS).await? {
        let message = "Too many sign-ups from this address. Try again in an hour.";
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, message));
    }
    let made = asked.password.is_none().then(|| generate_key(""));
    let password = asked.password.as_ref().or(made.as_ref()).expect("one of the two");
    let user = app.context.create_user(&email, password).await.map_err(|error| {
        match error.code.as_str() {
            "email_exists" => {
                refuse(StatusCode::CONFLICT, "This email already has an account. Sign in instead.")
            }
            _ => refuse(error.status, error.message),
        }
    })?;
    match account(&app, user.id, email, made, asked).await {
        Ok(account) => Ok((StatusCode::CREATED, Json(account)).into_response()),
        Err(error) => {
            // The caller never saw the credentials, so a half-made account would lock the email out of retrying.
            if let Err(error) = app.context.delete_user(user.id).await {
                tracing::error!(%error, "a half-made account stays");
            }
            Err(error.into())
        }
    }
}

/// `OnboardResponse` in shared/api.ts.
async fn account(
    app: &App,
    owner: Uuid,
    email: String,
    password: Option<String>,
    asked: Onboarding,
) -> anyhow::Result<Value> {
    let context = &app.context;
    let (groups, items) = (asked.groups.unwrap_or_default(), asked.items.unwrap_or_default());
    if asked.defaults.unwrap_or(groups.is_empty() && items.is_empty()) {
        seed_defaults(context, owner).await?;
    }
    let mut warnings = vec![];
    for group in groups {
        let label = group["label"].as_str().unwrap_or_default().to_owned();
        let added = match GroupInput::deserialize(group) {
            Ok(group) => add_group(context, owner, group).await,
            Err(error) => Err(error.into()),
        };
        if let Err(error) = added {
            warnings.push(format!("group {label}: {error}"));
        }
    }
    let deadline = Instant::now() + LOOKUP_TIME;
    for item in items {
        let ticker = item["ticker"].as_str().unwrap_or_default().to_owned();
        let added = match ItemInput::deserialize(item) {
            Ok(item) => add_item(app, owner, item, deadline).await,
            Err(error) => Err(error.into()),
        };
        if let Err(error) = added {
            warnings.push(format!("item {ticker}: {error}"));
        }
    }
    let mut account = json!({
        "email": email,
        "session": context.mint_session(&email).await?,
        "warnings": warnings,
        "list": List::load(context, owner).await?.described(),
        "api": described(context),
    });
    if let Some(password) = password {
        account["password"] = password.into();
    }
    Ok(account)
}

#[derive(Deserialize)]
struct Asked {
    symbols: Option<String>,
    range: Option<String>,
}

fn is_symbol(text: &str) -> bool {
    text.len() <= 20 && text.chars().all(|c| c.is_ascii_alphanumeric() || ".^=-".contains(c))
}

async fn signed_out_prices(
    State(app): State<App>,
    Extension(ClientAddr(address)): Extension<ClientAddr>,
    Query(asked): Query<Asked>,
) -> Result<Json<Value>, Failure> {
    let range = Range::named(asked.range.as_deref().unwrap_or("1d"))
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "Unsupported range."))?;
    let named = asked.symbols.unwrap_or_default();
    let mut seen = HashSet::new();
    let symbols: Vec<String> = named
        .split(',')
        .filter(|symbol| !symbol.is_empty() && seen.insert(*symbol))
        .map(str::to_owned)
        .collect();
    let count = 1..=SIGNED_OUT_SYMBOLS;
    if !count.contains(&symbols.len()) || !symbols.iter().all(|symbol| is_symbol(symbol)) {
        let message = format!(
            "Name up to {SIGNED_OUT_SYMBOLS} symbols; a signed-in watchlist is priced at {}/functions/v1/watchlist.",
            app.context.public_url,
        );
        return Err(refuse(StatusCode::BAD_REQUEST, message));
    }
    if throttled(&app.context, &address.to_string(), &SIGNED_OUT).await? {
        let message = "Too many requests from this address. Try again later.";
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, message));
    }
    Ok(Json(prices(&app, range, &List::of_symbols(symbols)).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_email_has_a_name_and_a_domain_with_a_dot() {
        assert!(is_email("a.b+c@mail.example.com"));
        for text in ["", "a", "a@b", "@b.c", "a@b.", "a@.c", "a@b@c.d", "a b@c.d"] {
            assert!(!is_email(text), "{text}");
        }
    }

    #[test]
    fn a_symbol_is_short_and_plain() {
        assert!(["005930.KS", "BTC-EUR", "^GSPC", "EURUSD=X"].into_iter().all(is_symbol));
        assert!(!is_symbol("A/B") && !is_symbol("fx:EUR") && !is_symbol(&"A".repeat(21)));
    }

    #[test]
    fn templates_name_only_what_is_filled_in() {
        for template in [include_str!("agent.md"), include_str!("openapi.json")] {
            let text = filled(template, ["https://api.example", "https://example", "key"]);
            assert!(!text.contains("{{"), "{text}");
        }
    }

    #[test]
    fn the_description_states_the_limits_that_hold() {
        let spec: Value = serde_json::from_str(include_str!("openapi.json")).unwrap();
        let body = &spec["paths"]["/onboard"]["post"]["requestBody"]["content"];
        let asked = &body["application/json"]["schema"]["properties"];
        assert_eq!(asked["password"]["minLength"], MIN_PASSWORD_LENGTH);
        assert_eq!(asked["groups"]["maxItems"], MAX_GROUPS);
        assert_eq!(asked["items"]["maxItems"], MAX_ITEMS);
    }
}
