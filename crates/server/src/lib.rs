//! HTTP control plane: scoped bearer auth, tenant isolation, and WhatsAppEngine routing.

mod auth;
mod error;
mod mcp;
mod outreach_routes;
mod routes;
pub mod worker;

use std::sync::Arc;

use axum::middleware;
use axum::Router;
use evolution_core::{EvolutionAdapter, MockEngine, Store, WhatsAppEngine};

pub use error::{ApiError, ApiResult};

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub engine: Arc<dyn WhatsAppEngine>,
    pub mock_engine: Option<MockEngine>,
    pub bootstrap_secret: Option<String>,
    pub mcp_service_secret: Option<String>,
}

impl AppState {
    pub fn new(store: Store, engine: Arc<dyn WhatsAppEngine>) -> Self {
        Self {
            store,
            engine,
            mock_engine: None,
            bootstrap_secret: None,
            mcp_service_secret: None,
        }
    }

    pub fn with_mock(store: Store, mock: MockEngine) -> Self {
        Self {
            store,
            engine: Arc::new(mock.clone()),
            mock_engine: Some(mock),
            bootstrap_secret: None,
            mcp_service_secret: None,
        }
    }

    pub(crate) async fn engine_ready(&self, engine_name: &str) {
        if let Some(mock) = &self.mock_engine {
            mock.seed_instance(engine_name, "open").await;
        }
    }
}

pub fn app(state: AppState) -> Router {
    let authenticated = routes::api_router()
        .merge(outreach_routes::api_router())
        .merge(mcp::router())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ));
    routes::public_router()
        .merge(authenticated)
        .with_state(state)
}

pub async fn engine_from_env() -> Result<Arc<dyn WhatsAppEngine>, String> {
    match std::env::var("WHATSAPP_ENGINE")
        .unwrap_or_else(|_| "mock".to_string())
        .as_str()
    {
        "evolution" => {
            let base = std::env::var("EVOLUTION_BASE_URL")
                .map_err(|_| "EVOLUTION_BASE_URL is required for the evolution engine")?;
            let key = std::env::var("EVOLUTION_API_KEY")
                .map_err(|_| "EVOLUTION_API_KEY is required for the evolution engine")?;
            let adapter = EvolutionAdapter::new(base, key).map_err(|err| err.to_string())?;
            Ok(Arc::new(adapter))
        }
        "mock" => Ok(Arc::new(MockEngine::new())),
        other => Err(format!("unknown WHATSAPP_ENGINE `{other}`")),
    }
}
