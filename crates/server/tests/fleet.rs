use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{AuthScope, MockEngine, Store};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    store: Store,
    overseer: String,
    tenant_a: String,
    tenant_b: String,
    tenant_a_id: String,
    instance_a_id: String,
    instance_b_id: String,
}

async fn seed() -> Fixture {
    let store = Store::connect_memory().await.unwrap();
    let mock = MockEngine::new();
    let org = store.insert_organization("Org").await.unwrap();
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
    mock.seed_instance("line-a", "open").await;
    mock.seed_instance("line-b", "open").await;
    let overseer = store
        .issue_token(AuthScope::Overseer {
            organization_id: org.id,
        })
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
    Fixture {
        app: app(AppState::with_mock(store.clone(), mock)),
        store,
        overseer: overseer.raw_token,
        tenant_a: tenant_a_token.raw_token,
        tenant_b: tenant_b_token.raw_token,
        tenant_a_id: tenant_a.id.to_string(),
        instance_a_id: instance_a.id.to_string(),
        instance_b_id: instance_b.id.to_string(),
    }
}

async fn request(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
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
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into()))
    };
    (status, value)
}

#[tokio::test]
async fn overseer_and_tenant_admin_can_register_multiple_whatsapp_numbers() {
    let fixture = seed().await;
    let (status, created) = request(
        &fixture.app,
        "POST",
        "/api/instances",
        &fixture.overseer,
        Some(json!({
            "tenant_id": fixture.tenant_a_id,
            "name": "Lagos Sales",
            "engine": "evolution",
            "engine_name": "lagos-sales"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    // The server has one engine. An older client that still names one is
    // answered with the engine the number really uses.
    assert_eq!(created["engine_kind"], "mock");

    let (status, native) = request(
        &fixture.app,
        "POST",
        "/api/instances",
        &fixture.tenant_a,
        Some(json!({
            "name": "Abuja Support",
            "engine": "whatsapp-rust"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{native}");
    assert_eq!(native["engine_kind"], "mock");

    for blank in ["", "   "] {
        let (status, refused) = request(
            &fixture.app,
            "POST",
            "/api/instances",
            &fixture.tenant_a,
            Some(json!({ "name": blank })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(refused["message"], "name is required");
    }

    let (status, qr) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}/qr", created["id"].as_str().unwrap()),
        &fixture.tenant_a,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{qr}");
    assert!(qr["code"].as_str().unwrap().contains("MOCK-QR"));

    let (status, denied) = request(
        &fixture.app,
        "POST",
        "/api/instances",
        &fixture.tenant_b,
        Some(json!({
            "tenant_id": fixture.tenant_a_id,
            "name": "Stolen",
            "engine": "evolution"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
}

#[tokio::test]
async fn pause_resume_and_breaker_reset_are_audited_and_scoped() {
    let fixture = seed().await;
    let (status, paused) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/pause", fixture.instance_a_id),
        &fixture.tenant_a,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["paused"], true);

    let (status, _) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/pause", fixture.instance_a_id),
        &fixture.tenant_b,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, resumed) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/resume", fixture.instance_a_id),
        &fixture.tenant_a,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["paused"], false);

    let scope = fixture
        .store
        .resolve_bearer(&fixture.overseer)
        .await
        .unwrap()
        .scope;
    let instance = fixture
        .store
        .get_instance(scope, fixture.instance_a_id.parse().unwrap())
        .await
        .unwrap();
    fixture
        .store
        .ensure_instance_rate_limit(&instance, &evolution_core::RateLimitDefaults::default())
        .await
        .unwrap();
    fixture
        .store
        .trip_instance_circuit(instance.id, "spike")
        .await
        .unwrap();
    let (status, reset) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/breaker/reset", fixture.instance_a_id),
        &fixture.overseer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reset}");
    assert_eq!(reset["circuit_open"], false);
    assert_eq!(reset["consecutive_errors"], 0);

    let logs = fixture
        .store
        .list_audit_logs_filtered(
            scope,
            &evolution_core::AuditLogFilter {
                action: Some("instance.breaker.reset".into()),
                instance_id: Some(fixture.instance_a_id.parse().unwrap()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(logs
        .iter()
        .any(|log| log.action == "instance.breaker.reset"));
}

#[tokio::test]
async fn kill_switch_and_rate_limit_patch_respect_scope() {
    let fixture = seed().await;
    let (status, patched) = request(
        &fixture.app,
        "PATCH",
        &format!("/api/instances/{}/rate-limits", fixture.instance_a_id),
        &fixture.tenant_a,
        Some(json!({
            "daily_cap": 40,
            "quiet_hours_start": 22,
            "quiet_hours_end": 7,
            "timezone": "Africa/Lagos"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["daily_cap"], 40);
    assert_eq!(patched["timezone"], "Africa/Lagos");

    let (status, killed) = request(
        &fixture.app,
        "POST",
        "/api/fleet/kill-switch",
        &fixture.overseer,
        Some(json!({ "paused": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{killed}");
    assert_eq!(killed["updated"].as_array().unwrap().len(), 2);

    let (status, tenant_kill) = request(
        &fixture.app,
        "POST",
        "/api/fleet/kill-switch",
        &fixture.tenant_a,
        Some(json!({ "paused": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tenant_kill}");
    assert_eq!(tenant_kill["updated"].as_array().unwrap().len(), 1);

    let (status, cross) = request(
        &fixture.app,
        "POST",
        "/api/fleet/kill-switch",
        &fixture.tenant_b,
        Some(json!({
            "paused": true,
            "instance_id": fixture.instance_a_id
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{cross}");
}

#[tokio::test]
async fn quiet_hours_can_be_turned_off_and_are_never_half_set() {
    let fixture = seed().await;
    let path = format!("/api/instances/{}/rate-limits", fixture.instance_a_id);
    let window = json!({ "quiet_hours_start": 22, "quiet_hours_end": 7 });
    for method in ["PATCH", "POST"] {
        let send = |body| request(&fixture.app, method, &path, &fixture.tenant_a, Some(body));
        let (status, set) = send(window.clone()).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        assert_eq!(set["quiet_hours_start"], 22);

        for wrong in [
            json!({ "quiet_hours_start": null }),
            json!({ "quiet_hours_end": 24 }),
            json!({ "quiet_hours_end": 22 }),
        ] {
            let (status, body) = send(wrong).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
        // Another setting leaves them alone.
        let (_, kept) = send(json!({ "daily_cap": 40 })).await;
        assert_eq!(kept["quiet_hours_start"], 22);
        assert_eq!(kept["quiet_hours_end"], 7);

        let off = json!({ "quiet_hours_start": null, "quiet_hours_end": null });
        let (status, cleared) = send(off).await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        assert!(cleared["quiet_hours_start"].is_null(), "{cleared}");
        assert!(cleared["quiet_hours_end"].is_null(), "{cleared}");
    }
}

#[tokio::test]
async fn instance_agent_scope_and_token_revoke_invalidate_cache() {
    let fixture = seed().await;
    let (status, issued) = request(
        &fixture.app,
        "POST",
        "/api/tokens",
        &fixture.tenant_a,
        Some(json!({
            "scope": "instance",
            "instance_id": fixture.instance_a_id,
            "name": "inbox-agent"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let agent = issued["token"].as_str().unwrap().to_string();
    assert!(agent.starts_with("evr_"));

    let (status, listed) =
        request(&fixture.app, "GET", "/api/tokens", &fixture.tenant_a, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let listed_text = listed.to_string();
    assert!(listed_text.contains("evr_"));
    assert!(!listed_text.contains(&agent));
    assert!(!listed_text.contains("token_hash"));

    let (status, me) = request(&fixture.app, "GET", "/api/me", &agent, None).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["scope"]["kind"], "instance");

    let (status, own) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}", fixture.instance_a_id),
        &agent,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{own}");

    let (status, other) = request(
        &fixture.app,
        "GET",
        &format!("/api/instances/{}", fixture.instance_b_id),
        &agent,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{other}");

    let (status, staged) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/stage-send", fixture.instance_a_id),
        &agent,
        Some(json!({ "to": "111@s.whatsapp.net", "text": "hello" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{staged}");

    let (status, pause_denied) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/pause", fixture.instance_a_id),
        &agent,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{pause_denied}");

    let token_id = issued["token_id"].as_str().unwrap();
    let (status, revoked) = request(
        &fixture.app,
        "POST",
        &format!("/api/tokens/{token_id}/revoke"),
        &fixture.tenant_a,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{revoked}");
    let (status, _) = request(&fixture.app, "GET", "/api/me", &agent, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn webhook_rotation_accepts_previous_secret_during_grace_window() {
    let fixture = seed().await;
    fixture
        .store
        .set_webhook_secret(fixture.instance_a_id.parse().unwrap(), "whsec_old")
        .await
        .unwrap();
    let (status, rotated) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/webhook-secret", fixture.instance_a_id),
        &fixture.tenant_a,
        Some(json!({ "grace_hours": 24 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{rotated}");
    let new_secret = rotated["secret"].as_str().unwrap();

    let payload = json!({
        "event": "messages.upsert",
        "data": { "key": { "id": "m1", "remoteJid": "111@s.whatsapp.net", "fromMe": false }, "message": { "conversation": "hi" } }
    });
    let old = Request::builder()
        .method("POST")
        .uri(format!("/webhooks/evolution/{}", fixture.instance_a_id))
        .header("content-type", "application/json")
        .header("x-webhook-secret", "whsec_old")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let response = fixture.app.clone().oneshot(old).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let new = Request::builder()
        .method("POST")
        .uri(format!("/webhooks/evolution/{}", fixture.instance_a_id))
        .header("content-type", "application/json")
        .header("x-webhook-secret", new_secret)
        .body(Body::from(
            json!({
                "event": "messages.upsert",
                "data": { "key": { "id": "m2", "remoteJid": "111@s.whatsapp.net", "fromMe": false }, "message": { "conversation": "hi2" } }
            })
            .to_string(),
        ))
        .unwrap();
    let response = fixture.app.clone().oneshot(new).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn request_edit_and_audit_outcome_filters() {
    let fixture = seed().await;
    let (status, staged) = request(
        &fixture.app,
        "POST",
        &format!("/api/instances/{}/stage-send", fixture.instance_a_id),
        &fixture.tenant_a,
        Some(json!({ "to": "111@s.whatsapp.net", "text": "draft body" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{staged}");
    let id = staged["id"].as_str().unwrap();
    let (status, edited) = request(
        &fixture.app,
        "POST",
        &format!("/api/approvals/{id}/request-edit"),
        &fixture.tenant_a,
        Some(json!({ "note": "soften the CTA" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["status"], "needs_edit");

    let (status, logs) = request(
        &fixture.app,
        "GET",
        "/api/audit-logs?outcome=allowed&action=approval.staged_send.request_edit",
        &fixture.overseer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{logs}");
    assert!(logs
        .as_array()
        .unwrap()
        .iter()
        .any(|log| log["action"] == "approval.staged_send.request_edit"));

    let (status, blocked) = request(
        &fixture.app,
        "GET",
        "/api/audit-logs?outcome=blocked",
        &fixture.tenant_b,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert!(blocked.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_new_number_has_no_daily_limit_until_its_owner_sets_one() {
    let fixture = seed().await;
    let uri = format!("/api/instances/{}/rate-limits", fixture.instance_a_id);
    let patch = |body: Value| request(&fixture.app, "PATCH", &uri, &fixture.tenant_a, Some(body));
    let fleet = || {
        request(
            &fixture.app,
            "GET",
            "/api/fleet/overview",
            &fixture.tenant_a,
            None,
        )
    };

    let (_, overview) = fleet().await;
    let row = &overview["instances"][0];
    for unset in ["daily_cap", "effective_cap", "warmup_day", "warmup_tier"] {
        assert!(row[unset].is_null(), "{unset}: {row}");
    }
    assert!(overview["warmup_cap_total"].is_null());

    let today = chrono::Utc::now().to_rfc3339();
    let (status, set) = patch(json!({ "daily_cap": 60, "warmup_started_at": today })).await;
    assert_eq!(status, StatusCode::OK, "{set}");
    let (_, overview) = fleet().await;
    assert_eq!(overview["instances"][0]["daily_cap"], 60);
    assert_eq!(overview["instances"][0]["effective_cap"], 15);
    assert_eq!(overview["warmup_cap_total"], 15);

    // Saving something else keeps both; null removes one.
    patch(json!({ "timezone": "Africa/Lagos" })).await;
    let (_, kept) = patch(json!({ "warmup_started_at": null })).await;
    assert_eq!(kept["daily_cap"], 60);
    assert!(kept["warmup_started_at"].is_null());
    let (_, cleared) = patch(json!({ "daily_cap": null })).await;
    assert!(cleared["daily_cap"].is_null());

    for wrong in [0, -5] {
        for method in ["PATCH", "POST"] {
            let body = json!({ "daily_cap": wrong });
            let (status, _) =
                request(&fixture.app, method, &uri, &fixture.tenant_a, Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {wrong}");
        }
    }
}

#[tokio::test]
async fn an_agent_cannot_lift_the_limits_on_its_own_number() {
    let fixture = seed().await;
    let instance = fixture
        .store
        .list_instances_unscoped()
        .await
        .unwrap()
        .into_iter()
        .find(|instance| instance.id.to_string() == fixture.instance_a_id)
        .unwrap();
    let agent = fixture
        .store
        .issue_token(AuthScope::Instance {
            organization_id: instance.organization_id,
            tenant_id: instance.tenant_id,
            instance_id: instance.id,
        })
        .await
        .unwrap()
        .raw_token;
    for (method, path) in [
        ("POST", "rate-limits"),
        ("PATCH", "rate-limits"),
        ("POST", "inbound-replies"),
        ("POST", "breaker/reset"),
        ("POST", "resume"),
    ] {
        let uri = format!("/api/instances/{}/{path}", instance.id);
        let (status, body) = request(&fixture.app, method, &uri, &agent, Some(json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
    }
}
