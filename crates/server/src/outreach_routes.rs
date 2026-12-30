//! Campaign and content-calendar HTTP routes plus reusable agent tool handlers.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use evolution_core::{
    AuthContext, CalendarSlot, CalendarSlotId, Campaign, CampaignId, CampaignRecipient,
    CampaignStep, InstanceId, PlanSlotInput, RateLimitDefaults, RecipientSuppression, TenantId,
};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::AppState;

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/campaigns",
            get(list_campaigns).post(create_campaign_route),
        )
        .route("/api/campaigns/{campaign_id}", get(get_campaign_route))
        .route(
            "/api/campaigns/{campaign_id}/recipients",
            post(add_recipients_route),
        )
        .route(
            "/api/campaigns/{campaign_id}/sequence",
            post(draft_sequence_route),
        )
        .route(
            "/api/campaigns/{campaign_id}/submit",
            post(submit_campaign_route),
        )
        .route(
            "/api/campaigns/{campaign_id}/approve",
            post(approve_campaign_route),
        )
        .route(
            "/api/campaigns/{campaign_id}/schedule",
            post(schedule_campaign_route),
        )
        .route(
            "/api/campaigns/{campaign_id}/pause",
            post(pause_campaign_route),
        )
        .route(
            "/api/campaigns/{campaign_id}/resume",
            post(resume_campaign_route),
        )
        .route("/api/calendar", get(get_calendar_route))
        .route("/api/calendar/slots", post(plan_calendar_route))
        .route(
            "/api/calendar/slots/{slot_id}/draft",
            post(draft_calendar_route),
        )
        .route(
            "/api/calendar/slots/{slot_id}/approve",
            post(approve_calendar_route),
        )
        .route(
            "/api/calendar/slots/{slot_id}/reschedule",
            post(reschedule_slot_route),
        )
        .route(
            "/api/tenants/{tenant_id}/recipient-suppressions",
            post(suppress_recipient_route),
        )
        .route(
            "/api/instances/{instance_id}/inbound-replies",
            post(record_inbound_route),
        )
        .route(
            "/api/instances/{instance_id}/rate-limits",
            get(get_rate_limit_route)
                .post(configure_rate_limit_route)
                .patch(crate::fleet::patch_rate_limits),
        )
}

