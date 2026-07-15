mod app;
mod config;
mod content;
mod db;
mod gmail;
mod routes;
mod sync;

use anyhow::Context;
use axum::Router;
use std::{net::SocketAddr, sync::Arc};
use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "email_reader=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = config::Config::from_env()?;
    let pool = db::connect(&config.database_url).await?;
    db::migrate(&pool).await?;

    let state = Arc::new(app::AppState::new(config.clone(), pool));
    sync::spawn_poller(state.clone());

    let app = Router::new()
        .merge(routes::router(state))
        .layer(TraceLayer::new_for_http());

    let addr: SocketAddr = config
        .listen_addr
        .parse()
        .context("APP_LISTEN_ADDR must be a valid socket address")?;
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("Email Reader listening at {}", config.app_base_url);
    axum::serve(listener, app).await?;
    Ok(())
}
