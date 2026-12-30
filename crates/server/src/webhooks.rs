use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use evolution_core::{
    AuthContext, Content, InboundFilter, InboundMessage, InstanceId, MediaInfo, NewInboundMessage,
    NewMessages, Page, PairingCode, PairingQr, TenantId, WebhookSubscription,
};
use hmac::{Hmac, Mac};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::error::{ApiError, ApiResult};
use crate::AppState;

type HmacSha256 = Hmac<Sha256>;

const MAX_SEARCH: usize = 200;
/// Shorter than the minute after which most proxies give up on a silent request.
const NEW_MESSAGES_WAIT: Duration = Duration::from_secs(25);

pub fn public_router() -> Router<AppState> {
    Router::new().route(
        "/webhooks/evolution/{instance_id}",
        post(receive_evolution_webhook),
    )
}

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/webhooks/subscriptions",
            get(list_subscriptions).post(create_subscription),
        )
        .route("/api/webhooks/deliveries", get(list_deliveries))
        .route("/api/inbound-messages", get(list_inbound_messages))
        .route(
            "/api/instances/{instance_id}/new-messages",
            get(new_messages),
        )
        .route(
            "/api/instances/{instance_id}/webhook-secret",
            post(rotate_webhook_secret),
        )
        .route("/api/instances/{instance_id}/qr", get(instance_qr))
        .route(
            "/api/instances/{instance_id}/pairing-code",
            post(instance_pairing_code),
        )
}

async fn receive_evolution_webhook(
    State(state): State<AppState>,
    Path(instance_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<WebhookAck>)> {
    let instance_id = parse_instance_id(&instance_id)?;
    let auth = match state.store.webhook_instance_auth(instance_id).await {
        Ok(auth) => auth,
        Err(_) => return Err(webhook_unauthorized()),
    };
    if !verify_instance_webhook(&auth, &headers, &body) {
        return Err(webhook_unauthorized());
    }

    let payload_json = std::str::from_utf8(&body)
        .map_err(|_| ApiError::bad_request("webhook body must be JSON"))?;
    let payload: WebhookEnvelope = serde_json::from_str(payload_json)
        .map_err(|_| ApiError::bad_request("webhook body must be JSON"))?;
    if !is_messages_upsert(payload.event.as_deref()) {
        return Ok((
            StatusCode::OK,
            Json(WebhookAck {
                status: "ignored",
                inserted: 0,
                duplicates: 0,
            }),
        ));
    }

    let mut inserted = 0usize;
    let mut duplicates = 0usize;
    for item in payload.into_items() {
        let Some(normalized) = normalize_upsert(
            &auth.instance,
            item,
            Value::Null,
            Some(payload_json.to_string()),
        ) else {
            continue;
        };
        let result = state.store.insert_inbound_message(normalized).await?;
        if result.inserted {
            inserted += 1;
        } else {
            duplicates += 1;
        }
    }

    if inserted > 0 {
        state.deliveries.notify_one();
        state.automations.notify_one();
    }

    Ok((
        StatusCode::OK,
        Json(WebhookAck {
            status: "accepted",
            inserted,
            duplicates,
        }),
    ))
}

#[derive(Serialize)]
struct WebhookAck {
    status: &'static str,
    inserted: usize,
    duplicates: usize,
}

#[derive(Deserialize)]
struct TenantQuery {
    tenant_id: Option<String>,
    instance_id: Option<String>,
    chat_id: Option<String>,
    q: Option<String>,
    limit: Option<u32>,
    before: Option<String>,
}

async fn list_inbound_messages(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<TenantQuery>,
) -> ApiResult<Json<Vec<InboundMessage>>> {
    let tenant_id = query
        .tenant_id
        .as_deref()
        .map(parse_tenant_id)
        .transpose()?;
    let instance_id = query
        .instance_id
        .as_deref()
        .map(parse_instance_id)
        .transpose()?;
    let search = query.q.map(|text| text.trim().to_string());
    if search
        .as_ref()
        .is_some_and(|text| text.is_empty() || text.chars().count() > MAX_SEARCH)
    {
        return Err(ApiError::bad_request("q must hold 1 to 200 characters"));
    }
    Ok(Json(
        state
            .store
            .list_inbound_messages(
                auth.scope,
                &InboundFilter {
                    tenant_id,
                    instance_id,
                    chat_id: query.chat_id,
                    search,
                    page: Page {
                        limit: query.limit,
                        before: query.before,
                    },
                },
            )
            .await?,
    ))
}

#[derive(Deserialize)]
struct NewMessagesQuery {
    after: Option<i64>,
}

/// Answers as soon as a message is stored, or with none after a while. The
/// caller asks again, so its token is checked every time and nothing is missed
/// between two requests.
async fn new_messages(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Query(query): Query<NewMessagesQuery>,
) -> ApiResult<Json<NewMessages>> {
    let instance_id = parse_instance_id(&instance_id)?;
    let wait = if query.after.is_some() {
        NEW_MESSAGES_WAIT
    } else {
        Duration::ZERO
    };
    let store = &state.store;
    Ok(Json(
        store
            .wait_for_messages(auth.scope, instance_id, query.after, wait)
            .await?,
    ))
}

#[derive(Deserialize)]
struct CreateSubscriptionRequest {
    url: String,
    tenant_id: Option<String>,
}

async fn create_subscription(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(body): Json<CreateSubscriptionRequest>,
) -> ApiResult<(StatusCode, Json<WebhookSubscription>)> {
    let tenant_id = resolve_subscription_tenant(&auth, body.tenant_id.as_deref())?;
    let subscription = state
        .store
        .create_webhook_subscription(auth.scope, tenant_id, &body.url)
        .await?;
    state
        .store
        .append_audit(
            &auth,
            "webhook.subscription.create",
            "webhook_subscription",
            Some(subscription.id.to_string()),
            Some(subscription.tenant_id),
            json!({ "url": subscription.url }),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(subscription)))
}

