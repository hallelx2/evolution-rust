//! Fleet onboarding, pause/resume, breaker reset, kill-switch, and overview.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use evolution_core::{
    warmup_daily_cap, warmup_day, AuthContext, CoreError, InstanceId, InstanceRateLimit,
    RateLimitDefaults, StagedSendStatus, TenantId, WhatsAppInstance,
};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::AppState;

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/api/fleet/overview", get(fleet_overview))
        .route("/api/fleet/kill-switch", post(kill_switch))
        .route("/api/instances/{instance_id}/pause", post(pause_instance))
        .route("/api/instances/{instance_id}/resume", post(resume_instance))
        .route(
            "/api/instances/{instance_id}/breaker/reset",
            post(reset_breaker),
        )
        .route(
            "/api/instances/{instance_id}/heartbeat",
            get(instance_heartbeat),
        )
        .route(
            "/api/instances/{instance_id}/stage-send",
            post(stage_send_route),
        )
        .route(
            "/api/instances/{instance_id}/recipient-state",
            get(recipient_state),
        )
}

#[derive(Deserialize)]
pub(crate) struct CreateInstanceBody {
    tenant_id: Option<String>,
    name: String,
    engine_name: Option<String>,
}

pub(crate) async fn create_instance_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<CreateInstanceBody>,
) -> ApiResult<(StatusCode, Json<WhatsAppInstance>)> {
    require_admin(&auth)?;
    let tenant_id = resolve_tenant(&auth, body.tenant_id.as_deref())?;
    let engine_kind = state.engine.kind();
    let chosen = body
        .engine_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let engine_name = chosen.map_or_else(|| slug_engine_name(&body.name), ToOwned::to_owned);
    let create = |engine_name: String| {
        let (store, name) = (&state.store, &body.name);
        async move {
            store
                .create_instance(auth.scope, tenant_id, name, &engine_name, engine_kind)
                .await
        }
    };
    let instance = match create(engine_name.clone()).await {
        // Another line has the same display name. The caller did not pick this
        // engine name, so pick a free one instead of refusing.
        Err(CoreError::Conflict(_)) if chosen.is_none() => {
            let unique = uuid::Uuid::new_v4().simple().to_string();
            create(format!("{engine_name}-{}", &unique[..8])).await?
        }
        other => other?,
    };
    state.engine_ready(&instance.engine_name).await;
    state
        .store
        .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
        .await?;
    state
        .store
        .append_audit(
            &auth,
            "instance.create",
            "whatsapp_instance",
            Some(instance.id.to_string()),
            Some(instance.tenant_id),
            serde_json::json!({
                "name": instance.name,
                "engine_name": instance.engine_name,
                "engine_kind": instance.engine_kind,
                "instance_id": instance.id
            }),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(instance)))
}

#[derive(Serialize)]
struct FleetOverview {
    connected: i64,
    reconnecting: i64,
    paused: i64,
    tripped: i64,
    sent_today: i64,
    /// `None` when at least one number has no limit today.
    warmup_cap_total: Option<i64>,
    open_breakers: i64,
    awaiting_approvals: i64,
    instances: Vec<FleetInstanceRow>,
}

#[derive(Serialize)]
struct FleetInstanceRow {
    instance: WhatsAppInstance,
    health: String,
    warmup_day: Option<i64>,
    warmup_tier: Option<String>,
    daily_cap: Option<i64>,
    effective_cap: Option<i64>,
    sent_today: i64,
    paused: bool,
    circuit_open: bool,
    unreplied_outbound: i64,
    max_unreplied_outbound: i64,
    heartbeat: Vec<i64>,
    timezone: String,
}

