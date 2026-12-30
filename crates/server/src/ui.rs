use std::borrow::Cow;
use std::io::Write;
use std::sync::OnceLock;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use flate2::write::GzEncoder;
use flate2::Compression;
use parking_lot::RwLock;
use rust_embed::RustEmbed;
use rustc_hash::FxHashMap;

#[derive(RustEmbed)]
#[folder = "../../ui/dist"]
struct UiAssets;

static GZIP_CACHE: OnceLock<RwLock<FxHashMap<String, Bytes>>> = OnceLock::new();

pub async fn spa_handler(request: Request) -> Response {
    let path = request.uri().path().to_string();
    if is_reserved_path(&path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve_path(&path, request.headers())
}

pub fn serve_path(path: &str, headers: &HeaderMap) -> Response {
    let trimmed = path.trim_start_matches('/');
    if !trimmed.is_empty() {
        if let Some(file) = UiAssets::get(trimmed) {
            return asset_response(trimmed, file.data, headers);
        }
        if trimmed.contains('.') {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    match UiAssets::get("index.html") {
        Some(file) => asset_response("index.html", file.data, headers),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            "embedded Overseer UI is missing",
        )
            .into_response(),
    }
}

pub async fn index(request: Request) -> Response {
    serve_path("/", request.headers())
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

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(',').any(|part| {
                part.trim().eq_ignore_ascii_case("gzip") || part.trim().starts_with("gzip;")
            })
        })
}

fn gzip_bytes(path: &str, data: &[u8]) -> Option<Bytes> {
    let cache = GZIP_CACHE.get_or_init(|| RwLock::new(FxHashMap::default()));
    if let Some(cached) = cache.read().get(path).cloned() {
        return Some(cached);
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).ok()?;
    let compressed = Bytes::from(encoder.finish().ok()?);
    cache.write().insert(path.to_string(), compressed.clone());
    Some(compressed)
}

fn asset_response(path: &str, data: Cow<'static, [u8]>, headers: &HeaderMap) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    // Fonts are already compressed.
    let gzip = (accepts_gzip(headers) && !path.ends_with(".woff2"))
        .then(|| gzip_bytes(path, data.as_ref()))
        .flatten();
    let body = if let Some(compressed) = gzip.as_ref() {
        Body::from(compressed.clone())
    } else {
        match data {
            Cow::Borrowed(bytes) => Body::from(Bytes::from_static(bytes)),
            Cow::Owned(bytes) => Body::from(bytes),
        }
    };
    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if gzip.is_some() {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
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