async fn list_subscriptions(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<TenantQuery>,
) -> ApiResult<Json<Vec<WebhookSubscription>>> {
    let tenant_id = query
        .tenant_id
        .as_deref()
        .map(parse_tenant_id)
        .transpose()?;
    Ok(Json(
        state
            .store
            .list_webhook_subscriptions(auth.scope, tenant_id)
            .await?,
    ))
}

async fn list_deliveries(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<TenantQuery>,
) -> ApiResult<Json<Vec<evolution_core::WebhookDelivery>>> {
    let tenant_id = query
        .tenant_id
        .as_deref()
        .map(parse_tenant_id)
        .transpose()?;
    Ok(Json(
        state
            .store
            .list_webhook_deliveries(
                auth.scope,
                tenant_id,
                &Page {
                    limit: query.limit,
                    before: query.before,
                },
            )
            .await?,
    ))
}

#[derive(Serialize)]
struct RotateSecretResponse {
    instance_id: String,
    secret: String,
}

#[derive(Default, Deserialize)]
struct RotateSecretBody {
    grace_hours: Option<i64>,
}

async fn rotate_webhook_secret(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult<(StatusCode, Json<RotateSecretResponse>)> {
    let instance_id = parse_instance_id(&instance_id)?;
    let grace_hours = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<RotateSecretBody>(&body)
            .map_err(|_| ApiError::bad_request("webhook rotation body must be JSON"))?
            .grace_hours
    };
    let (instance, secret) = state
        .store
        .rotate_webhook_secret_with_grace(auth.scope, instance_id, grace_hours)
        .await?;
    state
        .store
        .append_audit(
            &auth,
            "webhook.secret.rotate",
            "whatsapp_instance",
            Some(instance.id.to_string()),
            Some(instance.tenant_id),
            json!({ "rotated": true, "grace_hours": grace_hours.unwrap_or(24) }),
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(RotateSecretResponse {
            instance_id: instance.id.to_string(),
            secret,
        }),
    ))
}