async fn fleet_overview(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<FleetOverview>> {
    let instances = state.store.list_instances(auth.scope, None).await?;
    let now = Utc::now();
    let mut rows = Vec::with_capacity(instances.len());
    let mut connected = 0;
    let mut reconnecting = 0;
    let mut paused = 0;
    let mut tripped = 0;
    let mut sent_today = 0;
    let mut warmup_cap_total = Some(0);
    let mut open_breakers = 0;

    for instance in instances {
        let status = state
            .engine
            .instance_status(&instance.engine_name)
            .await
            .ok()
            .map(|item| item.state)
            .unwrap_or_else(|| instance.status.clone());
        let limit = state
            .store
            .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
            .await?;
        let health = health_label(&status, &limit);
        match health.as_str() {
            "connected" => connected += 1,
            "paused" => paused += 1,
            "tripped" => tripped += 1,
            _ => reconnecting += 1,
        }
        if limit.circuit_open {
            open_breakers += 1;
        }
        let day = limit.warmup_started_at.map(|start| warmup_day(start, now));
        let effective = warmup_daily_cap(limit.warmup_started_at, now, limit.daily_cap);
        let sent = if limit.sent_on_date.as_deref() == Some(&utc_today(now)) {
            limit.sent_count
        } else {
            0
        };
        sent_today += sent;
        warmup_cap_total = warmup_cap_total.zip(effective).map(|(sum, cap)| sum + cap);
        let heartbeat = state.store.heartbeat_hours(instance.id, now).await?;
        rows.push(FleetInstanceRow {
            instance,
            health,
            warmup_day: day,
            warmup_tier: day.map(warmup_tier),
            daily_cap: limit.daily_cap,
            effective_cap: effective,
            sent_today: sent,
            paused: limit.paused,
            circuit_open: limit.circuit_open,
            unreplied_outbound: limit.unreplied_outbound,
            max_unreplied_outbound: limit.max_unreplied_outbound,
            heartbeat,
            timezone: limit.timezone,
        });
    }

    let awaiting = state
        .store
        .list_staged_sends(auth.scope, Some(StagedSendStatus::Draft))
        .await?
        .len() as i64
        + state
            .store
            .list_campaigns(auth.scope, None)
            .await?
            .into_iter()
            .filter(|campaign| {
                campaign.status.as_str() == "draft" && campaign.submitted_for_approval
            })
            .count() as i64
        + state
            .store
            .get_calendar(auth.scope, None, None, None)
            .await?
            .into_iter()
            .filter(|slot| slot.status.as_str() == "drafted")
            .count() as i64;

    Ok(Json(FleetOverview {
        connected,
        reconnecting,
        paused,
        tripped,
        sent_today,
        warmup_cap_total,
        open_breakers,
        awaiting_approvals: awaiting,
        instances: rows,
    }))
}

#[derive(Deserialize)]
struct KillSwitchBody {
    paused: bool,
    instance_id: Option<String>,
}

#[derive(Serialize)]
struct KillSwitchResponse {
    paused: bool,
    updated: Vec<InstanceRateLimit>,
}

async fn kill_switch(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<KillSwitchBody>,
) -> ApiResult<Json<KillSwitchResponse>> {
    require_admin(&auth)?;
    let mut updated = Vec::new();
    if let Some(raw) = body.instance_id.as_deref() {
        let instance_id = parse_instance_id(raw)?;
        let instance = state.store.get_instance(auth.scope, instance_id).await?;
        state
            .store
            .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
            .await?;
        let limit = if body.paused {
            state
                .store
                .pause_instance_sending(instance.id, "kill-switch")
                .await?
        } else {
            state.store.resume_instance_sending(instance.id).await?
        };
        audit_instance(
            &state,
            &auth,
            if body.paused {
                "fleet.kill_switch.pause"
            } else {
                "fleet.kill_switch.resume"
            },
            &instance,
            serde_json::json!({ "paused": body.paused, "instance_id": instance.id }),
        )
        .await?;
        updated.push(limit);
    } else {
        if !auth.scope.is_overseer() && body.paused {
            // TenantAdmin may pause every instance in their tenant.
        }
        if !auth.scope.is_overseer() && auth.scope.tenant_id().is_none() {
            return Err(ApiError::forbidden());
        }
        if body.instance_id.is_none()
            && !auth.scope.is_overseer()
            && auth.scope.tenant_id().is_none()
        {
            return Err(ApiError::forbidden());
        }
        let instances = state.store.list_instances(auth.scope, None).await?;
        for instance in instances {
            state
                .store
                .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
                .await?;
            let limit = if body.paused {
                state
                    .store
                    .pause_instance_sending(instance.id, "kill-switch")
                    .await?
            } else {
                match state.store.resume_instance_sending(instance.id).await {
                    Ok(limit) => limit,
                    Err(_) => state.store.get_instance_rate_limit(instance.id).await?,
                }
            };
            updated.push(limit);
        }
        state
            .store
            .append_audit(
                &auth,
                if body.paused {
                    "fleet.kill_switch.pause"
                } else {
                    "fleet.kill_switch.resume"
                },
                "fleet",
                None,
                auth.scope.tenant_id(),
                serde_json::json!({ "paused": body.paused, "count": updated.len() }),
            )
            .await?;
    }
    Ok(Json(KillSwitchResponse {
        paused: body.paused,
        updated,
    }))
}

async fn pause_instance(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<InstanceRateLimit>> {
    mutate_pause(&state, &auth, &instance_id, true).await
}

async fn resume_instance(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<InstanceRateLimit>> {
    mutate_pause(&state, &auth, &instance_id, false).await
}

async fn mutate_pause(
    state: &AppState,
    auth: &AuthContext,
    instance_id: &str,
    paused: bool,
) -> ApiResult<Json<InstanceRateLimit>> {
    require_admin(auth)?;
    let instance_id = parse_instance_id(instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    state
        .store
        .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
        .await?;
    let limit = if paused {
        state
            .store
            .pause_instance_sending(instance.id, "operator pause")
            .await?
    } else {
        state.store.resume_instance_sending(instance.id).await?
    };
    audit_instance(
        state,
        auth,
        if paused {
            "instance.pause"
        } else {
            "instance.resume"
        },
        &instance,
        serde_json::json!({ "paused": paused, "instance_id": instance.id }),
    )
    .await?;
    Ok(Json(limit))
}

async fn reset_breaker(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<InstanceRateLimit>> {
    require_admin(&auth)?;
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    state
        .store
        .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
        .await?;
    let limit = state.store.reset_instance_breaker(instance.id).await?;
    audit_instance(
        &state,
        &auth,
        "instance.breaker.reset",
        &instance,
        serde_json::json!({ "instance_id": instance.id }),
    )
    .await?;
    Ok(Json(limit))
}

/// Tells a setting left out (`None`, keep it) from one sent as `null`
/// (`Some(None)`, remove it).
pub(crate) fn null_is_a_value<'de, D, T>(input: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(input).map(Some)
}

#[derive(Deserialize)]
pub(crate) struct PatchRateLimitBody {
    #[serde(default, deserialize_with = "null_is_a_value")]
    daily_cap: Option<Option<i64>>,
    #[serde(default, deserialize_with = "null_is_a_value")]
    warmup_started_at: Option<Option<chrono::DateTime<Utc>>>,
    #[serde(default, deserialize_with = "null_is_a_value")]
    quiet_hours_start: Option<Option<i64>>,
    #[serde(default, deserialize_with = "null_is_a_value")]
    quiet_hours_end: Option<Option<i64>>,
    timezone: Option<String>,
}

pub(crate) async fn patch_rate_limits(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<PatchRateLimitBody>,
) -> ApiResult<Json<InstanceRateLimit>> {
    require_admin(&auth)?;
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    state
        .store
        .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
        .await?;
    let limit = state
        .store
        .patch_instance_rate_limits(
            instance.id,
            body.daily_cap,
            body.warmup_started_at,
            body.quiet_hours_start,
            body.quiet_hours_end,
            body.timezone.as_deref(),
        )
        .await?;
    audit_instance(
        &state,
        &auth,
        "instance.rate_limits.patch",
        &instance,
        serde_json::json!({
            "instance_id": instance.id,
            "daily_cap": limit.daily_cap,
            "warmup_started_at": limit.warmup_started_at,
            "quiet_hours_start": limit.quiet_hours_start,
            "quiet_hours_end": limit.quiet_hours_end,
            "timezone": limit.timezone
        }),
    )
    .await?;
    Ok(Json(limit))
}

async fn instance_heartbeat(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<Vec<i64>>> {
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    Ok(Json(
        state.store.heartbeat_hours(instance.id, Utc::now()).await?,
    ))
}

#[derive(Deserialize)]
struct StageSendBody {
    to: String,
    text: String,
}

async fn stage_send_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<StageSendBody>,
) -> ApiResult<(StatusCode, Json<evolution_core::StagedSend>)> {
    if body.to.trim().is_empty() || body.text.trim().is_empty() {
        return Err(ApiError::bad_request("to and text are required"));
    }
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    if state
        .store
        .recipient_is_opted_out(instance.tenant_id, &body.to)
        .await?
    {
        state
            .store
            .append_audit_with_outcome(
                &auth,
                "inbox.stage_send",
                "whatsapp_instance",
                Some(instance.id.to_string()),
                Some(instance.tenant_id),
                serde_json::json!({ "instance_id": instance.id, "to": body.to }),
                "blocked",
            )
            .await?;
        return Err(ApiError::conflict("recipient is opted out"));
    }
    let staged = state
        .store
        .insert_staged_send(
            &auth,
            instance.id,
            body.to.trim(),
            body.text.trim(),
            StagedSendStatus::Draft,
        )
        .await?;
    state
        .store
        .append_audit(
            &auth,
            "inbox.stage_send",
            "staged_send",
            Some(staged.id.to_string()),
            Some(staged.tenant_id),
            serde_json::json!({
                "instance_id": instance.id,
                "to": staged.to_jid,
                "status": "draft"
            }),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(staged)))
}

#[derive(Deserialize)]
struct RecipientQuery {
    recipient: String,
}

#[derive(Serialize)]
struct RecipientState {
    recipient: String,
    opted_out: bool,
    in_cooldown: bool,
    reason: Option<String>,
}

async fn recipient_state(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Query(query): Query<RecipientQuery>,
) -> ApiResult<Json<RecipientState>> {
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    let limit = state
        .store
        .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
        .await?;
    let suppression = state
        .store
        .get_recipient_suppression(instance.tenant_id, &query.recipient)
        .await?;
    let in_cooldown = state
        .store
        .recipient_in_cooldown(
            instance.tenant_id,
            &query.recipient,
            limit.min_recipient_cooldown_secs,
            Utc::now(),
        )
        .await?;
    Ok(Json(RecipientState {
        recipient: query.recipient,
        opted_out: suppression.as_ref().is_some_and(|row| row.opted_out),
        in_cooldown,
        reason: suppression.and_then(|row| row.reason),
    }))
}

pub(crate) fn require_admin(auth: &AuthContext) -> ApiResult<()> {
    if auth.scope.can_administer() {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

pub(crate) fn resolve_tenant(auth: &AuthContext, requested: Option<&str>) -> ApiResult<TenantId> {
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
        (None, None) => Err(ApiError::bad_request("tenant_id is required")),
    }
}

fn slug_engine_name(name: &str) -> String {
    let slug: String = name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .take(48)
        .collect();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        format!("line-{}", Utc::now().timestamp())
    } else {
        slug.to_string()
    }
}

fn health_label(engine_state: &str, limit: &InstanceRateLimit) -> String {
    if limit.circuit_open {
        "tripped".into()
    } else if limit.paused {
        "paused".into()
    } else if engine_state == "open" {
        "connected".into()
    } else {
        "reconnecting".into()
    }
}

fn warmup_tier(day: i64) -> String {
    match day {
        1..=3 => "T1".into(),
        4..=7 => "T2".into(),
        8..=14 => "T3".into(),
        _ => "T4".into(),
    }
}

fn utc_today(now: chrono::DateTime<Utc>) -> String {
    now.format("%Y-%m-%d").to_string()
}

async fn audit_instance(
    state: &AppState,
    auth: &AuthContext,
    action: &str,
    instance: &WhatsAppInstance,
    details: serde_json::Value,
) -> ApiResult<()> {
    state
        .store
        .append_audit(
            auth,
            action,
            "whatsapp_instance",
            Some(instance.id.to_string()),
            Some(instance.tenant_id),
            details,
        )
        .await?;
    Ok(())
}

fn parse_tenant_id(raw: &str) -> ApiResult<TenantId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("tenant_id must be a UUID"))
}

fn parse_instance_id(raw: &str) -> ApiResult<InstanceId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("instance_id must be a UUID"))
}
