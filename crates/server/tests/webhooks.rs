use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{AuthScope, MockEngine, Store};
use evolution_server::{app, AppState};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::Sha256;
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

type HmacSha256 = Hmac<Sha256>;

struct Fixture {
    app: axum::Router,
    store: Store,
    tenant_a_token: String,
    tenant_b_token: String,
    overseer_token: String,
    tenant_a_id: String,
    tenant_b_id: String,
    instance_a_id: String,
    instance_b_id: String,
    secret_a: String,
}

async fn seed() -> Fixture {
    let store = Store::connect_memory().await.unwrap();
    let mock = MockEngine::new();
    let org = store.insert_organization("Org A").await.unwrap();
    let tenant_a = store.insert_tenant(org.id, "Tenant A").await.unwrap();
    let tenant_b = store.insert_tenant(org.id, "Tenant B").await.unwrap();
    let instance_a = store
        .insert_instance(org.id, tenant_a.id, "Line A", "line-a")
        .await
        .unwrap();
    let instance_b = store
        .insert_instance(org.id, tenant_b.id, "Line B", "line-b")
        .await
        .unwrap();
    mock.seed_instance("line-a", "close").await;
    mock.seed_instance("line-b", "open").await;

    let secret_a = "whsec_tenant_a_secret".to_string();
    store
        .set_webhook_secret(instance_a.id, &secret_a)
        .await
        .unwrap();
    store
        .set_webhook_secret(instance_b.id, "whsec_tenant_b_secret")
        .await
        .unwrap();

    let tenant_a_token = store
        .issue_token(AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant_a.id,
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
    let overseer_token = store
        .issue_token(AuthScope::Overseer {
            organization_id: org.id,
        })
        .await
        .unwrap();

    Fixture {
        app: app(AppState::with_mock(store.clone(), mock)),
        store,
        tenant_a_token: tenant_a_token.raw_token,
        tenant_b_token: tenant_b_token.raw_token,
        overseer_token: overseer_token.raw_token,
        tenant_a_id: tenant_a.id.to_string(),
        tenant_b_id: tenant_b.id.to_string(),
        instance_a_id: instance_a.id.to_string(),
        instance_b_id: instance_b.id.to_string(),
        secret_a,
    }
}

fn upsert_payload(message_id: &str, text: &str) -> Value {
    json!({
        "event": "messages.upsert",
        "instance": "line-a",
        "data": {
            "key": {
                "remoteJid": "111@s.whatsapp.net",
                "fromMe": false,
                "id": message_id
            },
            "pushName": "Alice",
            "message": { "conversation": text },
            "messageTimestamp": 1700000000
        }
    })
}

async fn post_webhook(
    app: &axum::Router,
    instance_id: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(format!("/webhooks/evolution/{instance_id}"))
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Body::from(body.to_string())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

async fn api(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = if let Some(body) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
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

fn hmac_hex(secret: &str, body: &Value) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.to_string().as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

#[tokio::test]
async fn unsigned_and_mismatched_webhooks_are_rejected_before_db_writes() {
    let fixture = seed().await;
    let payload = upsert_payload("msg-1", "hello");

    let (missing, _) = post_webhook(&fixture.app, &fixture.instance_a_id, &[], &payload).await;
    assert_eq!(missing, StatusCode::UNAUTHORIZED);

    let (invalid, _) = post_webhook(
        &fixture.app,
        &fixture.instance_a_id,
        &[("x-webhook-secret", "wrong-secret")],
        &payload,
    )
    .await;
    assert_eq!(invalid, StatusCode::UNAUTHORIZED);

    let (bad_hmac, _) = post_webhook(
        &fixture.app,
        &fixture.instance_a_id,
        &[("x-hub-signature-256", "sha256=00")],
        &payload,
    )
    .await;
    assert_eq!(bad_hmac, StatusCode::UNAUTHORIZED);

    assert_eq!(fixture.store.count_inbound_messages().await.unwrap(), 0);
}

#[tokio::test]
async fn valid_secret_persists_messages_upsert_idempotently() {
    let fixture = seed().await;
    let payload = upsert_payload("msg-dup", "hello fleet");
    let headers = [("x-webhook-secret", fixture.secret_a.as_str())];

    let (first, body) =
        post_webhook(&fixture.app, &fixture.instance_a_id, &headers, &payload).await;
    assert_eq!(first, StatusCode::OK);
    assert_eq!(body["inserted"], 1);

    let (second, body) =
        post_webhook(&fixture.app, &fixture.instance_a_id, &headers, &payload).await;
    assert_eq!(second, StatusCode::OK);
    assert_eq!(body["duplicates"], 1);
    assert_eq!(fixture.store.count_inbound_messages().await.unwrap(), 1);

    let (status, messages) = api(
        &fixture.app,
        "GET",
        "/api/inbound-messages",
        Some(&fixture.tenant_a_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(messages.as_array().unwrap().len(), 1);
    assert_eq!(messages[0]["provider_message_id"], "msg-dup");
    assert_eq!(messages[0]["text"], "hello fleet");
}

#[tokio::test]
async fn hmac_signature_is_accepted() {
    let fixture = seed().await;
    let payload = upsert_payload("msg-hmac", "signed");
    let signature = format!("sha256={}", hmac_hex(&fixture.secret_a, &payload));
    let (status, body) = post_webhook(
        &fixture.app,
        &fixture.instance_a_id,
        &[("x-hub-signature-256", signature.as_str())],
        &payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["inserted"], 1);
}

#[tokio::test]
async fn inbound_messages_are_tenant_scoped() {
    let fixture = seed().await;
    let payload = upsert_payload("msg-scope", "secret-a");
    let (status, _) = post_webhook(
        &fixture.app,
        &fixture.instance_a_id,
        &[("x-webhook-secret", fixture.secret_a.as_str())],
        &payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, messages) = api(
        &fixture.app,
        "GET",
        "/api/inbound-messages",
        Some(&fixture.tenant_b_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(messages.as_array().unwrap().is_empty());

    let (status, _) = api(
        &fixture.app,
        "GET",
        &format!(
            "/api/inbound-messages?instance_id={}",
            fixture.instance_a_id
        ),
        Some(&fixture.tenant_b_token),
        None,
    )
    .await;
    assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn tenant_scoped_webhook_forwarding_uses_wiremock() {
    let fixture = seed().await;
    let subscriber = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/agent"))
        .and(body_partial_json(json!({
            "event": "messages.upsert",
            "tenant_id": fixture.tenant_a_id,
            "provider_message_id": "msg-forward",
            "text": "forward me"
        })))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&subscriber)
        .await;

    let other = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/other"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&other)
        .await;

    let (status, _) = api(
        &fixture.app,
        "POST",
        "/api/webhooks/subscriptions",
        Some(&fixture.tenant_a_token),
        Some(json!({ "url": format!("{}/agent", subscriber.uri()) })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = api(
        &fixture.app,
        "POST",
        "/api/webhooks/subscriptions",
        Some(&fixture.tenant_b_token),
        Some(json!({ "url": format!("{}/other", other.uri()) })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let payload = upsert_payload("msg-forward", "forward me");
    let (status, _) = post_webhook(
        &fixture.app,
        &fixture.instance_a_id,
        &[("x-webhook-secret", fixture.secret_a.as_str())],
        &payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, deliveries) = api(
        &fixture.app,
        "GET",
        "/api/webhooks/deliveries",
        Some(&fixture.tenant_a_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deliveries[0]["status"], "delivered");
    assert_eq!(deliveries[0]["tenant_id"], fixture.tenant_a_id);

    let (status, listed) = api(
        &fixture.app,
        "GET",
        "/api/webhooks/subscriptions",
        Some(&fixture.tenant_b_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let urls: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["url"].as_str().unwrap())
        .collect();
    assert_eq!(urls.len(), 1);
    assert!(urls[0].contains("/other"));
    assert!(!urls.iter().any(|url| url.contains("/agent")));
}

#[tokio::test]
async fn overseer_can_register_subscription_for_own_tenant_only() {
    let fixture = seed().await;
    let (status, created) = api(
        &fixture.app,
        "POST",
        "/api/webhooks/subscriptions",
        Some(&fixture.overseer_token),
        Some(json!({
            "url": "https://agents.example.test/hook",
            "tenant_id": fixture.tenant_a_id
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["tenant_id"], fixture.tenant_a_id);

    let (status, _) = api(
        &fixture.app,
        "POST",
        "/api/webhooks/subscriptions",
        Some(&fixture.tenant_a_token),
        Some(json!({
            "url": "https://agents.example.test/stolen",
            "tenant_id": fixture.tenant_b_id
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn qr_pairing_is_scope_checked() {
    let fixture = seed().await;
    let (status, qr) = api(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}/qr", fixture.instance_a_id),
        Some(&fixture.tenant_a_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(qr["code"], "MOCK-QR-line-a");

    let (status, _) = api(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}/qr", fixture.instance_b_id),
        Some(&fixture.tenant_a_token),
        None,
    )
    .await;
    assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn customer_reply_resets_the_unanswered_counter() {
    let fixture = seed().await;
    let id = fixture.instance_a_id.parse().unwrap();
    let scope = AuthScope::Tenant {
        organization_id: fixture.store.list_instances_unscoped().await.unwrap()[0].organization_id,
        tenant_id: fixture.tenant_a_id.parse().unwrap(),
    };
    let instance = fixture.store.get_instance(scope, id).await.unwrap();
    fixture
        .store
        .ensure_instance_rate_limit(&instance, &evolution_core::RateLimitDefaults::default())
        .await
        .unwrap();
    fixture.store.record_send_success(id).await.unwrap();
    let headers = [("x-webhook-secret", fixture.secret_a.as_str())];

    let mut own = upsert_payload("msg-own", "sent from the phone");
    own["data"]["key"]["fromMe"] = json!(true);
    post_webhook(&fixture.app, &fixture.instance_a_id, &headers, &own).await;
    let limit = fixture.store.get_instance_rate_limit(id).await.unwrap();
    assert_eq!(
        limit.unreplied_outbound, 1,
        "our own message is not a reply"
    );

    let reply = upsert_payload("msg-reply", "yes please");
    post_webhook(&fixture.app, &fixture.instance_a_id, &headers, &reply).await;
    let limit = fixture.store.get_instance_rate_limit(id).await.unwrap();
    assert_eq!(limit.unreplied_outbound, 0);
}
