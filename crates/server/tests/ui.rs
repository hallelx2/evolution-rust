use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{MockEngine, Store};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn test_app() -> axum::Router {
    let store = Store::connect_memory().await.unwrap();
    app(AppState::with_mock(store, MockEngine::new()))
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, String, Option<String>) {
    let request = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        String::from_utf8_lossy(&bytes).into_owned(),
        content_type,
    )
}

#[tokio::test]
async fn root_serves_embedded_overseer_ui() {
    let app = test_app().await;
    let (status, body, content_type) = get(&app, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type
            .as_deref()
            .unwrap_or_default()
            .contains("text/html"),
        "expected html, got {content_type:?}"
    );
    assert!(body.contains("Overseer") || body.contains("root"));
}

#[tokio::test]
async fn spa_fallback_serves_index_for_client_routes() {
    let app = test_app().await;
    let (status, body, content_type) = get(&app, "/inbox").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type
        .as_deref()
        .unwrap_or_default()
        .contains("text/html"));
    assert!(body.contains("Overseer") || body.contains("root"));
}

#[tokio::test]
async fn api_webhooks_and_health_are_not_captured_by_spa() {
    let app = test_app().await;

    let (status, body, content_type) = get(&app, "/health").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"status\":\"ok\"") || body.contains("\"status\": \"ok\""));
    assert!(content_type
        .as_deref()
        .unwrap_or_default()
        .contains("application/json"));

    let (status, _, _) = get(&app, "/api/tenants").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let request = Request::builder()
        .method("POST")
        .uri("/webhooks/evolution/not-a-uuid")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_ne!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("<html"));
}

#[tokio::test]
async fn hashed_ui_assets_are_immutable() {
    let app = test_app().await;
    let html = get(&app, "/").await.1;
    let asset = html
        .split("/assets/")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("index.html should reference a hashed asset");
    let request = Request::builder()
        .method("GET")
        .uri(format!("/assets/{asset}"))
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cache = response
        .headers()
        .get("cache-control")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert_eq!(cache, "public, max-age=31536000, immutable");
}
