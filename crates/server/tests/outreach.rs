use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use evolution_core::{
    AuthScope, CampaignStatus, MockEngine, RateLimitDefaults, Store, WhatsAppInstance,
};
use evolution_server::worker::{process_due_jobs, WorkerConfig};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Harness {
    app: axum::Router,
    store: Store,
    mock: MockEngine,
    state: AppState,
    tenant_token: String,
    tenant_b_token: String,
    tenant_id: evolution_core::TenantId,
    tenant_b_id: evolution_core::TenantId,
    instance: WhatsAppInstance,
    instance_b: WhatsAppInstance,
}

async fn harness_memory() -> Harness {
    harness_with_url("sqlite::memory:").await
}

async fn harness_file() -> Harness {
    let path = std::env::temp_dir().join(format!("evolution-outreach-{}.db", uuid::Uuid::new_v4()));
    harness_with_url(&format!("sqlite:{}?mode=rwc", path.display())).await
}

async fn harness_with_url(url: &str) -> Harness {
    let store = Store::connect(url).await.unwrap();
    let mock = MockEngine::new();
    let org = store.insert_organization("Org").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Tenant A").await.unwrap();
    let tenant_b = store.insert_tenant(org.id, "Tenant B").await.unwrap();
    let instance = store
        .insert_instance(org.id, tenant.id, "Line A", "line-a")
        .await
        .unwrap();
    let instance_b = store
        .insert_instance(org.id, tenant.id, "Line B", "line-b")
        .await
        .unwrap();
    mock.seed_instance("line-a", "open").await;
    mock.seed_instance("line-b", "open").await;
    let tenant_token = store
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
    let state = AppState::with_mock(store.clone(), mock.clone());
    Harness {
        app: app(state.clone()),
        store,
        mock,
        state,
        tenant_token: tenant_token.raw_token,
        tenant_b_token: tenant_b_token.raw_token,
        tenant_id: tenant.id,
        tenant_b_id: tenant_b.id,
        instance,
        instance_b,
    }
}

