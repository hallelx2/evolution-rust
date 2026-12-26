//! Unified approval queue for staged sends, submitted campaigns, and drafted calendar slots.

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use evolution_core::{
    AuthContext, CalendarSlotId, CampaignId, CoreError, StagedSendId, StagedSendStatus,
};
use serde::Serialize;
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
}

#[derive(Debug, Serialize)]
pub struct ApprovalItem {
    pub id: String,
    pub kind: &'static str,
    pub status: String,
    pub preview: String,
    pub tenant_id: String,
    pub created_at: String,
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
    decide(&state, &auth, &approval_id, true).await
}

async fn reject_approval(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(approval_id): Path<String>,
) -> ApiResult<Json<ApprovalItem>> {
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
            }));
        }
        Err(CoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }

    Err(ApiError::not_found())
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
