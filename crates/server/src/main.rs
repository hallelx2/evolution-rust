use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use axum::serve::ListenerExt;
use evolution_core::Store;
use evolution_server::{
    app, automations, deliveries, engine_from_env, listen::listen, worker, AppState,
};
use tracing_subscriber::EnvFilter;

/// How long requests under way may take to finish once asked to stop. Docker
/// kills the process ten seconds after asking.
const DRAIN: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bind_addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".into());
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return healthcheck(&bind_addr);
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite:evolution.db?mode=rwc".into());
    let store = Store::connect(&database_url).await?;
    for name in store.shared_engine_names().await? {
        tracing::error!(
            engine_name = name,
            "two organisations share this WhatsApp session; give one of them a new instance"
        );
    }
    let selection = engine_from_env().await.map_err(|err| err.to_string())?;
    store.record_engine_kind(selection.kind).await?;
    let mut state = AppState::from_selection(store.clone(), selection);
    state.connect_native_inbound();
    if let Some(mock) = &state.mock_engine {
        for instance in store.list_instances_unscoped().await? {
            mock.seed_instance(&instance.engine_name, "open").await;
        }
    }
    if let Some(native) = &state.native_engine {
        for instance in store.list_instances_unscoped().await? {
            native.seed_instance(&instance.engine_name, "open").await;
        }
    }
    state.bootstrap_secret = secret("BOOTSTRAP_SECRET");
    state.mcp_service_secret = secret("MCP_SERVICE_SECRET");
    deliveries::spawn(state.clone());
    automations::spawn(state.clone());
    if std::env::var("WORKER_DISABLED").ok().as_deref() != Some("1") {
        worker::spawn_worker(state.clone(), worker::WorkerConfig::from_env());
    }

    let listener = listen(&bind_addr).await?.tap_io(|tcp_stream| {
        if let Err(err) = tcp_stream.set_nodelay(true) {
            tracing::warn!("failed to enable TCP_NODELAY: {err}");
        }
    });
    tracing::info!("listening on {bind_addr}");
    let server = axum::serve(listener, app(state)).with_graceful_shutdown(async move {
        stop_signal().await;
        store.stop_waiting();
    });
    tokio::select! {
        done = server => done?,
        () = async { stop_signal().await; tokio::time::sleep(DRAIN).await } => {
            tracing::warn!("stopped with requests still open");
        }
    }
    Ok(())
}

/// An empty value, as an unfilled `.env` line gives, means not set. Taken as a
/// secret, it would let anyone in.
fn secret(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Ctrl-C, or the signal Docker and systemd send. The first process in a
/// container gets no default handling for it, so it would only be killed.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// `evolution-server healthcheck`: the image has no shell or curl to ask with.
fn healthcheck(bind_addr: &str) -> Result<(), Box<dyn std::error::Error>> {
    let port = bind_addr.rsplit(':').next().unwrap_or("8080");
    let host = match bind_addr.rsplit_once(':').map(|(host, _)| host) {
        Some("0.0.0.0") | None => "127.0.0.1",
        Some("[::]") => "[::1]",
        Some(host) => host,
    };
    let mut stream = TcpStream::connect(format!("{host}:{port}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(b"GET /health HTTP/1.0\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let status = answer.lines().next().unwrap_or_default();
    if status.contains(" 200 ") {
        Ok(())
    } else {
        Err(format!("unhealthy: {status}").into())
    }
}
