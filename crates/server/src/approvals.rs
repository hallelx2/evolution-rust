//! Unified approval queue for staged sends, submitted campaigns, and drafted calendar slots.

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use evolution_core::{
    coefficient_of_variation, in_quiet_hours_tz, jaccard_similarity, render_spintax, AuthContext,
    CalendarSlotId, CampaignId, CoreError, RateLimitDefaults, StagedSendId, StagedSendStatus,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::outreach_routes;
use crate::AppState;

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/api/approvals", get(list_approvals))
        .route(
            "/api/approvals/{approval_id}/approve",
            post(approve_approval),
        )
        .route("/api/approvals/{approval_id}/reject", post(reject_approval))
        .route(
            "/api/approvals/{approval_id}/request-edit",
            post(request_edit_approval),
        )
        .route("/api/approvals/{approval_id}", get(get_approval_detail))
}

#[derive(Debug, Serialize)]
pub struct ApprovalItem {
    pub id: String,
    pub kind: &'static str,
    pub status: String,
    pub preview: String,
    pub tenant_id: String,
    pub created_at: String,
    pub instance_id: Option<String>,
    pub body: Option<String>,
    pub to_jid: Option<String>,
}

async fn list_approvals(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<Vec<ApprovalItem>>> {
    let mut items = Vec::new();

    for staged in state
        .store
        .list_staged_sends(auth.scope, Some(StagedSendStatus::Draft))
        .await?
    {
        items.push(ApprovalItem {
            id: staged.id.to_string(),
            kind: "staged_send",
            status: staged.status.as_str().to_string(),
            preview: format!("{} → {}", staged.to_jid, staged.body),
            tenant_id: staged.tenant_id.to_string(),
            created_at: staged.created_at.to_rfc3339(),
            instance_id: Some(staged.instance_id.to_string()),
            body: Some(staged.body),
            to_jid: Some(staged.to_jid),
        });
    }

    for campaign in state.store.list_campaigns(auth.scope, None).await? {
        if campaign.status.as_str() == "draft" && campaign.submitted_for_approval {
            items.push(ApprovalItem {
                id: campaign.id.to_string(),
                kind: "campaign",
                status: "pending".into(),
                preview: campaign.name,
                tenant_id: campaign.tenant_id.to_string(),
                created_at: campaign.created_at.to_rfc3339(),
                instance_id: Some(campaign.instance_id.to_string()),
                body: None,
                to_jid: None,
            });
        }
    }

    for slot in state
        .store
        .get_calendar(auth.scope, None, None, None)
        .await?
    {
        if slot.status.as_str() == "drafted" {
            items.push(ApprovalItem {
                id: slot.id.to_string(),
                kind: "calendar_slot",
                status: slot.status.as_str().to_string(),
                preview: slot.title,
                tenant_id: slot.tenant_id.to_string(),
                created_at: slot.created_at.to_rfc3339(),
                instance_id: Some(slot.instance_id.to_string()),
                body: slot.body.clone(),
                to_jid: Some(slot.recipient.clone()),
            });
        }
    }

    items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    Ok(Json(items))
}

async fn approve_approval(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(approval_id): Path<String>,
) -> ApiResult<Json<ApprovalItem>> {
    if !auth.scope.can_administer() {
        return Err(ApiError::forbidden());
    }
    decide(&state, &auth, &approval_id, true).await
}

async fn reject_approval(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(approval_id): Path<String>,
) -> ApiResult<Json<ApprovalItem>> {
    if !auth.scope.can_administer() {
        return Err(ApiError::forbidden());
    }
    decide(&state, &auth, &approval_id, false).await
}

async fn decide(
    state: &AppState,
    auth: &AuthContext,
    approval_id: &str,
    approve: bool,
) -> ApiResult<Json<ApprovalItem>> {
    let parsed = Uuid::parse_str(approval_id)
        .map_err(|_| ApiError::bad_request("approval_id must be a UUID"))?;

    match state
        .store
        .get_staged_send(auth.scope, StagedSendId::from(parsed))
        .await
    {
        Ok(staged) => {
            let next = if approve {
                StagedSendStatus::Approved
            } else {
                StagedSendStatus::Rejected
            };
            let updated = state
                .store
                .set_staged_send_status(auth.scope, staged.id, StagedSendStatus::Draft, next)
                .await?;
            audit(
                state,
                auth,
                if approve {
                    "approval.staged_send.approve"
                } else {
                    "approval.staged_send.reject"
                },
                "staged_send",
                updated.id.to_string(),
                updated.tenant_id,
            )
            .await?;
            return Ok(Json(ApprovalItem {
                id: updated.id.to_string(),
                kind: "staged_send",
                status: updated.status.as_str().to_string(),
                preview: format!("{} → {}", updated.to_jid, updated.body),
                tenant_id: updated.tenant_id.to_string(),
                created_at: updated.created_at.to_rfc3339(),
                instance_id: Some(updated.instance_id.to_string()),
                body: Some(updated.body),
                to_jid: Some(updated.to_jid),
            }));
        }
        Err(CoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }

    match state
        .store
        .get_campaign(auth.scope, CampaignId::from(parsed))
        .await
    {
        Ok(campaign) => {
            let updated = if approve {
                outreach_routes::approve_campaign(state, auth, campaign.id).await?
            } else {
                let rejected = state
                    .store
                    .reject_campaign_submission(auth.scope, campaign.id)
                    .await?;
                audit(
                    state,
                    auth,
                    "approval.campaign.reject",
                    "campaign",
                    rejected.id.to_string(),
                    rejected.tenant_id,
                )
                .await?;
                rejected
            };
            return Ok(Json(ApprovalItem {
                id: updated.id.to_string(),
                kind: "campaign",
                status: updated.status.as_str().to_string(),
                preview: updated.name,
                tenant_id: updated.tenant_id.to_string(),
                created_at: updated.created_at.to_rfc3339(),
                instance_id: Some(updated.instance_id.to_string()),
                body: None,
                to_jid: None,
            }));
        }
        Err(CoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }

    match state
        .store
        .get_calendar_slot(auth.scope, CalendarSlotId::from(parsed))
        .await
    {
        Ok(slot) => {
            let updated = if approve {
                outreach_routes::approve_calendar_slot(state, auth, slot.id).await?
            } else {
                let rejected = state
                    .store
                    .reject_calendar_slot(auth.scope, slot.id)
                    .await?;
                audit(
                    state,
                    auth,
                    "approval.calendar.reject",
                    "calendar_slot",
                    rejected.id.to_string(),
                    rejected.tenant_id,
                )
                .await?;
                rejected
            };
            return Ok(Json(ApprovalItem {
                id: updated.id.to_string(),
                kind: "calendar_slot",
                status: updated.status.as_str().to_string(),
                preview: updated.title,
                tenant_id: updated.tenant_id.to_string(),
                created_at: updated.created_at.to_rfc3339(),
                instance_id: Some(updated.instance_id.to_string()),
                body: updated.body,
                to_jid: Some(updated.recipient),
            }));
        }
        Err(CoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }

    Err(ApiError::not_found())
}

#[derive(Deserialize)]
struct RequestEditBody {
    note: String,
}

async fn request_edit_approval(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(approval_id): Path<String>,
    Json(body): Json<RequestEditBody>,
) -> ApiResult<Json<ApprovalItem>> {
    if !auth.scope.can_administer() {
        return Err(ApiError::forbidden());
    }
    let parsed = Uuid::parse_str(&approval_id)
        .map_err(|_| ApiError::bad_request("approval_id must be a UUID"))?;

    match state
        .store
        .get_staged_send(auth.scope, StagedSendId::from(parsed))
        .await
    {
        Ok(staged) => {
            let updated = state
                .store
                .request_staged_send_edit(auth.scope, staged.id, &body.note)
                .await?;
            audit(
                &state,
                &auth,
                "approval.staged_send.request_edit",
                "staged_send",
                updated.id.to_string(),
                updated.tenant_id,
            )
            .await?;
            return Ok(Json(ApprovalItem {
                id: updated.id.to_string(),
                kind: "staged_send",
                status: updated.status.as_str().to_string(),
                preview: format!("{} → {}", updated.to_jid, updated.body),
                tenant_id: updated.tenant_id.to_string(),
                created_at: updated.created_at.to_rfc3339(),
                instance_id: Some(updated.instance_id.to_string()),
                body: Some(updated.body),
                to_jid: Some(updated.to_jid),
            }));
        }
        Err(CoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }

    match state
        .store
        .get_campaign(auth.scope, CampaignId::from(parsed))
        .await
    {
        Ok(campaign) => {
            let updated = state
                .store
                .request_campaign_edit(auth.scope, campaign.id, &body.note)
                .await?;
            audit(
                &state,
                &auth,
                "approval.campaign.request_edit",
                "campaign",
                updated.id.to_string(),
                updated.tenant_id,
            )
            .await?;
            return Ok(Json(ApprovalItem {
                id: updated.id.to_string(),
                kind: "campaign",
                status: updated.status.as_str().to_string(),
                preview: updated.name,
                tenant_id: updated.tenant_id.to_string(),
                created_at: updated.created_at.to_rfc3339(),
                instance_id: Some(updated.instance_id.to_string()),
                body: None,
                to_jid: None,
            }));
        }
        Err(CoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }

    match state
        .store
        .get_calendar_slot(auth.scope, CalendarSlotId::from(parsed))
        .await
    {
        Ok(slot) => {
            let updated = state
                .store
                .request_calendar_edit(auth.scope, slot.id, &body.note)
                .await?;
            audit(
                &state,
                &auth,
                "approval.calendar.request_edit",
                "calendar_slot",
                updated.id.to_string(),
                updated.tenant_id,
            )
            .await?;
            return Ok(Json(ApprovalItem {
                id: updated.id.to_string(),
                kind: "calendar_slot",
                status: updated.status.as_str().to_string(),
                preview: updated.title,
                tenant_id: updated.tenant_id.to_string(),
                created_at: updated.created_at.to_rfc3339(),
                instance_id: Some(updated.instance_id.to_string()),
                body: updated.body,
                to_jid: Some(updated.recipient),
            }));
        }
        Err(CoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }

    Err(ApiError::not_found())
}

#[derive(Serialize)]
struct ApprovalDetail {
    #[serde(flatten)]
    item: ApprovalItem,
    spintax_preview: Option<String>,
    variants: Vec<String>,
    warmup_day: Option<i64>,
    warmup_cap: Option<i64>,
    risk: RiskMeters,
}

#[derive(Serialize)]
struct RiskMeters {
    content_similarity: f64,
    hourly_velocity: i64,
    cadence_cv: Option<f64>,
    one_way_ratio: f64,
    quiet_hours: bool,
    cooldown: bool,
}

async fn get_approval_detail(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(approval_id): Path<String>,
) -> ApiResult<Json<ApprovalDetail>> {
    let items = list_approvals(State(state.clone()), auth).await?.0;
    let item = items
        .into_iter()
        .find(|item| item.id == approval_id)
        .ok_or_else(ApiError::not_found)?;
    let body = item.body.clone().or(item.preview.clone().into());
    let mut variants = Vec::new();
    let mut spintax_preview = None;
    if let Some(template) = body.as_deref() {
        if template.contains('{') {
            spintax_preview = Some(render_spintax(template, &item.id));
            for seed in 0..3 {
                variants.push(render_spintax(template, &format!("{}:{seed}", item.id)));
            }
        }
    }
    let mut risk = RiskMeters {
        content_similarity: 0.0,
        hourly_velocity: 0,
        cadence_cv: None,
        one_way_ratio: 0.0,
        quiet_hours: false,
        cooldown: false,
    };
    let mut warmup_day = None;
    let mut warmup_cap = None;
    if let Some(instance_raw) = item.instance_id.as_deref() {
        if let Ok(instance_id) = instance_raw.parse() {
            let instance = state.store.get_instance(auth.scope, instance_id).await?;
            let limit = state
                .store
                .ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
                .await?;
            let now = Utc::now();
            warmup_day = Some(evolution_core::warmup_day(limit.warmup_started_at, now));
            warmup_cap = Some(evolution_core::warmup_daily_cap(
                limit.warmup_started_at,
                now,
                limit.daily_cap,
            ));
            let recent = state
                .store
                .list_recent_sends(instance.id, now - Duration::hours(6))
                .await?;
            if let Some(candidate) = body.as_deref() {
                risk.content_similarity = recent
                    .iter()
                    .map(|sample| jaccard_similarity(&sample.normalized_body, candidate))
                    .fold(0.0, f64::max);
            }
            risk.hourly_velocity = recent
                .iter()
                .filter(|sample| sample.sent_at >= now - Duration::hours(1))
                .count() as i64;
            if recent.len() >= 2 {
                let mut gaps = Vec::new();
                for pair in recent.windows(2) {
                    gaps.push((pair[1].sent_at - pair[0].sent_at).num_seconds() as f64);
                }
                risk.cadence_cv = coefficient_of_variation(&gaps);
            }
            let denom = (limit.unreplied_outbound + 1) as f64;
            risk.one_way_ratio = limit.unreplied_outbound as f64 / denom;
            risk.quiet_hours = in_quiet_hours_tz(
                now,
                limit.quiet_hours_start,
                limit.quiet_hours_end,
                &limit.timezone,
            );
            if let Some(to) = item.to_jid.as_deref() {
                risk.cooldown = state
                    .store
                    .recipient_in_cooldown(
                        instance.tenant_id,
                        to,
                        limit.min_recipient_cooldown_secs,
                        now,
                    )
                    .await?;
            }
        }
    }
    Ok(Json(ApprovalDetail {
        item,
        spintax_preview,
        variants,
        warmup_day,
        warmup_cap,
        risk,
    }))
}

async fn audit(
    state: &AppState,
    auth: &AuthContext,
    action: &str,
    resource_type: &str,
    resource_id: String,
    tenant_id: evolution_core::TenantId,
) -> ApiResult<()> {
    state
        .store
        .append_audit(
            auth,
            action,
            resource_type,
            Some(resource_id),
            Some(tenant_id),
            serde_json::json!({}),
        )
        .await?;
    Ok(())
}
