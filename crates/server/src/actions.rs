//! Everything an administrator can do in a chat besides plain text, and the
//! one check every direct send passes, over REST and MCP alike.

use std::future::Future;

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use evolution_core::{
    AuthContext, EngineError, Group, MessageKey, NumberCheck, Outgoing, Performed, Presence,
    RateLimitDefaults, SendBlock, Store, WhatsAppInstance, MAX_MEDIA_BYTES,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{ApiError, ApiResult};
use crate::routes::resolve_instance;
use crate::AppState;

/// Looking up many numbers at once is what WhatsApp bans numbers for.
const MAX_NUMBERS: usize = 50;
const MAX_READ: usize = 100;
/// Base64 adds a third; the rest of the request is small.
const MAX_BODY: usize = MAX_MEDIA_BYTES / 3 * 4 + 64 * 1024;

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/instances/{instance_id}/actions",
            post(perform_route).layer(DefaultBodyLimit::max(MAX_BODY)),
        )
        .route("/api/instances/{instance_id}/read", post(read_route))
        .route(
            "/api/instances/{instance_id}/presence",
            post(presence_route),
        )
        .route("/api/instances/{instance_id}/numbers", post(numbers_route))
        .route("/api/instances/{instance_id}/groups", get(groups_route))
}

/// The kill switch, a tripped breaker and an opt-out stop direct sends too,
/// not only campaigns.
pub(crate) async fn require_sendable(
    state: &AppState,
    instance: &WhatsAppInstance,
    to: &str,
) -> ApiResult<()> {
    let reason = match state.store.send_block(instance, to).await? {
        None => return Ok(()),
        Some(SendBlock::Paused) => "sending is paused on this number",
        Some(SendBlock::CircuitOpen) => {
            "sending stopped after repeated errors on this number; reset its breaker first"
        }
        Some(SendBlock::OptedOut) => "this contact has opted out",
    };
    Err(ApiError::conflict(reason))
}

/// Sends one new message, counted towards the number's daily limit. The place
/// is taken before sending, so that simultaneous sends cannot pass the limit,
/// and given back only when the message certainly did not leave.
pub(crate) async fn send_counted<T>(
    state: &AppState,
    instance: &WhatsAppInstance,
    to: &str,
    send: impl Future<Output = Result<T, EngineError>>,
) -> ApiResult<T> {
    require_sendable(state, instance, to).await?;
    let store = &state.store;
    let limit = store
        .ensure_instance_rate_limit(instance, &RateLimitDefaults::default())
        .await?;
    let now = Utc::now();
    if Store::effective_daily_cap(&limit, now).is_none() {
        // Nothing to hold a place in, so do not make the send wait for one.
        let sent = send.await;
        if sent
            .as_ref()
            .map_or_else(EngineError::may_have_sent, |_| true)
        {
            store.count_unlimited_send(instance.id, Utc::now()).await;
        }
        return Ok(sent?);
    }
    if !store.try_consume_daily_send(instance.id, now).await? {
        // It may have been paused since the first check.
        require_sendable(state, instance, to).await?;
        return Err(ApiError::conflict(
            "this number has reached its daily limit; raise it on the Safety page \
             or wait for midnight UTC",
        ));
    }
    match send.await {
        Ok(sent) => Ok(sent),
        Err(err) => {
            if !err.may_have_sent() {
                store.refund_daily_send(instance.id, now).await?;
            }
            Err(err.into())
        }
    }
}

pub(crate) async fn perform(
    state: &AppState,
    auth: &AuthContext,
    instance: &WhatsAppInstance,
    to: &str,
    action: &Outgoing,
) -> ApiResult<Performed> {
    require_admin(auth)?;
    action.validate()?;
    let send = state.engine.perform(&instance.engine_name, to, action);
    let done = if action.is_new_message() {
        send_counted(state, instance, to, send).await?
    } else {
        // Taking a message back must work even when nothing else may be sent.
        if !matches!(action, Outgoing::Delete { .. }) {
            require_sendable(state, instance, to).await?;
        }
        send.await?
    };
    let details = json!({ "chat_id": done.chat_id, "message_id": done.id });
    audit(state, auth, instance, action.kind(), details).await;
    Ok(done)
}

pub(crate) async fn mark_read(
    state: &AppState,
    auth: &AuthContext,
    instance: &WhatsAppInstance,
    chat_id: &str,
    messages: &[MessageKey],
) -> ApiResult<()> {
    require_admin(auth)?;
    let valid = (1..=MAX_READ).contains(&messages.len())
        && messages.iter().all(|key| !key.id.trim().is_empty());
    if !valid {
        return Err(ApiError::bad_request("messages must hold 1 to 100 ids"));
    }
    let engine = &state.engine;
    engine
        .mark_read(&instance.engine_name, chat_id, messages)
        .await?;
    let details = json!({ "chat_id": chat_id, "count": messages.len() });
    audit(state, auth, instance, "mark_read", details).await;
    Ok(())
}

