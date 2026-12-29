use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use evolution_core::{
    AuthContext, AuthScope, Chat, InstanceId, InstanceStatus, Message, Organization,
    SendTextRequest, SentMessage, Tenant, TenantId, WhatsAppInstance,
};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use crate::error::{ApiError, ApiResult};
use crate::AppState;

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/api/me", get(me))
        .route("/api/organization", get(get_organization))
        .route("/api/tenants", get(list_tenants).post(create_tenant))
        .route("/api/tenants/{tenant_id}", get(get_tenant))
        .route(
            "/api/tenants/{tenant_id}/instances",
            get(list_tenant_instances).post(create_instance),
        )
        .route(
            "/api/instances",
            get(list_instances).post(crate::fleet::create_instance_route),
        )
        .route("/api/fleet/status", get(fleet_status))
        .route("/api/instances/{instance_id}", get(get_instance))
        .route("/api/instances/{instance_id}/status", get(instance_status))
        .route("/api/instances/{instance_id}/chats", get(list_chats))
        .route(
            "/api/instances/{instance_id}/messages",
            get(get_messages).post(send_text),
        )
        .route("/api/audit-logs", get(list_audit_logs))
        .route("/api/tokens", get(list_tokens).post(issue_token))
        .route("/api/tokens/{token_id}/revoke", post(revoke_token))
}

pub fn public_router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/api/bootstrap", get(setup_state).post(bootstrap))
        .route("/mcp", get(mcp_method_not_allowed))
        .route("/mcp/", get(mcp_method_not_allowed))
}

async fn mcp_method_not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "evolution-server",
    })
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    service: &'static str,
}

#[derive(Serialize)]
struct MeResponse {
    token_id: String,
    scope: AuthScope,
}

async fn me(auth: AuthContext) -> Json<MeResponse> {
    Json(MeResponse {
        token_id: auth.token_id.to_string(),
        scope: auth.scope,
    })
}

async fn get_organization(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<Organization>> {
    Ok(Json(state.store.get_organization(auth.scope).await?))
}

async fn list_tenants(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<Vec<Tenant>>> {
    Ok(Json(state.store.list_tenants(auth.scope).await?))
}

#[derive(Deserialize)]
struct CreateTenantRequest {
    name: String,
}

async fn create_tenant(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<CreateTenantRequest>,
) -> ApiResult<(StatusCode, Json<Tenant>)> {
    let tenant = state.store.create_tenant(auth.scope, &body.name).await?;
    state
        .store
        .append_audit(
            &auth,
            "tenant.create",
            "tenant",
            Some(tenant.id.to_string()),
            Some(tenant.id),
            serde_json::json!({ "name": tenant.name }),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(tenant)))
}

async fn get_tenant(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(tenant_id): Path<String>,
) -> ApiResult<Json<Tenant>> {
    let tenant_id = parse_tenant_id(&tenant_id)?;
    Ok(Json(state.store.get_tenant(auth.scope, tenant_id).await?))
}

async fn list_instances(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<Vec<WhatsAppInstance>>> {
    Ok(Json(state.store.list_instances(auth.scope, None).await?))
}

async fn fleet_status(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<std::collections::HashMap<String, InstanceStatus>>> {
    let instances = state.store.list_instances(auth.scope, None).await?;
    let mut tasks = tokio::task::JoinSet::new();
    for instance in instances {
        let engine = state.engine.clone();
        tasks.spawn(async move {
            let status = engine
                .instance_status(&instance.engine_name)
                .await
                .unwrap_or(InstanceStatus {
                    instance_name: instance.engine_name.clone(),
                    state: instance.status.clone(),
                });
            (instance.id.to_string(), status)
        });
    }
    let mut statuses = std::collections::HashMap::with_capacity(tasks.len());
    while let Some(result) = tasks.join_next().await {
        let (id, status) =
            result.map_err(|err| crate::error::ApiError::internal(err.to_string()))?;
        statuses.insert(id, status);
    }
    Ok(Json(statuses))
}

async fn list_tenant_instances(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(tenant_id): Path<String>,
) -> ApiResult<Json<Vec<WhatsAppInstance>>> {
    let tenant_id = parse_tenant_id(&tenant_id)?;
    Ok(Json(
        state
            .store
            .list_instances(auth.scope, Some(tenant_id))
            .await?,
    ))
}

#[derive(Deserialize)]
struct CreateInstanceRequest {
    name: String,
    engine_name: String,
}

async fn create_instance(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(tenant_id): Path<String>,
    Json(body): Json<CreateInstanceRequest>,
) -> ApiResult<(StatusCode, Json<WhatsAppInstance>)> {
    let tenant_id = parse_tenant_id(&tenant_id)?;
    let instance = state
        .store
        .create_instance(
            auth.scope,
            tenant_id,
            &body.name,
            &body.engine_name,
            state.engine.kind(),
        )
        .await?;
    state.engine_ready(&instance.engine_name).await;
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
                "engine_name": instance.engine_name
            }),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(instance)))
}