async fn instance_qr(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
) -> ApiResult<Json<PairingQr>> {
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    let mut qr = state
        .engine
        .pairing_qr(&instance.engine_name)
        .await
        .map_err(ApiError::from)?;
    if qr.base64.is_none() {
        if let Some(code) = qr.code.as_deref() {
            qr.base64 = pairing_qr_svg_data_url(code);
        }
    }
    Ok(Json(qr))
}

#[derive(Deserialize)]
struct PairingCodeBody {
    phone: String,
}

async fn instance_pairing_code(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(instance_id): Path<String>,
    Json(body): Json<PairingCodeBody>,
) -> ApiResult<Json<PairingCode>> {
    if !auth.scope.can_administer() {
        return Err(ApiError::forbidden());
    }
    let instance_id = parse_instance_id(&instance_id)?;
    let instance = state.store.get_instance(auth.scope, instance_id).await?;
    let phone: String = body.phone.chars().filter(char::is_ascii_digit).collect();
    if !(7..=15).contains(&phone.len()) || phone.starts_with('0') {
        return Err(ApiError::bad_request(
            "phone must include the country code, for example +2348012345678",
        ));
    }
    let code = state
        .engine
        .pairing_code(&instance.engine_name, &phone)
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .append_audit(
            &auth,
            "instance.pairing_code",
            "whatsapp_instance",
            Some(instance.id.to_string()),
            Some(instance.tenant_id),
            json!({ "phone_ends": &phone[phone.len() - 4..] }),
        )
        .await?;
    Ok(Json(code))
}

