use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{
    hash_token, AuthScope, Chat, Message, MockEngine, SendTextRequest, Store, WhatsAppEngine,
};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    store: Store,
    tenant_a_token: String,
    overseer_a_token: String,
    overseer_b_token: String,
    tenant_a_id: String,
    tenant_b_id: String,
    instance_a_id: String,
    instance_b_id: String,
    org_b_id: String,
}

async fn seed() -> Fixture {
    let store = Store::connect_memory().await.unwrap();
    let mock = MockEngine::new();

    let org_a = store.insert_organization("Org A").await.unwrap();
    let org_b = store.insert_organization("Org B").await.unwrap();
    let tenant_a = store.insert_tenant(org_a.id, "Tenant A").await.unwrap();
    let tenant_b = store.insert_tenant(org_a.id, "Tenant B").await.unwrap();
    let tenant_c = store.insert_tenant(org_b.id, "Tenant C").await.unwrap();

    let instance_a = store
        .insert_instance(org_a.id, tenant_a.id, "Line A", "line-a")
        .await
        .unwrap();
    let instance_b = store
        .insert_instance(org_a.id, tenant_b.id, "Line B", "line-b")
        .await
        .unwrap();
    store
        .insert_instance(org_b.id, tenant_c.id, "Line C", "line-c")
        .await
        .unwrap();

    mock.seed_instance("line-a", "open").await;
    mock.seed_instance("line-b", "open").await;
    mock.seed_instance("line-c", "close").await;
    mock.seed_chat(
        "line-a",
        Chat {
            remote_jid: "111@s.whatsapp.net".into(),
            name: Some("Alice".into()),
            unread_count: Some(1),
        },
    )
    .await;
    mock.seed_chat(
        "line-b",
        Chat {
            remote_jid: "222@s.whatsapp.net".into(),
            name: Some("Bob".into()),
            unread_count: Some(0),
        },
    )
    .await;
    mock.seed_message(
        "line-a",
        Message {
            id: "a-1".into(),
            chat_id: "111@s.whatsapp.net".into(),
            from_me: false,
            text: Some("secret-a".into()),
            timestamp: Some(1),
        },
    )
    .await;
    mock.seed_message(
        "line-b",
        Message {
            id: "b-1".into(),
            chat_id: "222@s.whatsapp.net".into(),
            from_me: false,
            text: Some("secret-b".into()),
            timestamp: Some(1),
        },
    )
    .await;

    let tenant_a_token = store
        .issue_token(AuthScope::Tenant {
            organization_id: org_a.id,
            tenant_id: tenant_a.id,
        })
        .await
        .unwrap();
    let overseer_a_token = store
        .issue_token(AuthScope::Overseer {
            organization_id: org_a.id,
        })
        .await
        .unwrap();
    let overseer_b_token = store
        .issue_token(AuthScope::Overseer {
            organization_id: org_b.id,
        })
        .await
        .unwrap();

    let state = AppState::with_mock(store.clone(), mock);
    Fixture {
        app: app(state),
        store,
        tenant_a_token: tenant_a_token.raw_token,
        overseer_a_token: overseer_a_token.raw_token,
        overseer_b_token: overseer_b_token.raw_token,
        tenant_a_id: tenant_a.id.to_string(),
        tenant_b_id: tenant_b.id.to_string(),
        instance_a_id: instance_a.id.to_string(),
        instance_b_id: instance_b.id.to_string(),
        org_b_id: org_b.id.to_string(),
    }
}