async fn relax_limits(h: &Harness, instance: &WhatsAppInstance) {
    h.store
        .ensure_instance_rate_limit(instance, &RateLimitDefaults::default())
        .await
        .unwrap();
    h.store
        .configure_instance_rate_limit(
            instance.id,
            &RateLimitDefaults {
                daily_cap: 200,
                min_recipient_cooldown_secs: 0,
                max_unreplied_outbound: 50,
                quiet_hours_start: None,
                quiet_hours_end: None,
                jitter_ms_min: 0,
                jitter_ms_max: 0,
            },
            Some(Utc::now() - Duration::days(20)),
        )
        .await
        .unwrap();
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

async fn launch_campaign(
    h: &Harness,
    instance_id: &str,
    recipients: &[&str],
    body: &str,
) -> String {
    let token = Some(h.tenant_token.as_str());
    let (status, campaign) = request(
        &h.app,
        "POST",
        "/api/campaigns",
        token,
        Some(json!({ "instance_id": instance_id, "name": "Launch" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{campaign}");
    let id = campaign["id"].as_str().unwrap().to_string();
    let (status, _) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/recipients"),
        token,
        Some(json!({ "recipients": recipients })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/sequence"),
        token,
        Some(json!({ "steps": [{ "body": body }] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/submit"),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/approve"),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, scheduled) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/schedule"),
        token,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scheduled}");
    id
}

#[tokio::test]
async fn campaign_http_flow_writes_audit_and_sends() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    let id = launch_campaign(&h, &h.instance.id.to_string(), &["111"], "hello unique a").await;
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.sent, 1);
    let (status, campaign) = request(
        &h.app,
        "GET",
        &format!("/api/campaigns/{id}"),
        Some(h.tenant_token.as_str()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(campaign["status"], "completed");
    let logs = h
        .store
        .list_audit_logs(AuthScope::Tenant {
            organization_id: h.instance.organization_id,
            tenant_id: h.tenant_id,
        })
        .await
        .unwrap();
    let actions: Vec<_> = logs.iter().map(|entry| entry.action.as_str()).collect();
    assert!(actions.contains(&"campaign.create"));
    assert!(actions.contains(&"campaign.approve"));
    assert!(actions.contains(&"worker.send"));
}

#[tokio::test]
async fn illegal_campaign_pause_from_draft_is_rejected() {
    let h = harness_memory().await;
    let (status, campaign) = request(
        &h.app,
        "POST",
        "/api/campaigns",
        Some(h.tenant_token.as_str()),
        Some(json!({ "instance_id": h.instance.id.to_string(), "name": "Draft" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = campaign["id"].as_str().unwrap();
    let (status, _) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/pause"),
        Some(h.tenant_token.as_str()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn tenant_b_cannot_read_or_mutate_tenant_a_campaign() {
    let h = harness_memory().await;
    let (status, campaign) = request(
        &h.app,
        "POST",
        "/api/campaigns",
        Some(h.tenant_token.as_str()),
        Some(json!({ "instance_id": h.instance.id.to_string(), "name": "Secret" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = campaign["id"].as_str().unwrap();
    let (status, _) = request(
        &h.app,
        "GET",
        &format!("/api/campaigns/{id}"),
        Some(h.tenant_b_token.as_str()),
        None,
    )
    .await;
    assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND);
    let (status, _) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/recipients"),
        Some(h.tenant_b_token.as_str()),
        Some(json!({ "recipients": ["999"] })),
    )
    .await;
    assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND);
    let _ = h.tenant_b_id;
}

#[tokio::test]
async fn unapproved_campaign_and_calendar_are_never_sent() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    let token = Some(h.tenant_token.as_str());
    let (_, campaign) = request(
        &h.app,
        "POST",
        "/api/campaigns",
        token,
        Some(json!({ "instance_id": h.instance.id.to_string(), "name": "Hold" })),
    )
    .await;
    let id = campaign["id"].as_str().unwrap();
    request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/recipients"),
        token,
        Some(json!({ "recipients": ["111"] })),
    )
    .await;
    request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/sequence"),
        token,
        Some(json!({ "steps": [{ "body": "do not send" }] })),
    )
    .await;
    request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/submit"),
        token,
        None,
    )
    .await;
    request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/approve"),
        token,
        None,
    )
    .await;

    let (_, slots) = request(
        &h.app,
        "POST",
        "/api/calendar/slots",
        token,
        Some(json!({
            "slots": [{
                "instance_id": h.instance.id.to_string(),
                "recipient": "222",
                "title": "Idea",
                "scheduled_at": Utc::now()
            }]
        })),
    )
    .await;
    let slot_id = slots[0]["id"].as_str().unwrap();
    request(
        &h.app,
        "POST",
        &format!("/api/calendar/slots/{slot_id}/draft"),
        token,
        Some(json!({ "body": "calendar draft" })),
    )
    .await;

    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.sent, 0);
    assert!(h.mock.outbound_messages("line-a").await.is_empty());
}

#[tokio::test]
async fn concurrent_workers_do_not_duplicate_sends() {
    let h = harness_file().await;
    relax_limits(&h, &h.instance).await;
    launch_campaign(
        &h,
        &h.instance.id.to_string(),
        &["111", "222", "333", "444"],
        "concurrent unique body",
    )
    .await;
    let state_a = h.state.clone();
    let state_b = h.state.clone();
    let worker_a = WorkerConfig {
        worker_id: "worker-a".into(),
        ..WorkerConfig::for_tests()
    };
    let worker_b = WorkerConfig {
        worker_id: "worker-b".into(),
        ..WorkerConfig::for_tests()
    };
    let (tick_a, tick_b) = tokio::join!(
        process_due_jobs(&state_a, &worker_a),
        process_due_jobs(&state_b, &worker_b)
    );
    let sent = tick_a.unwrap().sent + tick_b.unwrap().sent;
    let outbound = h.mock.outbound_messages("line-a").await;
    assert_eq!(outbound.len(), 4, "duplicate send detected: {outbound:?}");
    assert_eq!(sent, 4);
    // Restarted worker retry must stay idempotent.
    let retry = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(retry.sent, 0);
    assert_eq!(h.mock.outbound_messages("line-a").await.len(), 4);
}

#[tokio::test]
async fn daily_cap_and_warmup_limit_sends() {
    let h = harness_memory().await;
    h.store
        .ensure_instance_rate_limit(&h.instance, &RateLimitDefaults::default())
        .await
        .unwrap();
    h.store
        .configure_instance_rate_limit(
            h.instance.id,
            &RateLimitDefaults {
                daily_cap: 200,
                min_recipient_cooldown_secs: 0,
                max_unreplied_outbound: 50,
                quiet_hours_start: None,
                quiet_hours_end: None,
                jitter_ms_min: 0,
                jitter_ms_max: 0,
            },
            Some(Utc::now()),
        )
        .await
        .unwrap();
    let recipients: Vec<String> = (0..16).map(|n| format!("55{n:02}")).collect();
    let refs: Vec<&str> = recipients.iter().map(String::as_str).collect();
    launch_campaign(&h, &h.instance.id.to_string(), &refs, "warmup body").await;
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.sent, 15, "day-1 warmup cap is 15");
    assert_eq!(h.mock.outbound_messages("line-a").await.len(), 15);

    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    h.store
        .configure_instance_rate_limit(
            h.instance.id,
            &RateLimitDefaults {
                daily_cap: 2,
                min_recipient_cooldown_secs: 0,
                max_unreplied_outbound: 50,
                quiet_hours_start: None,
                quiet_hours_end: None,
                jitter_ms_min: 0,
                jitter_ms_max: 0,
            },
            Some(Utc::now() - Duration::days(20)),
        )
        .await
        .unwrap();
    launch_campaign(&h, &h.instance.id.to_string(), &["1", "2", "3"], "cap body").await;
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.sent, 2);
}

#[tokio::test]
async fn circuit_breaker_trips_on_disconnect_and_error_spike() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    launch_campaign(&h, &h.instance.id.to_string(), &["111"], "disconnect").await;
    h.mock.set_instance_state("line-a", "close").await;
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.sent, 0);
    let limit = h
        .store
        .get_instance_rate_limit(h.instance.id)
        .await
        .unwrap();
    assert!(limit.circuit_open);
    assert!(limit.paused);

    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    launch_campaign(
        &h,
        &h.instance.id.to_string(),
        &["1", "2", "3"],
        "error spike",
    )
    .await;
    h.mock.set_send_failure("line-a", true).await;
    for _ in 0..3 {
        let _ = process_due_jobs(&h.state, &WorkerConfig::for_tests()).await;
    }
    let limit = h
        .store
        .get_instance_rate_limit(h.instance.id)
        .await
        .unwrap();
    assert!(limit.circuit_open, "{limit:?}");
}

#[tokio::test]
async fn opted_out_and_cooldown_recipients_are_not_sent() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    h.store
        .suppress_recipient(
            AuthScope::Tenant {
                organization_id: h.instance.organization_id,
                tenant_id: h.tenant_id,
            },
            h.tenant_id,
            "111",
            "opted_out",
        )
        .await
        .unwrap();
    launch_campaign(
        &h,
        &h.instance.id.to_string(),
        &["111", "222"],
        "suppression body",
    )
    .await;
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.skipped, 1);
    assert_eq!(tick.sent, 1);
    let outbound = h.mock.outbound_messages("line-a").await;
    assert_eq!(outbound.len(), 1);
    assert_eq!(outbound[0].chat_id, "222@s.whatsapp.net");

    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    h.store
        .configure_instance_rate_limit(
            h.instance.id,
            &RateLimitDefaults {
                daily_cap: 200,
                min_recipient_cooldown_secs: 3600,
                max_unreplied_outbound: 50,
                quiet_hours_start: None,
                quiet_hours_end: None,
                jitter_ms_min: 0,
                jitter_ms_max: 0,
            },
            Some(Utc::now() - Duration::days(20)),
        )
        .await
        .unwrap();
    launch_campaign(&h, &h.instance.id.to_string(), &["333"], "first touch").await;
    let first = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(first.sent, 1);
    launch_campaign(&h, &h.instance.id.to_string(), &["333"], "second touch").await;
    let second = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(second.sent, 0);
    assert_eq!(second.deferred, 1);
    assert_eq!(h.mock.outbound_messages("line-a").await.len(), 1);
}

#[tokio::test]
async fn one_way_ratio_pauses_only_the_offending_instance() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    relax_limits(&h, &h.instance_b).await;
    h.store
        .configure_instance_rate_limit(
            h.instance.id,
            &RateLimitDefaults {
                daily_cap: 200,
                min_recipient_cooldown_secs: 0,
                max_unreplied_outbound: 2,
                quiet_hours_start: None,
                quiet_hours_end: None,
                jitter_ms_min: 0,
                jitter_ms_max: 0,
            },
            Some(Utc::now() - Duration::days(20)),
        )
        .await
        .unwrap();
    launch_campaign(
        &h,
        &h.instance.id.to_string(),
        &["1", "2", "3"],
        "one way a",
    )
    .await;
    launch_campaign(&h, &h.instance_b.id.to_string(), &["9"], "healthy b").await;
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert!(tick.sent >= 3, "{tick:?}");
    let limit_a = h
        .store
        .get_instance_rate_limit(h.instance.id)
        .await
        .unwrap();
    let limit_b = h
        .store
        .get_instance_rate_limit(h.instance_b.id)
        .await
        .unwrap();
    assert!(limit_a.paused, "{limit_a:?}");
    assert!(!limit_b.paused, "{limit_b:?}");
    assert_eq!(h.mock.outbound_messages("line-b").await.len(), 1);
    let logs = h
        .store
        .list_audit_logs(AuthScope::Tenant {
            organization_id: h.instance.organization_id,
            tenant_id: h.tenant_id,
        })
        .await
        .unwrap();
    assert!(logs
        .iter()
        .any(|entry| entry.action == "worker.one_way_pause"));
}

