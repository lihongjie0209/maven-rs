mod auth;
mod checksum;
mod cleanup;
mod config;
mod error;
mod handler;
mod health;
mod metadata;
mod middleware;
mod openapi;
mod path;
mod repo;
mod state;
mod storage;

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{routing, Router};
use clap::Parser;
use tower::ServiceBuilder;
use tracing_subscriber::{fmt, EnvFilter};
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use config::Config;
use repo::Repositories;
use state::{AppState, StateInner};

#[derive(Parser)]
#[command(
    name    = "maven-rs",
    version,
    about   = "Lightweight Maven repository server backed by OpenDAL"
)]
struct Cli {
    /// Path to the TOML configuration file.
    #[arg(short, long, default_value = "maven-rs.toml", env = "MAVEN_RS_CONFIG")]
    config: String,

    /// Dump the JSON Schema for maven-rs.toml to stdout and exit.
    ///
    /// Pipe to a file for VSCode autocompletion:
    ///   maven-rs --dump-schema > .vscode/maven-rs.schema.json
    #[arg(long)]
    dump_schema: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    // ── Schema dump (no server start needed) ────────────────────────────────
    if cli.dump_schema {
        let schema = schemars::schema_for!(Config);
        println!("{}", serde_json::to_string_pretty(&schema)?);
        return Ok(());
    }

    let raw    = std::fs::read_to_string(&cli.config)
        .map_err(|e| anyhow::anyhow!("cannot read config '{}': {e}", cli.config))?;
    let config: Config = toml::from_str(&raw)?;
    let listen = config.listen.clone();
    let slow_request_ms = config.slow_request_threshold_ms;

    for cfg in &config.repositories {
        tracing::info!(repo = %cfg.name, kind = ?cfg.kind, "registered repository");
    }

    let state = build_state(config, cli.config.clone())?;

    // ── Startup config validation ────────────────────────────────────────────
    validate_repos(&state).await?;

    // ── Background tasks ─────────────────────────────────────────────────────
    tokio::spawn(cleanup::run(Arc::clone(&state)));
    tokio::spawn(hot_reload_task(Arc::clone(&state)));

    // ── Router ───────────────────────────────────────────────────────────────
    let app = Router::new()
        .merge(SwaggerUi::new("/swagger-ui")
            .url("/api-docs/openapi.json", openapi::ApiDoc::openapi()))
        .route("/health",    routing::get(health::health))
        .route("/api/stats", routing::get(handler::stats))
        .route("/{repo}",    routing::get(handler::browse_root))
        .route(
            "/{repo}/{*path}",
            routing::get(handler::get)
                .put(handler::put)
                .head(handler::head)
                .delete(handler::delete),
        )
        .with_state(state)
        .layer(ServiceBuilder::new().layer(middleware::AccessLogLayer::new(slow_request_ms)));

    let addr: SocketAddr = listen.parse()?;
    tracing::info!(%addr, "maven-rs listening");

    let listener = tokio::net::TcpListener::bind(addr).await?;

    // ── Graceful shutdown ────────────────────────────────────────────────────
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    tracing::info!("server shut down gracefully");
    Ok(())
}

/// Wait for SIGTERM (Unix) or Ctrl-C (all platforms).
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c   => tracing::info!("received Ctrl+C, shutting down"),
        _ = terminate => tracing::info!("received SIGTERM, shutting down"),
    }
}

// ─────────────────────────────────────────────────────────────────────────────

fn build_state(config: Config, config_path: String) -> anyhow::Result<Arc<AppState>> {
    let repos = Repositories::from_config(config.clone())?;
    let inner = StateInner {
        repos,
        auth:                  config.auth,
        cleanup_interval_secs: config.cleanup_interval_secs,
    };
    Ok(AppState::new(inner, config_path))
}

/// Probe each repository's storage backend at startup.
/// Logs a warning for unreachable repos rather than aborting, so a temporary
/// S3 outage does not prevent the server from starting.
async fn validate_repos(state: &Arc<AppState>) -> anyhow::Result<()> {
    let inner = state.load();
    for (name, repo) in inner.repos.iter() {
        match repo.op.stat("/").await {
            Ok(_) => {
                tracing::info!(repo = %name, "storage backend reachable");
            }
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => {
                tracing::info!(repo = %name, "storage backend reachable");
            }
            Err(e) => {
                tracing::warn!(repo = %name, error = %e, "storage backend probe failed — check configuration");
            }
        }

        // Initialise the quota cache by scanning storage.
        match repo.init_quota_cache().await {
            Ok(bytes) => tracing::info!(repo = %name, used_bytes = bytes, "quota cache initialised"),
            Err(e)    => tracing::warn!(repo = %name, error = %e, "quota cache init failed"),
        }
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Config hot-reload (polls mtime every 30 s)

async fn hot_reload_task(state: Arc<AppState>) {
    let mut last_mtime = file_mtime(&state.config_path);

    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;

        let current = file_mtime(&state.config_path);
        if current != last_mtime {
            last_mtime = current;
            match reload_config(&state) {
                Ok(()) => tracing::info!(path = %state.config_path, "config reloaded"),
                Err(e) => tracing::warn!(error = %e, "config reload failed"),
            }
        }
    }
}

fn reload_config(state: &AppState) -> anyhow::Result<()> {
    let raw    = std::fs::read_to_string(&state.config_path)?;
    let config: Config = toml::from_str(&raw)?;
    let repos  = Repositories::from_config(config.clone())?;
    let inner  = StateInner {
        repos,
        auth:                  config.auth,
        cleanup_interval_secs: config.cleanup_interval_secs,
    };
    state.inner.store(Arc::new(inner));
    Ok(())
}

fn file_mtime(path: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}