#[derive(Debug, Deserialize)]
pub struct CreateCampaignInput {
    pub tenant_id: Option<String>,
    pub instance_id: String,
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct AddRecipientsInput {
    pub recipients: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct SequenceStepInput {
    pub body: String,
    #[serde(default)]
    pub delay_secs: i64,
}

#[derive(Debug, Deserialize)]
pub struct DraftSequenceInput {
    pub steps: Vec<SequenceStepInput>,
}

#[derive(Debug, Deserialize)]
pub struct ScheduleCampaignInput {
    pub scheduled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct PlanSlotBody {
    pub instance_id: String,
    pub recipient: String,
    pub title: String,
    pub scheduled_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct PlanCalendarInput {
    pub tenant_id: Option<String>,
    pub slots: Vec<PlanSlotBody>,
}

#[derive(Debug, Deserialize)]
pub struct DraftCalendarInput {
    pub body: String,
}

#[derive(Debug, Deserialize)]
pub struct RescheduleInput {
    pub scheduled_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CalendarQuery {
    pub tenant_id: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct SuppressRecipientInput {
    pub recipient: String,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ConfigureRateLimitInput {
    #[serde(default, deserialize_with = "crate::fleet::null_is_a_value")]
    pub daily_cap: Option<Option<i64>>,
    pub min_recipient_cooldown_secs: Option<i64>,
    pub max_unreplied_outbound: Option<i64>,
    #[serde(default, deserialize_with = "crate::fleet::null_is_a_value")]
    pub quiet_hours_start: Option<Option<i64>>,
    #[serde(default, deserialize_with = "crate::fleet::null_is_a_value")]
    pub quiet_hours_end: Option<Option<i64>>,
    pub jitter_ms_min: Option<i64>,
    pub jitter_ms_max: Option<i64>,
    #[serde(default, deserialize_with = "crate::fleet::null_is_a_value")]
    pub warmup_started_at: Option<Option<DateTime<Utc>>>,
}

#[derive(Debug, Serialize)]
pub struct CampaignDetail {
    #[serde(flatten)]
    pub campaign: Campaign,
    pub recipients: Vec<CampaignRecipient>,
    pub steps: Vec<CampaignStep>,
}

pub async fn create_campaign(
    state: &AppState,
    auth: &AuthContext,
    input: CreateCampaignInput,
) -> ApiResult<Campaign> {
    let tenant_id = resolve_tenant_id(auth, input.tenant_id.as_deref())?;
    let instance_id = parse_instance_id(&input.instance_id)?;
    let campaign = state
        .store
        .create_campaign(auth.scope, tenant_id, instance_id, &input.name)
        .await?;
    audit(
        state,
        auth,
        "campaign.create",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "name": campaign.name, "instance_id": campaign.instance_id }),
    )
    .await?;
    Ok(campaign)
}

pub async fn add_recipients(
    state: &AppState,
    auth: &AuthContext,
    campaign_id: CampaignId,
    recipients: Vec<String>,
) -> ApiResult<Vec<CampaignRecipient>> {
    let campaign = state.store.get_campaign(auth.scope, campaign_id).await?;
    let inserted = state
        .store
        .add_recipients(auth.scope, campaign_id, &recipients)
        .await?;
    audit(
        state,
        auth,
        "campaign.add_recipients",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "count": inserted.len() }),
    )
    .await?;
    Ok(inserted)
}

pub async fn draft_sequence(
    state: &AppState,
    auth: &AuthContext,
    campaign_id: CampaignId,
    steps: Vec<SequenceStepInput>,
) -> ApiResult<Vec<CampaignStep>> {
    let campaign = state.store.get_campaign(auth.scope, campaign_id).await?;
    let drafted = state
        .store
        .draft_sequence(
            auth.scope,
            campaign_id,
            &steps
                .into_iter()
                .map(|step| (step.body, step.delay_secs))
                .collect::<Vec<_>>(),
        )
        .await?;
    audit(
        state,
        auth,
        "campaign.draft_sequence",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "steps": drafted.len() }),
    )
    .await?;
    Ok(drafted)
}

pub async fn submit_campaign_for_approval(
    state: &AppState,
    auth: &AuthContext,
    campaign_id: CampaignId,
) -> ApiResult<Campaign> {
    let campaign = state
        .store
        .submit_campaign_for_approval(auth.scope, campaign_id)
        .await?;
    audit(
        state,
        auth,
        "campaign.submit_for_approval",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "status": campaign.status }),
    )
    .await?;
    Ok(campaign)
}

pub async fn approve_campaign(
    state: &AppState,
    auth: &AuthContext,
    campaign_id: CampaignId,
) -> ApiResult<Campaign> {
    let campaign = state
        .store
        .approve_campaign(auth.scope, campaign_id)
        .await?;
    audit(
        state,
        auth,
        "campaign.approve",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "status": campaign.status }),
    )
    .await?;
    Ok(campaign)
}

pub async fn pause_campaign(
    state: &AppState,
    auth: &AuthContext,
    campaign_id: CampaignId,
) -> ApiResult<Campaign> {
    let campaign = state.store.pause_campaign(auth.scope, campaign_id).await?;
    audit(
        state,
        auth,
        "campaign.pause",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "status": campaign.status }),
    )
    .await?;
    Ok(campaign)
}

pub async fn plan_calendar_slots(
    state: &AppState,
    auth: &AuthContext,
    input: PlanCalendarInput,
) -> ApiResult<Vec<CalendarSlot>> {
    let tenant_id = resolve_tenant_id(auth, input.tenant_id.as_deref())?;
    let mut planned = Vec::new();
    for slot in input.slots {
        planned.push(PlanSlotInput {
            instance_id: parse_instance_id(&slot.instance_id)?,
            recipient: slot.recipient,
            title: slot.title,
            scheduled_at: slot.scheduled_at,
        });
    }
    let slots = state
        .store
        .plan_calendar_slots(auth.scope, tenant_id, &planned)
        .await?;
    audit(
        state,
        auth,
        "calendar.plan_slots",
        "calendar_slot",
        slots.first().map(|slot| slot.id.to_string()),
        Some(tenant_id),
        serde_json::json!({ "count": slots.len() }),
    )
    .await?;
    Ok(slots)
}

