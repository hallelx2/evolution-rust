use std::borrow::Cow;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../ui/dist"]
struct UiAssets;

pub async fn spa_handler(request: Request) -> Response {
    let path = request.uri().path();
    if is_reserved_path(path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve_path(path)
}

pub fn serve_path(path: &str) -> Response {
    let trimmed = path.trim_start_matches('/');
    if !trimmed.is_empty() {
        if let Some(file) = UiAssets::get(trimmed) {
            return asset_response(trimmed, file.data);
        }
        if trimmed.contains('.') {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    match UiAssets::get("index.html") {
        Some(file) => asset_response("index.html", file.data),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            "embedded Overseer UI is missing",
        )
            .into_response(),
    }
}

pub async fn index() -> Response {
    serve_path("/")
}

fn is_reserved_path(path: &str) -> bool {
    path == "/health"
        || path == "/mcp"
        || path.starts_with("/api/")
        || path == "/api"
        || path.starts_with("/webhooks/")
        || path == "/webhooks"
        || path.starts_with("/mcp/")
}

fn asset_response(path: &str, data: Cow<'static, [u8]>) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let body = match data {
        Cow::Borrowed(bytes) => Body::from(Bytes::from_static(bytes)),
        Cow::Owned(bytes) => Body::from(bytes),
    };
    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    if path == "index.html" {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    } else {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    response
}
