use axum::serve::ListenerExt;
use evolution_core::Store;
use evolution_server::{app, automations, deliveries, engine_from_env, worker, AppState};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite:evolution.db?mode=rwc".into());
    let bind_addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let store = Store::connect(&database_url).await?;
    for name in store.shared_engine_names().await? {
        tracing::error!(
            engine_name = name,
            "two organisations share this WhatsApp session; give one of them a new instance"
        );
    }
    let selection = engine_from_env().await.map_err(|err| err.to_string())?;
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
    state.bootstrap_secret = std::env::var("BOOTSTRAP_SECRET").ok();
    state.mcp_service_secret = std::env::var("MCP_SERVICE_SECRET").ok();
    deliveries::spawn(state.clone());
    automations::spawn(state.clone());
    if std::env::var("WORKER_DISABLED").ok().as_deref() != Some("1") {
        worker::spawn_worker(state.clone(), worker::WorkerConfig::from_env());
    }

    let listener = TcpListener::bind(&bind_addr).await?.tap_io(|tcp_stream| {
        if let Err(err) = tcp_stream.set_nodelay(true) {
            tracing::warn!("failed to enable TCP_NODELAY: {err}");
        }
    });
    tracing::info!("listening on {bind_addr}");
    axum::serve(listener, app(state)).await?;
    Ok(())
}