pub async fn draft_calendar_item(
    state: &AppState,
    auth: &AuthContext,
    slot_id: CalendarSlotId,
    body: &str,
) -> ApiResult<CalendarSlot> {
    let slot = state
        .store
        .draft_calendar_item(auth.scope, slot_id, body)
        .await?;
    audit(
        state,
        auth,
        "calendar.draft_item",
        "calendar_slot",
        Some(slot.id.to_string()),
        Some(slot.tenant_id),
        serde_json::json!({ "status": slot.status }),
    )
    .await?;
    Ok(slot)
}

pub async fn approve_calendar_slot(
    state: &AppState,
    auth: &AuthContext,
    slot_id: CalendarSlotId,
) -> ApiResult<CalendarSlot> {
    let slot = state
        .store
        .approve_calendar_slot(auth.scope, slot_id)
        .await?;
    audit(
        state,
        auth,
        "calendar.approve_slot",
        "calendar_slot",
        Some(slot.id.to_string()),
        Some(slot.tenant_id),
        serde_json::json!({ "status": slot.status }),
    )
    .await?;
    Ok(slot)
}

pub async fn reschedule_slot(
    state: &AppState,
    auth: &AuthContext,
    slot_id: CalendarSlotId,
    scheduled_at: DateTime<Utc>,
) -> ApiResult<CalendarSlot> {
    let slot = state
        .store
        .reschedule_slot(auth.scope, slot_id, scheduled_at)
        .await?;
    audit(
        state,
        auth,
        "calendar.reschedule_slot",
        "calendar_slot",
        Some(slot.id.to_string()),
        Some(slot.tenant_id),
        serde_json::json!({ "scheduled_at": slot.scheduled_at }),
    )
    .await?;
    Ok(slot)
}

pub async fn get_calendar(
    state: &AppState,
    auth: &AuthContext,
    tenant_id: Option<TenantId>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
) -> ApiResult<Vec<CalendarSlot>> {
    Ok(state
        .store
        .get_calendar(auth.scope, tenant_id, from, to)
        .await?)
}

async fn list_campaigns(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<Vec<Campaign>>> {
    Ok(Json(state.store.list_campaigns(auth.scope, None).await?))
}

async fn create_campaign_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<CreateCampaignInput>,
) -> ApiResult<(StatusCode, Json<Campaign>)> {
    let campaign = create_campaign(&state, &auth, body).await?;
    Ok((StatusCode::CREATED, Json(campaign)))
}

async fn get_campaign_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
) -> ApiResult<Json<CampaignDetail>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    let campaign = state.store.get_campaign(auth.scope, campaign_id).await?;
    let recipients = state
        .store
        .list_campaign_recipients(auth.scope, campaign_id)
        .await?;
    let steps = state
        .store
        .list_campaign_steps(auth.scope, campaign_id)
        .await?;
    Ok(Json(CampaignDetail {
        campaign,
        recipients,
        steps,
    }))
}

async fn add_recipients_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
    Json(body): Json<AddRecipientsInput>,
) -> ApiResult<Json<Vec<CampaignRecipient>>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    Ok(Json(
        add_recipients(&state, &auth, campaign_id, body.recipients).await?,
    ))
}

async fn draft_sequence_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
    Json(body): Json<DraftSequenceInput>,
) -> ApiResult<Json<Vec<CampaignStep>>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    Ok(Json(
        draft_sequence(&state, &auth, campaign_id, body.steps).await?,
    ))
}

async fn submit_campaign_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
) -> ApiResult<Json<Campaign>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    Ok(Json(
        submit_campaign_for_approval(&state, &auth, campaign_id).await?,
    ))
}

