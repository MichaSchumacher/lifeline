mod agent;
mod api;
mod audit;
mod auth;
mod error;
mod relay;
mod state;
mod web;

use std::net::SocketAddr;

use anyhow::Context;
use sqlx::postgres::PgPoolOptions;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .init();

    let config = state::Config::from_env()?;

    let db = PgPoolOptions::new()
        .max_connections(10)
        .connect(&config.database_url)
        .await
        .context("Datenbankverbindung fehlgeschlagen")?;

    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .context("Migrationen fehlgeschlagen")?;

    // Nach einem Neustart ist zunächst kein Agent verbunden.
    sqlx::query("UPDATE devices SET online = FALSE")
        .execute(&db)
        .await?;

    auth::bootstrap_admin(&db, &config).await?;

    let listen: SocketAddr = config
        .listen
        .parse()
        .context("LL_LISTEN ist keine gültige Adresse")?;

    let state = state::AppState::new(db, config);

    let app = axum::Router::new()
        .merge(web::router())
        .nest("/api", api::router())
        .with_state(state);

    tracing::info!("Lifeline-Server lauscht auf {listen}");
    let listener = tokio::net::TcpListener::bind(listen).await?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}
