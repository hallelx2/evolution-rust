//! HTTP control plane: scoped bearer auth, tenant isolation, and WhatsAppEngine routing.

mod auth;
mod error;
mod routes;

use std::sync::Arc;

use axum::middleware;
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
}

impl AppState {
    pub fn new(store: Store, engine: Arc<dyn WhatsAppEngine>) -> Self {
        Self {
            store,
            engine,
            mock_engine: None,
            native_engine: None,
            bootstrap_secret: None,
        }
    }

    pub fn with_mock(store: Store, mock: MockEngine) -> Self {
        Self {
            store,
            engine: Arc::new(mock.clone()),
            mock_engine: Some(mock),
            native_engine: None,
            bootstrap_secret: None,
        }
    }

    pub fn from_selection(store: Store, selection: EngineSelection) -> Self {
        Self {
            store,
            engine: selection.engine,
            mock_engine: selection.mock,
            native_engine: selection.native,
            bootstrap_secret: None,
        }
    }

    async fn engine_ready(&self, engine_name: &str) {
        if let Some(mock) = &self.mock_engine {
            mock.seed_instance(engine_name, "open").await;
        }
        if let Some(native) = &self.native_engine {
            native.seed_instance(engine_name, "open").await;
        }
    }
}

pub fn app(state: AppState) -> Router {
    let authenticated = routes::api_router().layer(middleware::from_fn_with_state(
        state.clone(),
        auth::require_auth,
    ));
    routes::public_router()
        .merge(authenticated)
        .with_state(state)
}

pub async fn engine_from_env() -> Result<EngineSelection, String> {
    select_engine_from_env().await
}