async fn approve_campaign_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
) -> ApiResult<Json<Campaign>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    Ok(Json(approve_campaign(&state, &auth, campaign_id).await?))
}

async fn schedule_campaign_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
    Json(body): Json<ScheduleCampaignInput>,
) -> ApiResult<Json<Campaign>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    let campaign = state
        .store
        .schedule_campaign(auth.scope, campaign_id, body.scheduled_at)
        .await?;
    audit(
        &state,
        &auth,
        "campaign.schedule",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "status": campaign.status }),
    )
    .await?;
    Ok(Json(campaign))
}

async fn pause_campaign_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
) -> ApiResult<Json<Campaign>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    Ok(Json(pause_campaign(&state, &auth, campaign_id).await?))
}

async fn resume_campaign_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(campaign_id): Path<String>,
) -> ApiResult<Json<Campaign>> {
    let campaign_id = parse_campaign_id(&campaign_id)?;
    let campaign = state.store.resume_campaign(auth.scope, campaign_id).await?;
    audit(
        &state,
        &auth,
        "campaign.resume",
        "campaign",
        Some(campaign.id.to_string()),
        Some(campaign.tenant_id),
        serde_json::json!({ "status": campaign.status }),
    )
    .await?;
    Ok(Json(campaign))
}

async fn get_calendar_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<CalendarQuery>,
) -> ApiResult<Json<Vec<CalendarSlot>>> {
    let tenant_id = match query.tenant_id.as_deref() {
        Some(raw) => Some(parse_tenant_id(raw)?),
        None => auth.scope.tenant_id(),
    };
    Ok(Json(
        get_calendar(&state, &auth, tenant_id, query.from, query.to).await?,
    ))
}

async fn plan_calendar_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<PlanCalendarInput>,
) -> ApiResult<(StatusCode, Json<Vec<CalendarSlot>>)> {
    let slots = plan_calendar_slots(&state, &auth, body).await?;
    Ok((StatusCode::CREATED, Json(slots)))
}

async fn draft_calendar_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(slot_id): Path<String>,
    Json(body): Json<DraftCalendarInput>,
) -> ApiResult<Json<CalendarSlot>> {
    let slot_id = parse_slot_id(&slot_id)?;
    Ok(Json(
        draft_calendar_item(&state, &auth, slot_id, &body.body).await?,
    ))
}

async fn approve_calendar_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(slot_id): Path<String>,
) -> ApiResult<Json<CalendarSlot>> {
    let slot_id = parse_slot_id(&slot_id)?;
    Ok(Json(approve_calendar_slot(&state, &auth, slot_id).await?))
}

async fn reschedule_slot_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(slot_id): Path<String>,
    Json(body): Json<RescheduleInput>,
) -> ApiResult<Json<CalendarSlot>> {
    let slot_id = parse_slot_id(&slot_id)?;
    Ok(Json(
        reschedule_slot(&state, &auth, slot_id, body.scheduled_at).await?,
    ))
}

async fn suppress_recipient_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(tenant_id): Path<String>,
    Json(body): Json<SuppressRecipientInput>,
) -> ApiResult<(StatusCode, Json<RecipientSuppression>)> {
    let tenant_id = parse_tenant_id(&tenant_id)?;
    let reason = body.reason.unwrap_or_else(|| "opted_out".into());
    let row = state
        .store
        .suppress_recipient(auth.scope, tenant_id, &body.recipient, &reason)
        .await?;
    audit(
        &state,
        &auth,
        "recipient.suppress",
        "recipient",
        Some(row.recipient.clone()),
        Some(tenant_id),
        serde_json::json!({ "reason": row.reason }),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(row)))
}

async fn record_inbound_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<evolution_core::InstanceRateLimit>> {
    // It lifts the limit on unanswered messages, so an agent may not call it.
    crate::fleet::require_admin(&auth)?;
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    state
        .store
        .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
        .await?;
    let limit = state.store.record_inbound_reply(instance.id).await?;
    audit(
        &state,
        &auth,
        "instance.inbound_reply",
        "whatsapp_instance",
        Some(instance.id.to_string()),
        Some(instance.tenant_id),
        serde_json::json!({ "unreplied_outbound": limit.unreplied_outbound }),
    )
    .await?;
    Ok(Json(limit))
}