async fn request(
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

fn denied(status: StatusCode) -> bool {
    status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND
}

#[tokio::test]
async fn health_is_public() {
    let fixture = seed().await;
    let (status, body) = request(&fixture.app, "GET", "/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn missing_and_invalid_tokens_return_401() {
    let fixture = seed().await;
    let (missing, _) = request(&fixture.app, "GET", "/api/tenants", None, None).await;
    assert_eq!(missing, StatusCode::UNAUTHORIZED);

    let (invalid, _) = request(
        &fixture.app,
        "GET",
        "/api/tenants",
        Some("evr_not_a_real_token"),
        None,
    )
    .await;
    assert_eq!(invalid, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn tokens_are_stored_hashed() {
    let fixture = seed().await;
    let hashes: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM scoped_tokens")
        .fetch_all(fixture.store.pool())
        .await
        .unwrap();
    assert!(!hashes.is_empty());
    for hash in &hashes {
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, &fixture.tenant_a_token);
        assert_ne!(hash, &fixture.overseer_a_token);
    }
    assert!(hashes.contains(&hash_token(&fixture.tenant_a_token)));
    assert!(hashes.contains(&hash_token(&fixture.overseer_a_token)));

    let raw_hits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scoped_tokens WHERE token_hash = ? OR token_hash = ?",
    )
    .bind(&fixture.tenant_a_token)
    .bind(&fixture.overseer_a_token)
    .fetch_one(fixture.store.pool())
    .await
    .unwrap();
    assert_eq!(raw_hits, 0);
}

#[tokio::test]
async fn tenant_a_cannot_read_or_mutate_tenant_b() {
    let fixture = seed().await;
    let token = Some(fixture.tenant_a_token.as_str());

    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!("/api/tenants/{}", fixture.tenant_b_id),
        token,
        None,
    )
    .await;
    assert!(denied(status), "get tenant B: {status}");

    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}", fixture.instance_b_id),
        token,
        None,
    )
    .await;
    assert!(denied(status), "get instance B: {status}");

    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}/status", fixture.instance_b_id),
        token,
        None,
    )
    .await;
    assert!(denied(status), "status B: {status}");

    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}/chats", fixture.instance_b_id),
        token,
        None,
    )
    .await;
    assert!(denied(status), "chats B: {status}");

    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!(
            "/api/instances/{}/messages?chat_id=222@s.whatsapp.net",
            fixture.instance_b_id
        ),
        token,
        None,
    )
    .await;
    assert!(denied(status), "messages B: {status}");

    let (status, _) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/messages", fixture.instance_b_id),
        token,
        Some(json!({ "to": "222", "text": "cross-tenant" })),
    )
    .await;
    assert!(denied(status), "send B: {status}");

    let (status, _) = request(
        &fixture.app,
        "POST",
        &format!("/api/tenants/{}/instances", fixture.tenant_b_id),
        token,
        Some(json!({ "name": "stolen", "engine_name": "stolen-line" })),
    )
    .await;
    assert!(denied(status), "create instance on B: {status}");

    let (status, body) = request(&fixture.app, "GET", "/api/audit-logs", token, None).await;
    assert_eq!(status, StatusCode::OK);
    let logs = body.as_array().unwrap();
    assert!(logs.iter().all(|entry| {
        entry["tenant_id"].as_str() == Some(fixture.tenant_a_id.as_str())
            || entry["tenant_id"].is_null()
    }));
    assert!(logs
        .iter()
        .all(|entry| entry["tenant_id"].as_str() != Some(fixture.tenant_b_id.as_str())));
}

#[tokio::test]
async fn tenant_can_read_own_chats_and_messages() {
    let fixture = seed().await;
    let token = Some(fixture.tenant_a_token.as_str());
    let (status, chats) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}/chats", fixture.instance_a_id),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(chats[0]["remote_jid"], "111@s.whatsapp.net");

    let (status, messages) = request(
        &fixture.app,
        "GET",
        &format!(
            "/api/instances/{}/messages?chat_id=111@s.whatsapp.net",
            fixture.instance_a_id
        ),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(messages[0]["text"], "secret-a");
}

#[tokio::test]
async fn overseer_manages_own_org_and_is_rejected_on_another() {
    let fixture = seed().await;
    let token = Some(fixture.overseer_a_token.as_str());

    let (status, tenants) = request(&fixture.app, "GET", "/api/tenants", token, None).await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = tenants
        .as_array()
        .unwrap()
        .iter()
        .map(|tenant| tenant["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"Tenant A"));
    assert!(names.contains(&"Tenant B"));
    assert!(!names.contains(&"Tenant C"));

    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}", fixture.instance_a_id),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}", fixture.instance_b_id),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, created) = request(
        &fixture.app,
        "POST",
        "/api/tenants",
        token,
        Some(json!({ "name": "Tenant D" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], "Tenant D");

    let (status, org) = request(&fixture.app, "GET", "/api/organization", token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(org["name"], "Org A");
    assert_ne!(org["id"], fixture.org_b_id);

    let other = Some(fixture.overseer_b_token.as_str());
    let (status, _) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}", fixture.instance_a_id),
        other,
        None,
    )
    .await;
    assert!(
        denied(status),
        "org B overseer reading org A instance: {status}"
    );

    let (status, tenants_b) = request(&fixture.app, "GET", "/api/tenants", other, None).await;
    assert_eq!(status, StatusCode::OK);
    let names_b: Vec<&str> = tenants_b
        .as_array()
        .unwrap()
        .iter()
        .map(|tenant| tenant["name"].as_str().unwrap())
        .collect();
    assert_eq!(names_b, vec!["Tenant C"]);
}

