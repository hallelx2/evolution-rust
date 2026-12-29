//! HTTP control plane: scoped bearer auth, tenant isolation, WhatsAppEngine routing, MCP, and webhooks.

mod actions;
mod approvals;
mod auth;
pub mod automations;
pub mod deliveries;
mod error;
mod fleet;
pub mod listen;
mod mcp;
mod media;
mod native_inbound;
mod outreach_routes;
mod routes;
mod ui;
mod webhooks;
pub mod worker;

use std::sync::Arc;

use axum::middleware;
use axum::routing::get;
use axum::Router;
use evolution_core::{
    select_engine_from_env, EngineSelection, MockEngine, Store, WhatsAppEngine, WhatsappRustEngine,
};

pub use error::{ApiError, ApiResult};

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub engine: Arc<dyn WhatsAppEngine>,
    pub mock_engine: Option<MockEngine>,
    pub native_engine: Option<WhatsappRustEngine>,
    pub bootstrap_secret: Option<String>,
    pub mcp_service_secret: Option<String>,
    pub http: reqwest::Client,
    /// Wakes the subscriber delivery loop when a message is stored.
    pub deliveries: Arc<tokio::sync::Notify>,
    /// Wakes the automation rules when a message is stored.
    pub automations: Arc<tokio::sync::Notify>,
    /// How many files may be fetched at once.
    pub media_fetches: Arc<tokio::sync::Semaphore>,
}

impl AppState {
    pub fn new(store: Store, engine: Arc<dyn WhatsAppEngine>) -> Self {
        Self {
            store,
            engine,
            mock_engine: None,
            native_engine: None,
            bootstrap_secret: None,
            mcp_service_secret: None,
            http: pooled_http_client(),
            deliveries: Arc::default(),
            automations: Arc::default(),
            media_fetches: Arc::new(tokio::sync::Semaphore::new(media::MAX_FETCHES)),
        }
    }

    pub fn with_mock(store: Store, mock: MockEngine) -> Self {
        Self {
            store,
            engine: Arc::new(mock.clone()),
            mock_engine: Some(mock),
            native_engine: None,
            bootstrap_secret: None,
            mcp_service_secret: None,
            http: pooled_http_client(),
            deliveries: Arc::default(),
            automations: Arc::default(),
            media_fetches: Arc::new(tokio::sync::Semaphore::new(media::MAX_FETCHES)),
        }
    }

    pub fn from_selection(store: Store, selection: EngineSelection) -> Self {
        Self {
            store,
            engine: selection.engine,
            mock_engine: selection.mock,
            native_engine: selection.native,
            bootstrap_secret: None,
            mcp_service_secret: None,
            http: pooled_http_client(),
            deliveries: Arc::default(),
            automations: Arc::default(),
            media_fetches: Arc::new(tokio::sync::Semaphore::new(media::MAX_FETCHES)),
        }
    }

    /// Send messages from native sessions to the inbox and to subscribers.
    /// Call it before any session starts.
    pub fn connect_native_inbound(&self) {
        if let Some(native) = &self.native_engine {
            native.set_inbound_sink(Arc::new(native_inbound::StoreSink {
                store: self.store.clone(),
                deliveries: Arc::clone(&self.deliveries),
                automations: Arc::clone(&self.automations),
            }));
        }
    }

    pub(crate) async fn engine_ready(&self, engine_name: &str) {
        if let Some(mock) = &self.mock_engine {
            mock.seed_instance(engine_name, "open").await;
        }
        if let Some(native) = &self.native_engine {
            native.seed_instance(engine_name, "open").await;
        }
    }
}

fn pooled_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(10))
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .pool_max_idle_per_host(32)
        .tcp_keepalive(std::time::Duration::from_secs(30))
        .tcp_nodelay(true)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub fn app(state: AppState) -> Router {
    let authenticated = routes::api_router()
        .merge(actions::api_router())
        .merge(media::api_router())
        .merge(outreach_routes::api_router())
        .merge(fleet::api_router())
        .merge(approvals::api_router())
        .merge(automations::api_router())
        .merge(webhooks::api_router())
        .merge(mcp::router())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ));
    routes::public_router()
        .merge(webhooks::public_router())
        .merge(authenticated)
        .route("/", get(ui::index))
        .fallback(ui::spa_handler)
        .with_state(state)
}

pub async fn engine_from_env() -> Result<EngineSelection, String> {
    select_engine_from_env().await
}