async fn get_rate_limit_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<evolution_core::InstanceRateLimit>> {
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    Ok(Json(
        state
            .store
            .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
            .await?,
    ))
}

async fn configure_rate_limit_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<ConfigureRateLimitInput>,
) -> ApiResult<Json<evolution_core::InstanceRateLimit>> {
    crate::fleet::require_admin(&auth)?;
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    let current = state
        .store
        .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
        .await?;
    let defaults = RateLimitDefaults {
        daily_cap: body.daily_cap.unwrap_or(current.daily_cap),
        min_recipient_cooldown_secs: body
            .min_recipient_cooldown_secs
            .unwrap_or(current.min_recipient_cooldown_secs),
        max_unreplied_outbound: body
            .max_unreplied_outbound
            .unwrap_or(current.max_unreplied_outbound),
        quiet_hours_start: body.quiet_hours_start.unwrap_or(current.quiet_hours_start),
        quiet_hours_end: body.quiet_hours_end.unwrap_or(current.quiet_hours_end),
        jitter_ms_min: body.jitter_ms_min.unwrap_or(current.jitter_ms_min),
        jitter_ms_max: body.jitter_ms_max.unwrap_or(current.jitter_ms_max),
    };
    if body.quiet_hours_start.is_some() || body.quiet_hours_end.is_some() {
        evolution_core::check_quiet_hours(defaults.quiet_hours_start, defaults.quiet_hours_end)?;
    }
    let updated = state
        .store
        .configure_instance_rate_limit(
            instance.id,
            &defaults,
            body.warmup_started_at.unwrap_or(current.warmup_started_at),
        )
        .await?;
    audit(
        &state,
        &auth,
        "instance.configure_rate_limits",
        "whatsapp_instance",
        Some(instance.id.to_string()),
        Some(instance.tenant_id),
        serde_json::json!({
            "daily_cap": updated.daily_cap,
            "warmup_started_at": updated.warmup_started_at,
            "min_recipient_cooldown_secs": updated.min_recipient_cooldown_secs,
            "max_unreplied_outbound": updated.max_unreplied_outbound,
            "quiet_hours_start": updated.quiet_hours_start,
            "quiet_hours_end": updated.quiet_hours_end
        }),
    )
    .await?;
    Ok(Json(updated))
}

async fn audit(
    state: &AppState,
    auth: &AuthContext,
    action: &str,
    resource_type: &str,
    resource_id: Option<String>,
    tenant_id: Option<TenantId>,
    details: serde_json::Value,
) -> ApiResult<()> {
    state
        .store
        .append_audit(auth, action, resource_type, resource_id, tenant_id, details)
        .await?;
    Ok(())
}

fn resolve_tenant_id(auth: &AuthContext, requested: Option<&str>) -> ApiResult<TenantId> {
    match (auth.scope.tenant_id(), requested) {
        (Some(scoped), Some(raw)) => {
            let parsed = parse_tenant_id(raw)?;
            if parsed != scoped {
                return Err(ApiError::forbidden());
            }
            Ok(scoped)
        }
        (Some(scoped), None) => Ok(scoped),
        (None, Some(raw)) => parse_tenant_id(raw),
        (None, None) => Err(ApiError::bad_request(
            "tenant_id is required for overseer campaign and calendar writes",
        )),
    }
}

fn parse_tenant_id(raw: &str) -> ApiResult<TenantId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("tenant_id must be a UUID"))
}

fn parse_instance_id(raw: &str) -> ApiResult<InstanceId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("instance_id must be a UUID"))
}

fn parse_campaign_id(raw: &str) -> ApiResult<CampaignId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("campaign_id must be a UUID"))
}

fn parse_slot_id(raw: &str) -> ApiResult<CalendarSlotId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("slot_id must be a UUID"))
}
