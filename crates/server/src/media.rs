//! The files of received messages, fetched from WhatsApp when asked for.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use evolution_core::{AuthContext, MediaRequest, MAX_MEDIA_BYTES};

use crate::error::{ApiError, ApiResult};
use crate::AppState;

/// Each file is held in memory while it is fetched.
pub(crate) const MAX_FETCHES: usize = 4;
/// Long enough for a phone to upload an expired file again.
const FETCH_TIME: Duration = Duration::from_secs(90);

/// Types a browser may be told about. The sender chooses the type, so anything
/// else, a web page above all, is served as plain bytes.
const KNOWN: [(&str, &str); 13] = [
    ("image/jpeg", "jpg"),
    ("image/png", "png"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
    ("video/mp4", "mp4"),
    ("video/3gpp", "3gp"),
    ("video/webm", "webm"),
    ("audio/ogg", "ogg"),
    ("audio/mpeg", "mp3"),
    ("audio/mp4", "m4a"),
    ("audio/aac", "aac"),
    ("audio/amr", "amr"),
    ("application/pdf", "pdf"),
];

pub fn api_router() -> Router<AppState> {
    Router::new().route("/api/inbound-messages/{message_id}/media", get(fetch_route))
}

async fn fetch_route(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(message_id): Path<String>,
) -> ApiResult<Response> {
    let id = message_id
        .parse()
        .map_err(|_| ApiError::bad_request("message_id must be a UUID"))?;
    let (message, instance, media_ref) = state.store.inbound_media(auth.scope, id).await?;
    let (Some(media), Some(kind)) = (message.media, message.kind) else {
        return Err(ApiError {
            message: "this message has no file".into(),
            ..ApiError::not_found()
        });
    };
    if media.view_once {
        return Err(ApiError::conflict(
            "a view-once file can only be opened on the phone",
        ));
    }
    if media.size.is_some_and(|size| size > MAX_MEDIA_BYTES as u64) {
        return Err(too_large());
    }
    let request = MediaRequest {
        message_id: message.provider_message_id,
        chat_id: message.chat_id,
        from_me: message.from_me,
        kind,
        media_ref,
    };
    let turn = state.media_fetches.acquire().await;
    let fetched = state.engine.fetch_media(&instance.engine_name, &request);
    let bytes = tokio::time::timeout(FETCH_TIME, fetched)
        .await
        .map_err(|_| ApiError::bad_gateway("WhatsApp did not send the file in time"))??;
    drop(turn);
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(too_large());
    }

    let sent_type = media.mimetype.unwrap_or_default().to_ascii_lowercase();
    let essence = sent_type.split(';').next().unwrap_or_default().trim();
    let (mimetype, ending) = KNOWN
        .into_iter()
        .find(|(known, _)| *known == essence)
        .unwrap_or(("application/octet-stream", "bin"));
    let name = media
        .file_name
        .unwrap_or_else(|| format!("{}.{ending}", request.kind));
    let headers = [
        (header::CONTENT_TYPE, mimetype.to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{}", percent_encode(&name)),
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        (header::CACHE_CONTROL, "no-store".to_string()),
    ];
    Ok((headers, bytes).into_response())
}

fn too_large() -> ApiError {
    ApiError {
        status: StatusCode::PAYLOAD_TOO_LARGE,
        code: "too_large",
        message: format!(
            "the file is larger than {} MB",
            MAX_MEDIA_BYTES / 1024 / 1024
        ),
    }
}

fn percent_encode(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
