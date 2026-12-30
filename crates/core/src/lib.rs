//! Multi-tenant domain types, scoped persistence, and WhatsApp engine adapters.

pub mod anti_ban;
pub mod auth;
pub mod automation;
pub mod calendar;
mod coalesce;
mod db;
pub mod engine;
pub mod error;
pub mod ids;
pub mod inbox;
pub mod models;
pub mod outreach;
pub mod page;
pub mod store;

pub use anti_ban::{
    coefficient_of_variation, detect_cadence_regularity, detect_content_repetition,
    detect_velocity_spike, evaluate_pre_send, jaccard_similarity, next_burst_rest,
    normalize_content, render_spintax, typing_delay, BurstRestConfig, BurstRestState, PaceDecision,
    PatternMatchConfig, PatternVerdict, RecentSend,
};
pub use auth::{generate_token, hash_token, hash_token_bytes};
pub use automation::{Action, AutomationRule, Condition, Day, RuleInput};
pub use calendar::{CalendarSlot, CalendarSlotStatus, PlanSlotInput};
pub use engine::{
    select_engine_from_env, Chat, Content, EngineError, EngineKind, EngineSelection,
    EvolutionAdapter, Group, InboundEvent, InboundSink, InstanceStatus, Media, MediaInfo,
    MediaKind, MediaRequest, Message, MessageKey, MockEngine, NativeTransport, NumberCheck,
    Outgoing, PairingCode, PairingQr, Performed, Presence, SendTextRequest, SentMessage,
    SimulatedTransport, SinkError, WhatsAppEngine, WhatsappRustEngine, MAX_MEDIA_BYTES,
};
pub use error::{CoreError, Result};
pub use ids::{
    AuditLogId, AutomationRuleId, CalendarSlotId, CampaignId, CampaignRecipientId, CampaignStepId,
    ContactNoteId, InboundMessageId, InstanceId, OrganizationId, OutboundJobId, StagedSendId,
    TenantId, TokenId, WebhookDeliveryId, WebhookSubscriptionId,
};
pub use inbox::{
    DueDelivery, InboundFilter, InboundMessage, InsertInboundResult, NewInboundMessage,
    NewMessages, WebhookDelivery, WebhookInstanceAuth, WebhookSubscription,
};
pub use models::{
    AuditLog, AuditLogFilter, AuthContext, AuthScope, ContactNote, IssuedToken, Organization,
    ScopeKind, ScopedToken, StagedSend, StagedSendStatus, Tenant, TokenMetadata, WhatsAppInstance,
};
pub use outreach::{
    check_quiet_hours, idempotency_key, in_quiet_hours, in_quiet_hours_tz, local_hour,
    normalize_timezone, timezone_offset_minutes, warmup_daily_cap, warmup_day, Campaign,
    CampaignRecipient, CampaignStatus, CampaignStep, InstanceRateLimit, OutboundJob,
    OutboundJobStatus, RateLimitDefaults, RecipientSuppression, SendBlock,
};
pub use page::Page;
pub use store::Store;