pub(crate) async fn set_presence(
    state: &AppState,
    auth: &AuthContext,
    instance: &WhatsAppInstance,
    chat_id: &str,
    presence: Presence,
) -> ApiResult<()> {
    require_admin(auth)?;
    require_sendable(state, instance, chat_id).await?;
    let engine = &state.engine;
    engine
        .set_presence(&instance.engine_name, chat_id, presence)
        .await?;
    let details = json!({ "chat_id": chat_id, "presence": presence });
    audit(state, auth, instance, "presence", details).await;
    Ok(())
}

pub(crate) async fn check_numbers(
    state: &AppState,
    auth: &AuthContext,
    instance: &WhatsAppInstance,
    numbers: &[String],
) -> ApiResult<Vec<NumberCheck>> {
    require_admin(auth)?;
    if !(1..=MAX_NUMBERS).contains(&numbers.len()) {
        return Err(ApiError::bad_request("numbers must hold 1 to 50 numbers"));
    }
    let engine = &state.engine;
    let checked = engine.check_numbers(&instance.engine_name, numbers).await?;
    let details = json!({ "count": numbers.len() });
    audit(state, auth, instance, "check_numbers", details).await;
    Ok(checked)
}

fn require_admin(auth: &AuthContext) -> ApiResult<()> {
    if auth.scope.is_instance_agent() {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

/// It has already happened on WhatsApp. Reporting a failed audit write as a
/// failed request would invite the caller to do it twice.
async fn audit(
    state: &AppState,
    auth: &AuthContext,
    instance: &WhatsAppInstance,
    kind: &str,
    details: Value,
) {
    let action = format!("message.{kind}");
    let id = Some(instance.id.to_string());
    let tenant = Some(instance.tenant_id);
    let written = state
        .store
        .append_audit(auth, &action, "whatsapp_instance", id, tenant, details)
        .await;
    if let Err(err) = written {
        tracing::error!(action, "audit write failed after the action: {err}");
    }
}

#[derive(Deserialize)]
struct PerformBody {
    to: String,
    action: Outgoing,
}

async fn perform_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<PerformBody>,
) -> ApiResult<(StatusCode, Json<Performed>)> {
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    let done = perform(&state, &auth, &instance, &body.to, &body.action).await?;
    Ok((StatusCode::CREATED, Json(done)))
}

#[derive(Deserialize)]
struct ReadBody {
    chat_id: String,
    messages: Vec<MessageKey>,
}

async fn read_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<ReadBody>,
) -> ApiResult<StatusCode> {
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    mark_read(&state, &auth, &instance, &body.chat_id, &body.messages).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct PresenceBody {
    chat_id: String,
    presence: Presence,
}

async fn presence_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<PresenceBody>,
) -> ApiResult<StatusCode> {
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    set_presence(&state, &auth, &instance, &body.chat_id, body.presence).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct NumbersBody {
    numbers: Vec<String>,
}

async fn numbers_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<NumbersBody>,
) -> ApiResult<Json<Vec<NumberCheck>>> {
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    let checked = check_numbers(&state, &auth, &instance, &body.numbers).await?;
    Ok(Json(checked))
}

async fn groups_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<Vec<Group>>> {
    let instance = resolve_instance(&state, &auth, &instance_id).await?;
    Ok(Json(state.engine.list_groups(&instance.engine_name).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use evolution_core::MockEngine;

    #[tokio::test]
    async fn a_send_that_may_have_left_is_counted_even_if_paused_meanwhile() {
        let store = Store::connect_memory().await.unwrap();
        let org = store.insert_organization("Org").await.unwrap();
        let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
        let line = store.insert_instance(org.id, tenant.id, "Line", "line");
        let line = line.await.unwrap();
        let state = AppState::with_mock(store.clone(), MockEngine::new());
        for cap in [None, Some(9)] {
            let defaults = RateLimitDefaults {
                daily_cap: cap,
                ..RateLimitDefaults::default()
            };
            let made = store.ensure_instance_rate_limit(&line, &defaults).await;
            made.unwrap();
            let set = store.configure_instance_rate_limit(line.id, &defaults, None);
            let before = set.await.unwrap().sent_count;
            let unconfirmed = async {
                let paused = store.pause_instance_sending(line.id, "stop").await;
                paused.unwrap();
                Err::<(), _>(EngineError::Unconfirmed("no answer".into()))
            };
            let sent = send_counted(&state, &line, "2348010000001", unconfirmed).await;
            assert_eq!(sent.unwrap_err().status, StatusCode::BAD_GATEWAY);
            // Goes through the same queue, so the count before it has landed.
            store.count_unlimited_send(line.id, Utc::now()).await;
            let refused = store.try_consume_daily_send(line.id, Utc::now()).await;
            assert!(!refused.unwrap(), "paused");
            let limit = store.get_instance_rate_limit(line.id).await.unwrap();
            assert_eq!(limit.sent_count, before + 2, "limit {cap:?}");
            store.resume_instance_sending(line.id).await.unwrap();
        }
    }
}
