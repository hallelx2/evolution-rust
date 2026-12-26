use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{AuthScope, MockEngine, StagedSendStatus, Store};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    store: Store,
    token: String,
    tenant_b_token: String,
    instance_id: String,
}

async fn seed() -> Fixture {
    let store = Store::connect_memory().await.unwrap();
    let mock = MockEngine::new();
    let org = store.insert_organization("Org").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Tenant A").await.unwrap();
    let tenant_b = store.insert_tenant(org.id, "Tenant B").await.unwrap();
    let instance = store
        .insert_instance(org.id, tenant.id, "Line A", "line-a")
        .await
        .unwrap();
    mock.seed_instance("line-a", "open").await;
    let token = store
        .issue_token(AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant.id,
        })
        .await
        .unwrap();
    let tenant_b_token = store
        .issue_token(AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant_b.id,
        })
        .await
        .unwrap();
    Fixture {
        app: app(AppState::with_mock(store.clone(), mock)),
        store,
        token: token.raw_token,
        tenant_b_token: tenant_b_token.raw_token,
        instance_id: instance.id.to_string(),
    }
}

async fn api(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    let request = if let Some(body) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(body.to_string())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

#[tokio::test]
async fn approval_queue_lists_and_decides_staged_sends() {
    let fixture = seed().await;
    let auth = fixture.store.resolve_bearer(&fixture.token).await.unwrap();
    let staged = fixture
        .store
        .insert_staged_send(
            &auth,
            fixture.instance_id.parse().unwrap(),
            "5511999999999",
            "please review",
            StagedSendStatus::Draft,
        )
        .await
        .unwrap();

    let (status, body) = api(&fixture.app, "GET", "/api/approvals", &fixture.token, None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], staged.id.to_string());
    assert_eq!(items[0]["kind"], "staged_send");

    let (cross, _) = api(
        &fixture.app,
        "POST",
        &format!("/api/approvals/{}/approve", staged.id),
        &fixture.tenant_b_token,
        None,
    )
    .await;
    assert_eq!(cross, StatusCode::FORBIDDEN);

    let (approved, decided) = api(
        &fixture.app,
        "POST",
        &format!("/api/approvals/{}/approve", staged.id),
        &fixture.token,
        None,
    )
    .await;
    assert_eq!(approved, StatusCode::OK);
    assert_eq!(decided["status"], "approved");

    let (status, body) = api(&fixture.app, "GET", "/api/approvals", &fixture.token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn approval_queue_includes_submitted_campaigns() {
    let fixture = seed().await;
    let (status, campaign) = api(
        &fixture.app,
        "POST",
        "/api/campaigns",
        &fixture.token,
        Some(json!({
            "instance_id": fixture.instance_id,
            "name": "Needs review"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().unwrap();

    api(
        &fixture.app,
        "POST",
        &format!("/api/campaigns/{campaign_id}/recipients"),
        &fixture.token,
        Some(json!({ "recipients": ["5511999999999"] })),
    )
    .await;
    api(
        &fixture.app,
        "POST",
        &format!("/api/campaigns/{campaign_id}/sequence"),
        &fixture.token,
        Some(json!({ "steps": [{ "body": "hello", "delay_secs": 0 }] })),
    )
    .await;
    let (submitted, _) = api(
        &fixture.app,
        "POST",
        &format!("/api/campaigns/{campaign_id}/submit"),
        &fixture.token,
        None,
    )
    .await;
    assert_eq!(submitted, StatusCode::OK);

    let (status, body) = api(&fixture.app, "GET", "/api/approvals", &fixture.token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == campaign_id && item["kind"] == "campaign"));

    let (approved, decided) = api(
        &fixture.app,
        "POST",
        &format!("/api/approvals/{campaign_id}/approve"),
        &fixture.token,
        None,
    )
    .await;
    assert_eq!(approved, StatusCode::OK);
    assert_eq!(decided["status"], "approved");
}
