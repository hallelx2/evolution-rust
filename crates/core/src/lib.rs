//! Multi-tenant domain types, scoped persistence, and WhatsApp engine adapters.

pub mod auth;
pub mod engine;
pub mod error;
pub mod ids;
pub mod models;
pub mod store;

pub use auth::{generate_token, hash_token};
pub use engine::{
    Chat, EngineError, EvolutionAdapter, InstanceStatus, Message, MockEngine, SendTextRequest,
    SentMessage, WhatsAppEngine,
};
pub use error::{CoreError, Result};
pub use ids::{
    AuditLogId, ContactNoteId, InstanceId, OrganizationId, StagedSendId, TenantId, TokenId,
};
pub use models::{
    AuditLog, AuthContext, AuthScope, ContactNote, IssuedToken, Organization, ScopeKind,
    ScopedToken, StagedSend, StagedSendStatus, Tenant, WhatsAppInstance,
};
pub use store::Store;
