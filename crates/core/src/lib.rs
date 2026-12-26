//! Multi-tenant domain types, scoped persistence, and WhatsApp engine adapters.

pub mod auth;
pub mod engine;
pub mod error;
pub mod ids;
pub mod inbox;
pub mod models;
pub mod store;

pub use auth::{generate_token, hash_token};
pub use engine::{
    Chat, EngineError, EvolutionAdapter, InstanceStatus, Message, MockEngine, PairingQr,
    SendTextRequest, SentMessage, WhatsAppEngine,
};
pub use error::{CoreError, Result};
pub use ids::{
    AuditLogId, InboundMessageId, InstanceId, OrganizationId, TenantId, TokenId, WebhookDeliveryId,
    WebhookSubscriptionId,
};
pub use inbox::{
    InboundMessage, InsertInboundResult, NewInboundMessage, WebhookDelivery, WebhookInstanceAuth,
    WebhookSubscription,
};
pub use models::{
    AuditLog, AuthContext, AuthScope, IssuedToken, Organization, ScopeKind, ScopedToken, Tenant,
    WhatsAppInstance,
};
pub use store::Store;
