//! Automation rules over HTTP, and the loop that runs them.

use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::Utc;
use evolution_core::{AuthContext, AutomationRule, AutomationRuleId, RuleInput};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::warn;

use crate::error::{ApiError, ApiResult};
use crate::fleet::resolve_tenant;
use crate::routes::resolve_instance;
use crate::AppState;

const BATCH: i64 = 100;
/// A message wakes the loop at once. This covers retries and restarts.
const POLL: Duration = Duration::from_secs(5);

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/api/automations", get(list).post(create))
        .route(
            "/api/automations/{rule_id}",
            get(show).put(update).delete(remove),
        )
        .route(
            "/api/instances/{instance_id}/auto-send",
            put(set_auto_send).get(auto_send),
        )
}

/// One loop, so two messages from one contact are never handled at once.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        loop {
            match state.store.run_automations(BATCH, Utc::now()).await {
                Ok(0) => {}
                Ok(done) => {
                    state.deliveries.notify_one();
                    if done as i64 == BATCH {
                        continue;
                    }
                }
                Err(err) => warn!("automations could not run: {err}"),
            }
            tokio::select! {
                () = state.automations.notified() => {}
                () = tokio::time::sleep(POLL) => {}
            }
        }
    });
}

#[derive(Deserialize)]
struct TenantQuery {
    tenant_id: Option<String>,
}

#[derive(Deserialize)]
struct CreateRule {
    tenant_id: Option<String>,
    #[serde(flatten)]
    rule: RuleInput,
}

fn rule_id(raw: &str) -> ApiResult<AutomationRuleId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("rule_id must be a UUID"))
}

async fn list(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<TenantQuery>,
) -> ApiResult<Json<Vec<AutomationRule>>> {
    let tenant = resolve_tenant(&auth, query.tenant_id.as_deref())?;
    Ok(Json(
        state
            .store
            .list_automation_rules(auth.scope, tenant)
            .await?,
    ))
}

async fn show(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<String>,
) -> ApiResult<Json<AutomationRule>> {
    let id = rule_id(&id)?;
    Ok(Json(state.store.get_automation_rule(auth.scope, id).await?))
}

async fn create(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<CreateRule>,
) -> ApiResult<(StatusCode, Json<AutomationRule>)> {
    let tenant = resolve_tenant(&auth, body.tenant_id.as_deref())?;
    let created = state
        .store
        .create_automation_rule(auth.scope, tenant, &body.rule);
    let rule = created.await?;
    audit(&state, &auth, "automation.create", &rule).await?;
    Ok((StatusCode::CREATED, Json(rule)))
}

async fn update(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<String>,
    Json(body): Json<RuleInput>,
) -> ApiResult<Json<AutomationRule>> {
    let id = rule_id(&id)?;
    let updated = state.store.update_automation_rule(auth.scope, id, &body);
    let rule = updated.await?;
    audit(&state, &auth, "automation.update", &rule).await?;
    Ok(Json(rule))
}

async fn remove(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = rule_id(&id)?;
    let rule = state.store.delete_automation_rule(auth.scope, id).await?;
    audit(&state, &auth, "automation.delete", &rule).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn audit(
    state: &AppState,
    auth: &AuthContext,
    action: &str,
    rule: &AutomationRule,
) -> ApiResult<()> {
    let entry = state.store.append_audit(
        auth,
        action,
        "automation_rule",
        Some(rule.id.to_string()),
        Some(rule.tenant_id),
        json!({
            "instance_id": rule.instance_id,
            "name": rule.name,
            "enabled": rule.enabled,
            "when": rule.when,
            "then": rule.then,
        }),
    );
    entry.await?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct AutoSend {
    enabled: bool,
}

async fn auto_send(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<String>,
) -> ApiResult<Json<AutoSend>> {
    let instance = resolve_instance(&state, &auth, &id).await?;
    let enabled = state.store.auto_send_policy(auth.scope, instance.id);
    Ok(Json(AutoSend {
        enabled: enabled.await?,
    }))
}

/// Lets MCP sends and automation replies on this number skip approval.
async fn set_auto_send(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<String>,
    Json(body): Json<AutoSend>,
) -> ApiResult<Json<AutoSend>> {
    if !auth.scope.can_administer() {
        return Err(ApiError::forbidden());
    }
    let instance = resolve_instance(&state, &auth, &id).await?;
    let policy = state
        .store
        .set_auto_send_policy(auth.scope, instance.id, body.enabled);
    policy.await?;
    let entry = state.store.append_audit(
        &auth,
        "instance.auto_send",
        "whatsapp_instance",
        Some(instance.id.to_string()),
        Some(instance.tenant_id),
        json!({ "enabled": body.enabled }),
    );
    entry.await?;
    Ok(Json(body))
}
