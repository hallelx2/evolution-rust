//! Multi-tenant domain types, scoped persistence, and WhatsApp engine adapters.

pub mod auth;
pub mod engine;
pub mod error;
pub mod ids;
pub mod models;
pub mod store;

pub use auth::{generate_token, hash_token};
pub use engine::{
    select_engine_from_env, Chat, EngineError, EngineKind, EngineSelection, EvolutionAdapter,
    InstanceStatus, Message, MockEngine, NativeTransport, SendTextRequest, SentMessage,
    SimulatedTransport, WhatsAppEngine, WhatsappRustEngine,
};
pub use error::{CoreError, Result};
pub use ids::{AuditLogId, InstanceId, OrganizationId, TenantId, TokenId};
pub use models::{
    AuditLog, AuthContext, AuthScope, IssuedToken, Organization, ScopeKind, ScopedToken, Tenant,
    WhatsAppInstance,
};
pub use store::Store;