fn pairing_qr_svg_data_url(payload: &str) -> Option<String> {
    let code = qrcode::QrCode::new(payload.as_bytes()).ok()?;
    let svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(192, 192)
        .dark_color(qrcode::render::svg::Color("#09090b"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    Some(format!(
        "data:image/svg+xml;utf8,{}",
        svg.replace('#', "%23").replace('\n', "")
    ))
}

fn verify_instance_webhook(
    auth: &evolution_core::WebhookInstanceAuth,
    headers: &HeaderMap,
    body: &[u8],
) -> bool {
    let now = chrono::Utc::now();
    if let Some(secret) = auth.secret.as_deref() {
        if verify_webhook_auth(secret, headers, body) {
            return true;
        }
    }
    if let (Some(previous), Some(expires_at)) = (
        auth.previous_secret.as_deref(),
        auth.previous_secret_expires_at,
    ) {
        if now < expires_at && verify_webhook_auth(previous, headers, body) {
            return true;
        }
    }
    false
}

fn verify_webhook_auth(secret: &str, headers: &HeaderMap, body: &[u8]) -> bool {
    if let Some(presented) = header_secret(headers) {
        if constant_time_eq(presented.as_bytes(), secret.as_bytes()) {
            return true;
        }
    }
    if let Some(signature) = header_signature(headers) {
        return verify_hmac(secret, body, signature);
    }
    false
}

fn header_secret(headers: &HeaderMap) -> Option<&str> {
    for name in [
        "x-webhook-secret",
        "x-evolution-secret",
        "x-evolution-webhook-secret",
    ] {
        if let Some(value) = headers.get(name).and_then(|item| item.to_str().ok()) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn header_signature(headers: &HeaderMap) -> Option<&str> {
    for name in [
        "x-hub-signature-256",
        "x-webhook-signature",
        "x-evolution-signature",
    ] {
        if let Some(value) = headers.get(name).and_then(|item| item.to_str().ok()) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn verify_hmac(secret: &str, body: &[u8], signature: &str) -> bool {
    let hex_sig = signature
        .strip_prefix("sha256=")
        .or_else(|| signature.strip_prefix("SHA256="))
        .unwrap_or(signature);
    let mut expected = [0u8; 32];
    if hex_sig.len() != 64 || hex::decode_to_slice(hex_sig, &mut expected).is_err() {
        return false;
    }
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    bool::from(left.ct_eq(right))
}

// Owned strings: serde cannot borrow one that holds an escape, such as a line
// break or a quote mark, and refuses the whole body.
#[derive(Deserialize)]
struct WebhookEnvelope {
    event: Option<String>,
    data: Option<WebhookData>,
    #[serde(flatten)]
    item: WebhookItem,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WebhookData {
    Many(Vec<WebhookItem>),
    One(Box<WebhookItem>),
}

#[derive(Default, Deserialize)]
struct WebhookItem {
    key: Option<WebhookKey>,
    id: Option<String>,
    chat_id: Option<String>,
    #[serde(rename = "remoteJid")]
    remote_jid: Option<String>,
    #[serde(rename = "fromMe")]
    from_me_camel: Option<bool>,
    from_me: Option<bool>,
    #[serde(rename = "pushName")]
    push_name: Option<String>,
    message: Option<WebhookMessage>,
    text: Option<String>,
    #[serde(rename = "messageTimestamp")]
    message_timestamp_camel: Option<Value>,
    timestamp: Option<Value>,
    conversation: Option<String>,
}

#[derive(Deserialize)]
struct WebhookKey {
    id: Option<String>,
    #[serde(rename = "remoteJid")]
    remote_jid: Option<String>,
    #[serde(rename = "fromMe")]
    from_me: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WebhookMessage {
    conversation: Option<String>,
    extended_text_message: Option<ExtendedText>,
    text: Option<String>,
    image_message: Option<WebhookFile>,
    video_message: Option<WebhookFile>,
    ptv_message: Option<WebhookFile>,
    audio_message: Option<WebhookFile>,
    document_message: Option<WebhookFile>,
    sticker_message: Option<WebhookFile>,
    location_message: Option<IgnoredAny>,
    live_location_message: Option<IgnoredAny>,
    contact_message: Option<IgnoredAny>,
    contacts_array_message: Option<IgnoredAny>,
    poll_creation_message: Option<IgnoredAny>,
    #[serde(rename = "pollCreationMessageV2")]
    poll_creation_message_v2: Option<IgnoredAny>,
    #[serde(rename = "pollCreationMessageV3")]
    poll_creation_message_v3: Option<IgnoredAny>,
    reaction_message: Option<IgnoredAny>,
    /// Envelopes around another message.
    ephemeral_message: Option<Wrapper>,
    document_with_caption_message: Option<Wrapper>,
    view_once_message: Option<Wrapper>,
    #[serde(rename = "viewOnceMessageV2")]
    view_once_message_v2: Option<Wrapper>,
    #[serde(rename = "viewOnceMessageV2Extension")]
    view_once_message_v2_extension: Option<Wrapper>,
}

#[derive(Deserialize)]
struct Wrapper {
    message: Option<Box<WebhookMessage>>,
}

#[derive(Deserialize)]
struct ExtendedText {
    text: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WebhookFile {
    mimetype: Option<String>,
    caption: Option<String>,
    file_name: Option<String>,
    title: Option<String>,
    file_length: Option<Value>,
    ptt: Option<bool>,
    view_once: Option<bool>,
}

impl WebhookMessage {
    /// The text, or the caption of a file, and what the message is.
    fn read(self) -> (Option<String>, Content) {
        let mut message = self;
        let mut view_once = false;
        loop {
            let once = message
                .view_once_message
                .take()
                .or(message.view_once_message_v2.take())
                .or(message.view_once_message_v2_extension.take());
            view_once |= once.is_some();
            let wrapper = once
                .or(message.ephemeral_message.take())
                .or(message.document_with_caption_message.take());
            match wrapper.and_then(|wrapper| wrapper.message) {
                Some(inner) => message = *inner,
                None => break,
            }
        }
        let text = message
            .conversation
            .or(message.extended_text_message.and_then(|ext| ext.text))
            .or(message.text);
        let video = message.video_message.or(message.ptv_message);
        let files = [
            ("image", message.image_message),
            ("video", video),
            ("audio", message.audio_message),
            ("document", message.document_message),
            ("sticker", message.sticker_message),
        ];
        let file = files
            .into_iter()
            .find_map(|(kind, file)| file.map(|file| (kind, file)));
        if let Some((kind, file)) = file {
            let voice = kind == "audio" && file.ptt == Some(true);
            let size = file.file_length.as_ref().and_then(integer);
            let content = Content {
                kind: Some(if voice { "voice" } else { kind }.to_string()),
                media: Some(MediaInfo::new(
                    file.mimetype,
                    size.and_then(|size| size.try_into().ok()),
                    file.file_name.or(file.title),
                    view_once || file.view_once == Some(true),
                )),
                media_ref: None,
            };
            return (text.or(file.caption), content);
        }
        let polls = [
            message.poll_creation_message,
            message.poll_creation_message_v2,
            message.poll_creation_message_v3,
        ];
        let kind = if text.is_some() {
            "text"
        } else if message.location_message.is_some() || message.live_location_message.is_some() {
            "location"
        } else if message.contact_message.is_some() || message.contacts_array_message.is_some() {
            "contact"
        } else if polls.iter().any(Option::is_some) {
            "poll"
        } else if message.reaction_message.is_some() {
            "reaction"
        } else {
            "other"
        };
        let kind = Some(kind.to_string());
        (
            text,
            Content {
                kind,
                ..Content::default()
            },
        )
    }
}

impl WebhookEnvelope {
    fn into_items(self) -> Vec<WebhookItem> {
        match self.data {
            Some(WebhookData::Many(items)) => items,
            Some(WebhookData::One(item)) => vec![*item],
            None => vec![self.item],
        }
    }
}

/// From a number, a string or a serialised `Long`. An odd timestamp or size
/// must not cost the message.
fn integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse().ok())
        .or_else(|| value.get("low")?.as_i64())
}

fn is_messages_upsert(event: Option<&str>) -> bool {
    let event = event.unwrap_or_default();
    let mut normalized = String::with_capacity(event.len());
    for ch in event.chars() {
        match ch {
            '.' | '-' => normalized.push('_'),
            _ => normalized.push(ch.to_ascii_lowercase()),
        }
    }
    normalized == "messages_upsert"
}

fn normalize_upsert(
    instance: &evolution_core::WhatsAppInstance,
    item: WebhookItem,
    envelope: Value,
    payload_json: Option<String>,
) -> Option<NewInboundMessage> {
    let (text, mut content) = item.message.unwrap_or_default().read();
    let text = text.or(item.conversation).or(item.text);
    if text.is_some() && content.media.is_none() {
        content.kind = Some("text".into());
    }
    let (key_id, key_jid, key_from_me) = item.key.map_or((None, None, None), |key| {
        (key.id, key.remote_jid, key.from_me)
    });
    let provider_message_id = key_id.or(item.id)?;
    if provider_message_id.trim().is_empty() {
        return None;
    }
    Some(NewInboundMessage {
        instance: instance.clone(),
        provider_message_id,
        chat_id: key_jid
            .or(item.chat_id)
            .or(item.remote_jid)
            .unwrap_or_else(|| "unknown".into()),
        from_me: key_from_me
            .or(item.from_me_camel)
            .or(item.from_me)
            .unwrap_or(false),
        push_name: item.push_name,
        text,
        content,
        message_timestamp: item
            .message_timestamp_camel
            .or(item.timestamp)
            .as_ref()
            .and_then(integer),
        payload: envelope,
        payload_json,
    })
}

fn resolve_subscription_tenant(auth: &AuthContext, requested: Option<&str>) -> ApiResult<TenantId> {
    match (auth.scope.tenant_id(), requested) {
        (Some(tenant_id), None) => Ok(tenant_id),
        (Some(tenant_id), Some(raw)) => {
            let requested = parse_tenant_id(raw)?;
            if requested != tenant_id {
                return Err(ApiError::forbidden());
            }
            Ok(tenant_id)
        }
        (None, Some(raw)) => parse_tenant_id(raw),
        (None, None) => Err(ApiError::bad_request(
            "tenant_id is required for overseer webhook subscriptions",
        )),
    }
}

fn webhook_unauthorized() -> ApiError {
    ApiError {
        status: StatusCode::UNAUTHORIZED,
        code: "unauthorized",
        message: "missing or invalid webhook secret".into(),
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
