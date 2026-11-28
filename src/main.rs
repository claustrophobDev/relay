mod actions;
mod api;
mod error;
mod security;
mod storage;
mod worker;

use api::App;
use security::Vault;
use sqlx::postgres::PgPoolOptions;
use std::{env, net::SocketAddr, time::Duration};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("relay=info"))
        .init();
    let master = env::var("RELAY_MASTER_KEY").map_err(|_| "RELAY_MASTER_KEY is required")?;
    let owner = env::var("RELAY_OWNER_TOKEN").map_err(|_| "RELAY_OWNER_TOKEN is required")?;
    if !(32..=128).contains(&owner.len())
        || !owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err("RELAY_OWNER_TOKEN must contain 32–128 URL-safe characters".into());
    }
    let vault = Vault::new(&master)?;
    let database = env::var("DATABASE_URL").map_err(|_| "DATABASE_URL is required")?;
    let address: SocketAddr = env::var("RELAY_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8080".into())
        .parse()?;
    let workers = setting("RELAY_WORKERS", 4, 16)?;
    let branches = setting("RELAY_BRANCHES", 4, 16)?;
    let db = PgPoolOptions::new()
        .max_connections((workers * 2 + 8) as u32)
        .acquire_timeout(Duration::from_secs(8))
        .connect(&database)
        .await
        .map_err(|_| "Could not connect to PostgreSQL")?;
    sqlx::migrate!()
        .run(&db)
        .await
        .map_err(|_| "Could not apply PostgreSQL migrations")?;
    storage::bootstrap(&db, &owner)
        .await
        .map_err(|_| "Could not configure owner access")?;
    let listener = TcpListener::bind(address).await?;
    let shutdown = CancellationToken::new();
    let queue = tokio::spawn(worker::start(
        db.clone(),
        vault.clone(),
        workers,
        branches,
        shutdown.clone(),
    ));
    let app = api::router(App::new(db, vault));
    tracing::info!(%address, "Relay ready");
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(wait_for_shutdown(shutdown.clone()))
    .await;
    shutdown.cancel();
    queue.await?;
    result?;
    Ok(())
}

fn setting(name: &str, default: usize, max: usize) -> Result<usize, String> {
    match env::var(name) {
        Ok(value) => value
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=max).contains(value))
            .ok_or_else(|| format!("{name} must be 1–{max}")),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(_) => Err(format!("Invalid {name}")),
    }
}

async fn wait_for_shutdown(shutdown: CancellationToken) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        } else {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    shutdown.cancel();
}