#[tokio::test]
async fn paused_instance_does_not_block_sibling_instance() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    relax_limits(&h, &h.instance_b).await;
    launch_campaign(&h, &h.instance.id.to_string(), &["1"], "paused line").await;
    launch_campaign(&h, &h.instance_b.id.to_string(), &["2"], "open line").await;
    h.store
        .trip_instance_circuit(h.instance.id, "manual isolate")
        .await
        .unwrap();
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.sent, 1);
    assert!(h.mock.outbound_messages("line-a").await.is_empty());
    assert_eq!(h.mock.outbound_messages("line-b").await.len(), 1);
}

#[tokio::test]
async fn content_repetition_pauses_instance() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    launch_campaign(
        &h,
        &h.instance.id.to_string(),
        &["1", "2", "3", "4"],
        "identical cold outreach copy",
    )
    .await;
    let mut config = WorkerConfig::for_tests();
    config.enforce_pattern_matchers = true;
    let tick = process_due_jobs(&h.state, &config).await.unwrap();
    let limit = h
        .store
        .get_instance_rate_limit(h.instance.id)
        .await
        .unwrap();
    assert!(limit.paused, "{limit:?} tick={tick:?}");
    assert!(h.mock.outbound_messages("line-a").await.len() < 4);
}

#[tokio::test]
async fn calendar_approved_slot_is_sent_and_resume_is_allowed() {
    let h = harness_memory().await;
    relax_limits(&h, &h.instance).await;
    let token = Some(h.tenant_token.as_str());
    let (_, slots) = request(
        &h.app,
        "POST",
        "/api/calendar/slots",
        token,
        Some(json!({
            "slots": [{
                "instance_id": h.instance.id.to_string(),
                "recipient": "777",
                "title": "Note",
                "scheduled_at": Utc::now()
            }]
        })),
    )
    .await;
    let slot_id = slots[0]["id"].as_str().unwrap();
    request(
        &h.app,
        "POST",
        &format!("/api/calendar/slots/{slot_id}/draft"),
        token,
        Some(json!({ "body": "calendar unique body" })),
    )
    .await;
    request(
        &h.app,
        "POST",
        &format!("/api/calendar/slots/{slot_id}/approve"),
        token,
        None,
    )
    .await;
    let tick = process_due_jobs(&h.state, &WorkerConfig::for_tests())
        .await
        .unwrap();
    assert_eq!(tick.sent, 1);
    let (status, calendar) = request(&h.app, "GET", "/api/calendar", token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(calendar[0]["status"], "sent");

    let id = launch_campaign(&h, &h.instance.id.to_string(), &["888"], "pause me").await;
    // Force sending so pause/resume can be exercised.
    let campaign_id: evolution_core::CampaignId = id.parse().unwrap();
    h.store
        .transition_campaign(
            h.tenant_id,
            campaign_id,
            CampaignStatus::Scheduled,
            CampaignStatus::Sending,
        )
        .await
        .unwrap();
    let (status, paused) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/pause"),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    let (status, resumed) = request(
        &h.app,
        "POST",
        &format!("/api/campaigns/{id}/resume"),
        token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "sending");
}
