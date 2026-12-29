//! Creating the first organisation on an empty server.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{MockEngine, Store};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn server(secret: Option<&str>) -> axum::Router {
    let store = Store::connect_memory().await.unwrap();
    let mut state = AppState::with_mock(store, MockEngine::new());
    state.bootstrap_secret = secret.map(Into::into);
    app(state)
}

async fn set_up(server: &axum::Router, secret: &str) -> (StatusCode, Value) {
    let body = json!({ "secret": secret, "organization_name": "Acme", "tenant_name": "Sales" });
    let request = Request::post("/api/bootstrap")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = server.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn needs_setup(server: &axum::Router) -> Value {
    let request = Request::get("/api/bootstrap").body(Body::empty()).unwrap();
    let response = server.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn a_server_says_it_needs_setup_until_it_is_set_up() {
    let server = server(Some("right")).await;
    assert_eq!(needs_setup(&server).await, json!({ "needs_setup": true }));
    set_up(&server, "wrong").await;
    assert_eq!(needs_setup(&server).await, json!({ "needs_setup": true }));
    set_up(&server, "right").await;
    assert_eq!(needs_setup(&server).await, json!({ "needs_setup": false }));
}

#[tokio::test]
async fn only_the_secret_sets_a_server_up_and_only_once() {
    let server = server(Some("right")).await;
    for wrong in ["", "wrong", "right "] {
        assert_eq!(set_up(&server, wrong).await.0, StatusCode::UNAUTHORIZED);
    }
    let (status, body) = set_up(&server, "right").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["overseer_token"].is_string());
    assert_eq!(set_up(&server, "right").await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_server_without_a_secret_cannot_be_set_up() {
    let server = server(None).await;
    assert_eq!(set_up(&server, "").await.0, StatusCode::NOT_FOUND);
}