#[tokio::test]
async fn mutating_endpoints_write_append_only_audit_logs() {
    let fixture = seed().await;
    let token = Some(fixture.overseer_a_token.as_str());

    let (status, _) = request(
        &fixture.app,
        "POST",
        "/api/tenants",
        token,
        Some(json!({ "name": "Audited Tenant" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/messages", fixture.instance_a_id),
        Some(fixture.tenant_a_token.as_str()),
        Some(json!({ "to": "111", "text": "hello" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, logs) = request(&fixture.app, "GET", "/api/audit-logs", token, None).await;
    assert_eq!(status, StatusCode::OK);
    let actions: Vec<&str> = logs
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["action"].as_str().unwrap())
        .collect();
    assert!(actions.contains(&"tenant.create"));
    assert!(actions.contains(&"message.send_text"));

    let update = sqlx::query("UPDATE audit_logs SET action = 'tampered'")
        .execute(fixture.store.pool())
        .await;
    assert!(update.is_err(), "audit log updates must be rejected");

    let delete = sqlx::query("DELETE FROM audit_logs")
        .execute(fixture.store.pool())
        .await;
    assert!(delete.is_err(), "audit log deletes must be rejected");
}

#[tokio::test]
async fn tenant_cannot_create_tenants_or_issue_tokens() {
    let fixture = seed().await;
    let token = Some(fixture.tenant_a_token.as_str());
    let (status, _) = request(
        &fixture.app,
        "POST",
        "/api/tenants",
        token,
        Some(json!({ "name": "Nope" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = request(
        &fixture.app,
        "POST",
        "/api/tokens",
        token,
        Some(json!({ "scope": "overseer" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mock_engine_send_text_is_deterministic() {
    let engine = MockEngine::new();
    engine.seed_instance("line-a", "open").await;
    let sent = engine
        .send_text(
            "line-a",
            SendTextRequest {
                to: "111".into(),
                text: "ping".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.text, "ping");
    let messages = engine
        .get_messages("line-a", "111@s.whatsapp.net")
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
}

#[tokio::test]
async fn engine_name_belongs_to_one_organisation() {
    let fixture = seed().await;
    let token = Some(fixture.overseer_b_token.as_str());
    let (_, tenants) = request(&fixture.app, "GET", "/api/tenants", token, None).await;
    let path = format!(
        "/api/tenants/{}/instances",
        tenants[0]["id"].as_str().unwrap()
    );
    // Same name as organisation A's line: it would open A's WhatsApp session.
    for taken in ["line-a", "LINE-A"] {
        let body = json!({ "name": "Mine", "engine_name": taken });
        let (status, _) = request(&fixture.app, "POST", &path, token, Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{taken}");
    }
    for unsafe_name in ["../line-a", "a/b", "a?x=1", "a b", "é"] {
        let body = json!({ "name": "Mine", "engine_name": unsafe_name });
        let (status, _) = request(&fixture.app, "POST", &path, token, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{unsafe_name}");
    }
    let body = json!({ "name": "Mine", "engine_name": "org-b_line2" });
    let (status, _) = request(&fixture.app, "POST", &path, token, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn derived_engine_name_avoids_one_already_in_use() {
    let fixture = seed().await;
    let token = Some(fixture.overseer_b_token.as_str());
    let (_, tenants) = request(&fixture.app, "GET", "/api/tenants", token, None).await;
    let long = "Lagos Sales & Support ".repeat(8);
    for name in ["Line A", long.as_str()] {
        let body = json!({ "tenant_id": tenants[0]["id"], "name": name });
        let (status, made) =
            request(&fixture.app, "POST", "/api/instances", token, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_ne!(made["engine_name"], "line-a");
    }
}