async fn get_instance(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<WhatsAppInstance>> {
    let instance_id = parse_instance_id(&instance_id)?;
    Ok(Json(
        state.store.get_instance(auth.scope, instance_id).await?,
    ))
}

async fn instance_status(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<InstanceStatus>> {
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    let status = state
        .engine
        .instance_status(&instance.engine_name)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(status))
}

async fn list_chats(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<Vec<Chat>>> {
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    let chats = state
        .engine
        .list_chats(&instance.engine_name)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(chats))
}

#[derive(Deserialize)]
struct MessagesQuery {
    chat_id: String,
}

async fn get_messages(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> ApiResult<Json<Vec<Message>>> {
    if query.chat_id.trim().is_empty() {
        return Err(ApiError::bad_request("chat_id is required"));
    }
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    let messages = state
        .engine
        .get_messages(&instance.engine_name, &query.chat_id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(messages))
}

#[derive(Deserialize)]
struct SendTextBody {
    to: String,
    text: String,
}

async fn send_text(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<SendTextBody>,
) -> ApiResult<(StatusCode, Json<SentMessage>)> {
    if body.to.trim().is_empty() || body.text.trim().is_empty() {
        return Err(ApiError::bad_request("to and text are required"));
    }
    if auth.scope.is_instance_agent() {
        return Err(ApiError::forbidden());
    }
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    crate::actions::require_sendable(&state, &instance, &body.to).await?;
    let sent = state
        .engine
        .send_text(
            &instance.engine_name,
            SendTextRequest {
                to: body.to,
                text: body.text,
            },
        )
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .append_audit(
            &auth,
            "message.send_text",
            "whatsapp_instance",
            Some(instance.id.to_string()),
            Some(instance.tenant_id),
            serde_json::json!({
                "chat_id": sent.chat_id,
                "message_id": sent.id
            }),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(sent)))
}

#[derive(Deserialize)]
struct AuditLogQuery {
    tenant_id: Option<String>,
    outcome: Option<String>,
    action: Option<String>,
    instance_id: Option<String>,
    limit: Option<u32>,
    before: Option<String>,
}

async fn list_audit_logs(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<AuditLogQuery>,
) -> ApiResult<Json<Vec<evolution_core::AuditLog>>> {
    let filter = evolution_core::AuditLogFilter {
        tenant_id: query
            .tenant_id
            .as_deref()
            .map(parse_tenant_id)
            .transpose()?,
        outcome: query.outcome,
        action: query.action,
        instance_id: query
            .instance_id
            .as_deref()
            .map(parse_instance_id)
            .transpose()?,
        page: evolution_core::Page {
            limit: query.limit,
            before: query.before,
        },
    };
    Ok(Json(
        state
            .store
            .list_audit_logs_filtered(auth.scope, &filter)
            .await?,
    ))
}

async fn list_tokens(
    State(state): State<AppState>,
    auth: AuthContext,
) -> ApiResult<Json<Vec<evolution_core::TokenMetadata>>> {
    Ok(Json(state.store.list_tokens(auth.scope).await?))
}

async fn revoke_token(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(token_id): Path<String>,
) -> ApiResult<Json<evolution_core::TokenMetadata>> {
    let token_id = token_id
        .parse()
        .map_err(|_| ApiError::bad_request("token_id must be a UUID"))?;
    let revoked = state
        .store
        .revoke_token_for_caller(auth.scope, token_id)
        .await?;
    state
        .store
        .append_audit(
            &auth,
            "token.revoke",
            "scoped_token",
            Some(revoked.id.to_string()),
            revoked.scope.tenant_id(),
            serde_json::json!({ "name": revoked.name, "prefix": revoked.token_prefix }),
        )
        .await?;
    Ok(Json(revoked))
}

#[derive(Deserialize)]
struct IssueTokenRequest {
    scope: String,
    tenant_id: Option<String>,
    instance_id: Option<String>,
    name: Option<String>,
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Serialize)]
struct IssueTokenResponse {
    token_id: String,
    token: String,
    scope: AuthScope,
}

