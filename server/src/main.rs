//! Umber with Vantage's functions: what the REST API cannot do for the app and for agents.

mod fx;
mod history;
mod http;
mod intraday;
mod list;
mod prices;
mod throttle;
mod vantage;
mod watchlist;
mod yahoo;

use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;
use umber::{Access, Config, Context, Umber};
use yahoo::Yahoo;

#[derive(Clone)]
pub struct App {
    context: Context,
    yahoo: Yahoo,
}

/// What reqwest encrypts with.
fn install_tls() {
    #[expect(deprecated, reason = "the rest of the server uses it too")]
    let ring = rustls::crypto::ring::default_provider();
    // Fails only where it is installed already.
    let _ = ring.install_default();
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,postrust_core=warn,sqlx=warn"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
    install_tls();

    let yahoo = Yahoo::new(yahoo::API)?;
    let app = |context| App { context, yahoo: yahoo.clone() };
    let server = Umber::new(Config::from_env()?)?
        .function("vantage", Access::Public, |context| vantage::router(app(context)))
        .function("watchlist", Access::Session, |context| watchlist::router(app(context)));
    let address = std::env::var("UMBER_LISTEN").unwrap_or("127.0.0.1:8000".into());
    let listener = TcpListener::bind(address).await?;
    tracing::info!("listening on {}", listener.local_addr()?);
    server.serve(listener).await?;
    Ok(())
}
