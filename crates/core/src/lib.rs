//! Multi-tenant domain types, scoped persistence, and WhatsApp engine adapters.

pub mod anti_ban;
pub mod auth;
pub mod calendar;
pub mod engine;
pub mod error;
pub mod ids;
pub mod models;
pub mod outreach;
pub mod store;

pub use anti_ban::{
    coefficient_of_variation, detect_cadence_regularity, detect_content_repetition,
    detect_velocity_spike, evaluate_pre_send, jaccard_similarity, next_burst_rest,
    normalize_content, render_spintax, typing_delay, BurstRestConfig, BurstRestState, PaceDecision,
    PatternMatchConfig, PatternVerdict, RecentSend,
};
pub use auth::{generate_token, hash_token};
pub use calendar::{CalendarSlot, CalendarSlotStatus, PlanSlotInput};
pub use engine::{
    Chat, EngineError, EvolutionAdapter, InstanceStatus, Message, MockEngine, SendTextRequest,
    SentMessage, WhatsAppEngine,
};
pub use error::{CoreError, Result};
pub use ids::{
    AuditLogId, CalendarSlotId, CampaignId, CampaignRecipientId, CampaignStepId, ContactNoteId,
    InstanceId, OrganizationId, OutboundJobId, StagedSendId, TenantId, TokenId,
};
pub use models::{
    AuditLog, AuthContext, AuthScope, ContactNote, IssuedToken, Organization, ScopeKind,
    ScopedToken, StagedSend, StagedSendStatus, Tenant, WhatsAppInstance,
};
pub use outreach::{
    idempotency_key, in_quiet_hours, warmup_daily_cap, warmup_day, Campaign, CampaignRecipient,
    CampaignStatus, CampaignStep, InstanceRateLimit, OutboundJob, OutboundJobStatus,
    RateLimitDefaults, RecipientSuppression,
};
pub use store::Store;
