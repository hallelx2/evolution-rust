use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{
    AuthScope, InboundEvent, MockEngine, SimulatedTransport, Store, WhatsappRustEngine,
};
use evolution_server::{app, deliveries, AppState};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

type HmacSha256 = Hmac<Sha256>;

struct Fixture {
    app: axum::Router,
    state: AppState,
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

    let state = AppState::with_mock(store.clone(), mock);
    Fixture {
        app: app(state.clone()),
        state,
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
    assert_eq!(deliveries::deliver_due(&fixture.state).await.unwrap(), 1);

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

async fn subscribe(fixture: &Fixture, url: String) {
    let (status, _) = api(
        &fixture.app,
        "POST",
        "/api/webhooks/subscriptions",
        Some(&fixture.tenant_a_token),
        Some(json!({ "url": url })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

async fn receive(fixture: &Fixture, id: &str) {
    let (status, _) = post_webhook(
        &fixture.app,
        &fixture.instance_a_id,
        &[("x-webhook-secret", fixture.secret_a.as_str())],
        &upsert_payload(id, "hello"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

async fn delivery_rows(fixture: &Fixture) -> Value {
    let (status, rows) = api(
        &fixture.app,
        "GET",
        "/api/webhooks/deliveries",
        Some(&fixture.tenant_a_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    rows
}

async fn make_due(fixture: &Fixture) {
    sqlx::query(
        "UPDATE webhook_deliveries SET next_attempt_at = created_at WHERE status = 'pending'",
    )
    .execute(fixture.store.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn slow_subscriber_does_not_hold_up_the_inbound_reply() {
    let fixture = seed().await;
    let slow = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(5)))
        .mount(&slow)
        .await;
    subscribe(&fixture, format!("{}/slow", slow.uri())).await;

    let started = std::time::Instant::now();
    receive(&fixture, "msg-fast").await;
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    // Stored before anything was sent, so a crash here loses nothing.
    assert_eq!(delivery_rows(&fixture).await[0]["status"], "pending");
}

#[tokio::test]
async fn failed_delivery_waits_then_is_retried() {
    let fixture = seed().await;
    let subscriber = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&subscriber)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&subscriber)
        .await;
    subscribe(&fixture, format!("{}/agent", subscriber.uri())).await;
    receive(&fixture, "msg-retry").await;

    assert_eq!(deliveries::deliver_due(&fixture.state).await.unwrap(), 0);
    let rows = delivery_rows(&fixture).await;
    assert_eq!(rows[0]["status"], "pending");
    assert_eq!(rows[0]["last_status_code"], 503);
    // Not due yet, so nothing is sent.
    assert_eq!(deliveries::deliver_due(&fixture.state).await.unwrap(), 0);
    assert_eq!(subscriber.received_requests().await.unwrap().len(), 1);

    make_due(&fixture).await;
    assert_eq!(deliveries::deliver_due(&fixture.state).await.unwrap(), 1);
    let rows = delivery_rows(&fixture).await;
    assert_eq!(rows[0]["status"], "delivered");
    assert_eq!(rows[0]["attempts"], 2);
    let sent = subscriber.received_requests().await.unwrap();
    assert_eq!(sent[0].body, sent[1].body, "a repeat carries the same id");
}

#[tokio::test]
async fn delivery_gives_up_after_the_last_wait() {
    let fixture = seed().await;
    let subscriber = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(7)
        .mount(&subscriber)
        .await;
    subscribe(&fixture, format!("{}/agent", subscriber.uri())).await;
    receive(&fixture, "msg-dead").await;
    for _ in 0..9 {
        make_due(&fixture).await;
        deliveries::deliver_due(&fixture.state).await.unwrap();
    }
    let rows = delivery_rows(&fixture).await;
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["attempts"], 7);
}

#[tokio::test]
async fn background_loop_isolates_a_slow_subscriber() {
    let fixture = seed().await;
    let slow = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(8)))
        .mount(&slow)
        .await;
    let quick = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&quick)
        .await;
    subscribe(&fixture, format!("{}/slow", slow.uri())).await;
    subscribe(&fixture, format!("{}/quick", quick.uri())).await;
    deliveries::spawn(fixture.state.clone());
    for n in 0..5 {
        receive(&fixture, &format!("msg-{n}")).await;
    }
    let all = async {
        while quick.received_requests().await.unwrap().len() < 5 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(4), all)
        .await
        .expect("the quick subscriber waited for the slow one");
    // One request in flight per subscriber, never the same delivery twice.
    assert_eq!(slow.received_requests().await.unwrap().len(), 1);
}

/// The same fixture on the native engine, with a handle to act as WhatsApp.
async fn native(state: &str) -> (Fixture, SimulatedTransport) {
    let mut fixture = seed().await;
    let whatsapp = SimulatedTransport::new();
    let engine = WhatsappRustEngine::with_transport(Arc::new(whatsapp.clone()));
    engine.seed_instance("line-a", state).await;
    fixture.state.engine = Arc::new(engine.clone());
    fixture.state.native_engine = Some(engine);
    fixture.state.mock_engine = None;
    fixture.state.connect_native_inbound();
    fixture.app = app(fixture.state.clone());
    (fixture, whatsapp)
}

fn event(id: &str) -> InboundEvent {
    InboundEvent {
        message_id: id.into(),
        chat_id: "111@s.whatsapp.net".into(),
        from_me: false,
        push_name: Some("Alice".into()),
        text: Some("from the phone".into()),
        timestamp: Some(1_700_000_000),
        content: Default::default(),
    }
}

#[tokio::test]
async fn native_message_is_stored_once_and_reaches_subscribers() {
    let (fixture, whatsapp) = native("open").await;
    let subscriber = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({ "provider_message_id": "wa-1", "text": "from the phone" }),
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&subscriber)
        .await;
    subscribe(&fixture, format!("{}/agent", subscriber.uri())).await;

    whatsapp.receive("line-a", event("wa-1")).await.unwrap();
    // WhatsApp repeats a message whose acknowledgement was lost.
    whatsapp.receive("line-a", event("wa-1")).await.unwrap();
    assert_eq!(fixture.store.count_inbound_messages().await.unwrap(), 1);
    assert_eq!(deliveries::deliver_due(&fixture.state).await.unwrap(), 1);

    let token = Some(fixture.tenant_b_token.as_str());
    let (_, other) = api(&fixture.app, "GET", "/api/inbound-messages", token, None).await;
    assert_eq!(other, json!([]), "another tenant must not see it");
}

#[tokio::test]
async fn native_message_is_not_acknowledged_until_stored() {
    let (fixture, whatsapp) = native("open").await;
    let fail = "CREATE TRIGGER fail BEFORE INSERT ON inbound_messages
                BEGIN SELECT RAISE(ABORT, 'disk full'); END";
    sqlx::query(fail)
        .execute(fixture.store.pool())
        .await
        .unwrap();
    assert!(whatsapp.receive("line-a", event("wa-2")).await.is_err());

    sqlx::query("DROP TRIGGER fail")
        .execute(fixture.store.pool())
        .await
        .unwrap();
    whatsapp.receive("line-a", event("wa-2")).await.unwrap();
    assert_eq!(fixture.store.count_inbound_messages().await.unwrap(), 1);
}

#[tokio::test]
async fn pairing_code_is_for_administrators_of_the_line() {
    let (fixture, _) = native("close").await;
    let path = format!("/api/instances/{}/pairing-code", fixture.instance_a_id);
    let good = json!({ "phone": "+234 801 234 5678" });
    let ask = |token: String, body: Value| {
        let (app, path) = (fixture.app.clone(), path.clone());
        async move { api(&app, "POST", &path, Some(&token), Some(body)).await }
    };

    let (status, body) = ask(fixture.tenant_a_token.clone(), good.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["code"], "SIMU-LATE");
    let (status, _) = ask(fixture.tenant_b_token.clone(), good.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for bad in ["", "123", "0801234567", "call me"] {
        let (status, _) = ask(fixture.tenant_a_token.clone(), json!({ "phone": bad })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let instance = fixture.store.list_instances_unscoped().await.unwrap();
    let line = instance.iter().find(|i| i.engine_name == "line-a").unwrap();
    let agent = AuthScope::Instance {
        organization_id: line.organization_id,
        tenant_id: line.tenant_id,
        instance_id: line.id,
    };
    let agent = fixture.store.issue_token(agent).await.unwrap();
    let (status, _) = ask(agent.raw_token, good).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

async fn get(fixture: &Fixture, token: &str, path: &str) -> Vec<Value> {
    let (status, rows) = api(&fixture.app, "GET", path, Some(token), None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {rows}");
    rows.as_array().unwrap().clone()
}

#[tokio::test]
async fn lists_are_capped_and_page_through_every_row_once() {
    let fixture = seed().await;
    // One timestamp for every row, so only the id can order them.
    let insert = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 620)
        INSERT INTO inbound_messages
            (id, organization_id, tenant_id, instance_id, provider_message_id, chat_id,
             from_me, payload, created_at)
        SELECT printf('00000000-0000-7000-8000-%012d', i), organization_id, tenant_id, id, printf('m-%04d', i),
               CASE WHEN i % 2 = 0 THEN 'even' ELSE 'odd' END, 0, '{}', '2026-01-01T00:00:00Z'
        FROM n, whatsapp_instances WHERE whatsapp_instances.id = ?";
    sqlx::query(insert)
        .bind(&fixture.instance_a_id)
        .execute(fixture.store.pool())
        .await
        .unwrap();
    let token = fixture.tenant_a_token.as_str();

    let default = get(&fixture, token, "/api/inbound-messages").await;
    assert_eq!(default.len(), 100);
    let greedy = get(&fixture, token, "/api/inbound-messages?limit=100000").await;
    assert_eq!(greedy.len(), 500);
    for action in ["pause", "resume"] {
        let path = format!("/api/instances/{}/{action}", fixture.instance_a_id);
        let (status, _) = api(&fixture.app, "POST", &path, Some(token), None).await;
        assert_eq!(status, StatusCode::OK);
    }
    let audit = get(&fixture, token, "/api/audit-logs?limit=1").await;
    assert_eq!(audit.len(), 1);

    let mut seen = Vec::new();
    let mut path = "/api/inbound-messages?chat_id=even&limit=70".to_string();
    loop {
        let page = get(&fixture, token, &path).await;
        let Some(last) = page.last() else { break };
        path = format!(
            "/api/inbound-messages?chat_id=even&limit=70&before={}",
            last["id"].as_str().unwrap()
        );
        assert!(page.iter().all(|row| row["chat_id"] == "even"));
        seen.extend(
            page.iter()
                .map(|row| row["id"].as_str().unwrap().to_string()),
        );
    }
    let mut expected: Vec<String> = (1..=310)
        .map(|i| format!("00000000-0000-7000-8000-{:012}", i * 2))
        .collect();
    expected.reverse();
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn an_agent_for_one_line_cannot_read_another_lines_deliveries() {
    let fixture = seed().await;
    subscribe(&fixture, "http://127.0.0.1:9/hook".into()).await;
    receive(&fixture, "private").await;
    let tenant = fixture.tenant_a_token.as_str();
    let (status, other) = api(
        &fixture.app,
        "POST",
        "/api/instances",
        Some(tenant),
        Some(json!({ "name": "second line" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{other}");

    let mut seen = Vec::new();
    for instance_id in [other["id"].as_str().unwrap(), &fixture.instance_a_id] {
        let (_, issued) = api(
            &fixture.app,
            "POST",
            "/api/tokens",
            Some(tenant),
            Some(json!({ "scope": "instance", "instance_id": instance_id, "name": "agent" })),
        )
        .await;
        let agent = issued["token"].as_str().unwrap();
        seen.push(get(&fixture, agent, "/api/webhooks/deliveries").await.len());
    }
    assert_eq!(seen, [0, 1]);
}

/// JSON escapes line breaks, quotes and often emoji, so this is ordinary text.
#[tokio::test]
async fn text_with_line_breaks_quotes_and_escaped_emoji_is_stored() {
    let fixture = seed().await;
    let headers = [("x-webhook-secret", fixture.secret_a.as_str())];
    let mut payload = upsert_payload("esc-1", "one\ntwo \"three\" 😀");
    payload["data"]["pushName"] = json!("Ada \"A\" Ö");
    let (status, body) =
        post_webhook(&fixture.app, &fixture.instance_a_id, &headers, &payload).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, messages) = api(
        &fixture.app,
        "GET",
        "/api/inbound-messages",
        Some(&fixture.tenant_a_token),
        None,
    )
    .await;
    assert_eq!(messages[0]["text"], "one\ntwo \"three\" 😀");
    assert_eq!(messages[0]["push_name"], "Ada \"A\" Ö");

    let long = json!({ "low": 1700000000, "high": 0, "unsigned": true });
    for (id, sent) in [
        ("t-1", json!("1700000000")),
        ("t-2", long),
        ("t-3", json!([])),
    ] {
        let mut payload = upsert_payload(id, "hi");
        payload["data"]["messageTimestamp"] = sent;
        let (status, body) =
            post_webhook(&fixture.app, &fixture.instance_a_id, &headers, &payload).await;
        assert_eq!(status, StatusCode::OK, "{id}: {body}");
        assert_eq!(body["inserted"], 1, "{id}");
    }
}

#[tokio::test]
async fn search_finds_stored_text_and_nothing_of_other_tenants() {
    let fixture = seed().await;
    for (id, text) in [
        ("s-1", "The Blue one, 100% sure"),
        ("s-2", "a green one"),
        ("s-3", "blue again"),
    ] {
        let secret = [("x-webhook-secret", fixture.secret_a.as_str())];
        let payload = upsert_payload(id, text);
        let sent = post_webhook(&fixture.app, &fixture.instance_a_id, &secret, &payload).await;
        assert_eq!(sent.0, StatusCode::OK);
    }
    let path = format!(
        "/api/inbound-messages?instance_id={}",
        fixture.instance_a_id
    );
    let ids = |rows: Vec<Value>| -> Vec<String> {
        let id = |row: &Value| row["provider_message_id"].as_str().unwrap().to_string();
        rows.iter().map(id).collect()
    };
    let token = fixture.tenant_a_token.clone();
    let blue = get(&fixture, &token, &format!("{path}&q=BLUE")).await;
    let oldest_shown = blue[0]["id"].as_str().unwrap().to_string();
    assert_eq!(ids(blue), ["s-3", "s-1"]);
    let next = format!("{path}&q=blue&limit=1&before={oldest_shown}");
    assert_eq!(ids(get(&fixture, &token, &next).await), ["s-1"]);
    // Signs that mean something to SQL are only text here.
    assert_eq!(
        ids(get(&fixture, &token, &format!("{path}&q=0%25")).await),
        ["s-1"]
    );
    assert!(get(&fixture, &token, &format!("{path}&q=b_ue"))
        .await
        .is_empty());

    let other = get(
        &fixture,
        &fixture.tenant_b_token,
        "/api/inbound-messages?q=blue",
    )
    .await;
    assert!(other.is_empty());
    let empty = api(
        &fixture.app,
        "GET",
        &format!("{path}&q=%20"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(empty.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn new_messages_arrive_while_waiting_and_none_are_missed() {
    let fixture = seed().await;
    let path = format!("/api/instances/{}/new-messages", fixture.instance_a_id);
    let token = Some(fixture.tenant_a_token.as_str());
    let (status, start) = api(&fixture.app, "GET", &path, token, None).await;
    assert_eq!(status, StatusCode::OK, "{start}");
    assert_eq!(start["messages"], json!([]));
    let next = |cursor: &Value| format!("{path}?after={cursor}");

    // Stored between two requests.
    receive(&fixture, "n-1").await;
    let (_, first) = api(&fixture.app, "GET", &next(&start["cursor"]), token, None).await;
    assert_eq!(first["messages"][0]["provider_message_id"], "n-1");

    // Stored while waiting.
    let waiting = next(&first["cursor"]);
    let started = std::time::Instant::now();
    let ((_, second), ()) = tokio::join!(api(&fixture.app, "GET", &waiting, token, None), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        receive(&fixture, "n-2").await;
    });
    assert_eq!(second["messages"].as_array().unwrap().len(), 1);
    assert_eq!(second["messages"][0]["provider_message_id"], "n-2");
    assert!(started.elapsed() < Duration::from_secs(5));

    // Stopping answers whoever is still waiting.
    let waiting = next(&second["cursor"]);
    let ((status, last), ()) =
        tokio::join!(api(&fixture.app, "GET", &waiting, token, None), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            fixture.store.stop_waiting();
        });
    assert_eq!(status, StatusCode::OK);
    assert_eq!(last["messages"], json!([]));

    let other = Some(fixture.tenant_b_token.as_str());
    let (status, _) = api(&fixture.app, "GET", &next(&json!(0)), other, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
