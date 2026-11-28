//! `girard-relay`: configured by `RELAY_*` environment variables (see
//! `config`), logging by `RUST_LOG`. `girard-relay --healthcheck` asks a
//! running relay at `RELAY_BIND` for `/healthz` and exits 0 if it's healthy.

use anyhow::{Context as _, Result};

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--healthcheck") {
        let config = relay::RelayConfig::from_env()?;
        return tokio::task::spawn_blocking(move || relay::healthcheck(config.bind)).await?;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let config = relay::RelayConfig::from_env()?;
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    tracing::info!(
        "girard-relay {} listening on {}",
        relay::VERSION,
        config.bind
    );
    axum::serve(
        listener,
        relay::router(&config).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

/// Ctrl-C, or SIGTERM from the container runtime.
async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut term) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            term.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = term => {}
    }
    tracing::info!("shutting down");
}
