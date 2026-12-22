use anyhow::Context;
use ariawebui::api;
use ariawebui::aria2::gateway::RealAria2;
use ariawebui::aria2::process;
use ariawebui::config::Config;
use ariawebui::db;
use ariawebui::services::bandwidth::run_bandwidth;
use ariawebui::services::dispatcher::run_dispatcher;
use ariawebui::services::poller::run_poller;
use ariawebui::services::reconcile::reconcile_on_boot;
use ariawebui::services::scheduler::run_scheduler;
use ariawebui::state::AppState;
use rusqlite::Connection;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let arg = std::env::args().nth(1).unwrap_or_else(|| "serve".into());
    let code = match arg.as_str() {
        "serve" => match run_serve().await {
            Ok(()) => 0,
            Err(e) => {
                error!("fatal: {e:#}");
                1
            }
        },
        "healthcheck" => run_healthcheck().await,
        other => {
            eprintln!("usage: ariawebui [serve|healthcheck] (unknown command '{other}')");
            2
        }
    };
    std::process::exit(code);
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(
            "info,ariawebui=info,tower_http=warn,reqwest=warn,hyper=warn,hyper_util=warn",
        )
    });
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

async fn run_serve() -> anyhow::Result<()> {
    init_tracing();
    let config = Config::from_env();
    std::fs::create_dir_all(&config.config_dir)
        .with_context(|| format!("creating config dir {}", config.config_dir.display()))?;
    std::fs::create_dir_all(&config.download_dir)
        .with_context(|| format!("creating download dir {}", config.download_dir.display()))?;
    std::fs::create_dir_all(config.uploads_dir()).ok();

    let conn = Connection::open(config.db_path())
        .with_context(|| format!("opening database {}", config.db_path().display()))?;
    db::migrate(&conn).context("migrating database")?;
    db::seed_settings(&conn, config.max_concurrent).context("seeding settings")?;

    let secret = process::bootstrap_secret(&config).context("bootstrapping aria2 RPC secret")?;
    let gateway =
        Arc::new(RealAria2::new(config.rpc_port, secret.clone()).map_err(|e| anyhow::anyhow!(e))?);
    let state = AppState::new(conn, gateway.clone(), config.clone());
    if state.auth.password.is_none() {
        warn!("APP_PASSWORD is not set: the API is unauthenticated; use only on a trusted LAN");
    }

    let child =
        process::spawn_aria2(&config, &secret).context("spawning aria2c (is it on PATH?)")?;
    match process::wait_ready(gateway.as_ref(), Duration::from_secs(15)).await {
        Ok(v) => {
            info!("aria2c ready (version {v})");
            state.aria2_connected.store(true, Ordering::SeqCst);
        }
        Err(e) => {
            error!("aria2c did not become ready: {e}");
            return Err(anyhow::anyhow!("aria2c not ready: {e}"));
        }
    }

    reconcile_on_boot(&state).await;

    let supervisor = tokio::spawn(process::supervise(state.clone(), child));
    let scheduler = tokio::spawn(run_scheduler(state.clone()));
    let dispatcher = tokio::spawn(run_dispatcher(state.clone()));
    let poller = tokio::spawn(run_poller(state.clone()));
    let bandwidth = tokio::spawn(run_bandwidth(state.clone()));
    state.notify_dispatch();
    state.notify_poll();
    state.notify_schedule();
    state.notify_bandwidth();

    let app = api::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.app_port))
        .await
        .with_context(|| format!("binding 0.0.0.0:{}", config.app_port))?;
    info!("AriaWebUI listening on 0.0.0.0:{}", config.app_port);

    let shutdown_state = state.clone();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        wait_for_shutdown_signal().await;
        info!("shutdown signal received");
        shutdown_state.shutting_down.store(true, Ordering::SeqCst);
        shutdown_state.shutdown.cancel();
    });
    server.await.context("HTTP server error")?;

    // aria2 is shut down gracefully by the supervisor; wait for it (bounded).
    let _ = tokio::time::timeout(Duration::from_secs(8), supervisor).await;
    for h in [scheduler, dispatcher, poller, bandwidth] {
        let _ = tokio::time::timeout(Duration::from_secs(1), h).await;
    }
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn run_healthcheck() -> i32 {
    let port = std::env::var("APP_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(8080);
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .connect_timeout(Duration::from_secs(3))
        .build()
    else {
        return 1;
    };
    match client
        .get(format!("http://127.0.0.1:{port}/api/health"))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => 0,
        _ => 1,
    }
}