async fn issue_token(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<IssueTokenRequest>,
) -> ApiResult<(StatusCode, Json<IssueTokenResponse>)> {
    let requested = match body.scope.as_str() {
        "overseer" => AuthScope::Overseer {
            organization_id: auth.scope.organization_id(),
        },
        "tenant" | "tenant_admin" => {
            let tenant_raw = body
                .tenant_id
                .clone()
                .or_else(|| auth.scope.tenant_id().map(|id| id.to_string()))
                .ok_or_else(|| ApiError::bad_request("tenant_id is required for tenant scope"))?;
            AuthScope::Tenant {
                organization_id: auth.scope.organization_id(),
                tenant_id: parse_tenant_id(&tenant_raw)?,
            }
        }
        "instance" | "instance_agent" => {
            let instance_raw = body.instance_id.ok_or_else(|| {
                ApiError::bad_request("instance_id is required for instance scope")
            })?;
            let instance_id = parse_instance_id(&instance_raw)?;
            let instance = state.store.get_instance(auth.scope, instance_id).await?;
            AuthScope::Instance {
                organization_id: instance.organization_id,
                tenant_id: instance.tenant_id,
                instance_id: instance.id,
            }
        }
        _ => {
            return Err(ApiError::bad_request(
                "scope must be overseer, tenant, or instance",
            ))
        }
    };
    let issued = state
        .store
        .issue_token_for_caller_named(
            auth.scope,
            requested,
            body.name.as_deref().unwrap_or("token"),
            body.expires_at,
        )
        .await?;
    state
        .store
        .append_audit(
            &auth,
            "token.issue",
            "scoped_token",
            Some(issued.record.id.to_string()),
            issued.record.scope.tenant_id(),
            serde_json::json!({
                "scope": issued.record.scope,
                "name": issued.record.name,
                "prefix": issued.record.token_prefix
            }),
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(IssueTokenResponse {
            token_id: issued.record.id.to_string(),
            token: issued.raw_token,
            scope: issued.record.scope,
        }),
    ))
}

#[derive(Deserialize)]
struct BootstrapRequest {
    secret: String,
    organization_name: String,
    tenant_name: String,
}

#[derive(Serialize)]
struct BootstrapResponse {
    organization: Organization,
    tenant: Tenant,
    overseer_token: String,
    tenant_token: String,
}

#[derive(Serialize)]
struct SetupState {
    needs_setup: bool,
}

/// Public: the sign-in page asks this before anyone has a token.
async fn setup_state(State(state): State<AppState>) -> ApiResult<Json<SetupState>> {
    let needs_setup = state.store.organization_count().await? == 0;
    Ok(Json(SetupState { needs_setup }))
}

async fn bootstrap(
    State(state): State<AppState>,
    Json(body): Json<BootstrapRequest>,
) -> ApiResult<(StatusCode, Json<BootstrapResponse>)> {
    let expected = state
        .bootstrap_secret
        .as_deref()
        .ok_or_else(ApiError::not_found)?;
    if !bool::from(body.secret.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(ApiError::unauthorized());
    }
    if state.store.organization_count().await? > 0 {
        return Err(ApiError::conflict("database is already bootstrapped"));
    }
    let organization = state
        .store
        .insert_organization(body.organization_name.trim())
        .await?;
    let tenant = state
        .store
        .insert_tenant(organization.id, body.tenant_name.trim())
        .await?;
    let overseer = state
        .store
        .issue_token_named(
            AuthScope::Overseer {
                organization_id: organization.id,
            },
            "overseer",
            None,
        )
        .await?;
    let tenant_token = state
        .store
        .issue_token_named(
            AuthScope::Tenant {
                organization_id: organization.id,
                tenant_id: tenant.id,
            },
            "tenant-admin",
            None,
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(BootstrapResponse {
            organization,
            tenant,
            overseer_token: overseer.raw_token,
            tenant_token: tenant_token.raw_token,
        }),
    ))
}

pub(crate) async fn resolve_instance(
    state: &AppState,
    auth: &AuthContext,
    instance_id: &str,
) -> ApiResult<WhatsAppInstance> {
    let instance_id = parse_instance_id(instance_id)?;
    Ok(state.store.get_instance(auth.scope, instance_id).await?)
}

fn parse_tenant_id(raw: &str) -> ApiResult<TenantId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("tenant_id must be a UUID"))
}

fn parse_instance_id(raw: &str) -> ApiResult<InstanceId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("instance_id must be a UUID"))
}
