use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use evolution_core::{
    AuthScope, MockEngine, NewInboundMessage, StagedSend, StagedSendStatus, Store, WhatsAppInstance,
};
use evolution_server::worker::{process_due_jobs, WorkerConfig, WorkerTick};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    state: AppState,
    mock: MockEngine,
    line: WhatsAppInstance,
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
    let state = AppState::with_mock(store.clone(), mock.clone());
    Fixture {
        app: app(state.clone()),
        state,
        mock,
        line: instance.clone(),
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

const CONTACT: &str = "2348010000001@s.whatsapp.net";

impl Fixture {
    async fn stage(&self, to: &str, text: &str) -> StagedSend {
        let auth = self.store.resolve_bearer(&self.token).await.unwrap();
        let draft = StagedSendStatus::Draft;
        let staged = self
            .store
            .insert_staged_send(&auth, self.line.id, to, text, draft);
        staged.await.unwrap()
    }

    async fn decide(&self, staged: &StagedSend, decision: &str) -> StatusCode {
        let uri = format!("/api/approvals/{}/{decision}", staged.id);
        api(&self.app, "POST", &uri, &self.token, None).await.0
    }

    async fn work(&self, config: WorkerConfig) -> WorkerTick {
        process_due_jobs(&self.state, &config).await.unwrap()
    }

    async fn status(&self, staged: &StagedSend) -> (StagedSendStatus, Option<String>) {
        let auth = self.store.resolve_bearer(&self.token).await.unwrap();
        let now = self.store.get_staged_send(auth.scope, staged.id).await;
        let now = now.unwrap();
        (now.status, now.error)
    }

    async fn sent(&self) -> usize {
        self.mock.outbound_messages("line-a").await.len()
    }

    async fn receive(&self, id: &str) {
        let message = NewInboundMessage {
            instance: self.line.clone(),
            provider_message_id: id.into(),
            chat_id: CONTACT.into(),
            from_me: false,
            push_name: None,
            text: Some("hello".into()),
            content: Default::default(),
            message_timestamp: None,
            payload: Value::Null,
            payload_json: None,
        };
        self.store.insert_inbound_message(message).await.unwrap();
    }
}

/// Approving used to change the status and send nothing.
#[tokio::test]
async fn an_approved_reply_is_sent_once_and_word_for_word() {
    let fixture = seed().await;
    let staged = fixture.stage(CONTACT, "Use {name|title} here").await;
    fixture.work(WorkerConfig::for_tests()).await;
    assert_eq!(fixture.sent().await, 0, "a draft must not be sent");

    let decisions = tokio::join!(
        fixture.decide(&staged, "approve"),
        fixture.decide(&staged, "approve")
    );
    let won = [decisions.0, decisions.1].map(|status| status == StatusCode::OK);
    assert_ne!(won[0], won[1], "{decisions:?}");
    for _ in 0..3 {
        fixture.work(WorkerConfig::for_tests()).await;
    }
    let sent = fixture.mock.outbound_messages("line-a").await;
    assert_eq!(sent.len(), 1);
    assert!(format!("{sent:?}").contains("Use {name|title} here"));
    assert_eq!(
        fixture.status(&staged).await,
        (StagedSendStatus::Sent, None)
    );

    let rejected = fixture.stage(CONTACT, "no").await;
    assert_eq!(fixture.decide(&rejected, "reject").await, StatusCode::OK);
    fixture.work(WorkerConfig::for_tests()).await;
    assert_eq!(fixture.sent().await, 1);
}

#[tokio::test]
async fn an_approved_reply_respects_a_pause_quiet_hours_and_the_cooldown() {
    let fixture = seed().await;
    let staged = fixture.stage(CONTACT, "one").await;
    fixture.decide(&staged, "approve").await;

    let switch = |to: &'static str| {
        let uri = format!("/api/instances/{}/{to}", fixture.line.id);
        let (app, token) = (&fixture.app, &fixture.token);
        async move { api(app, "POST", &uri, token, Some(json!({}))).await.0 }
    };
    assert_eq!(switch("pause").await, StatusCode::OK);
    assert_eq!(fixture.work(WorkerConfig::for_tests()).await.sent, 0);
    assert_eq!(switch("resume").await, StatusCode::OK);

    let set_quiet = |start: Option<i64>, end: Option<i64>| {
        sqlx::query("UPDATE instance_rate_limits SET quiet_hours_start = ?, quiet_hours_end = ?")
            .bind(start)
            .bind(end)
            .execute(fixture.store.pool())
    };
    let now = Utc::now()
        .date_naive()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc();
    let noon = || WorkerConfig {
        now: Some(now),
        ..WorkerConfig::for_tests()
    };
    set_quiet(Some(11), Some(13)).await.unwrap();
    assert_eq!(fixture.work(noon()).await.sent, 0);
    set_quiet(None, None).await.unwrap();
    assert_eq!(fixture.work(WorkerConfig::for_tests()).await.sent, 1);

    // Nothing back from them yet, so a second one waits out the cooldown.
    let second = fixture.stage(CONTACT, "two").await;
    fixture.decide(&second, "approve").await;
    assert_eq!(fixture.work(WorkerConfig::for_tests()).await.sent, 0);
    // They answered: it is a conversation now.
    fixture.receive("m1").await;
    assert_eq!(fixture.work(WorkerConfig::for_tests()).await.sent, 1);
    assert_eq!(fixture.status(&second).await.0, StagedSendStatus::Sent);
}

#[tokio::test]
async fn a_reply_that_cannot_be_sent_says_why_until_it_is_dismissed() {
    let fixture = seed().await;
    let staged = fixture.stage(CONTACT, "hello").await;
    fixture.decide(&staged, "approve").await;
    let auth = fixture.store.resolve_bearer(&fixture.token).await.unwrap();
    let opt_out = fixture.store.suppress_recipient(
        auth.scope,
        fixture.line.tenant_id,
        "+2348010000001",
        "stop",
    );
    opt_out.await.unwrap();
    fixture.work(WorkerConfig::for_tests()).await;
    assert_eq!(fixture.sent().await, 0);

    let (_, queue) = api(&fixture.app, "GET", "/api/approvals", &fixture.token, None).await;
    assert_eq!(queue[0]["status"], "failed");
    assert_eq!(queue[0]["error"], "recipient opted out");
    assert_eq!(
        fixture.decide(&staged, "approve").await,
        StatusCode::CONFLICT
    );
    assert_eq!(fixture.decide(&staged, "reject").await, StatusCode::OK);
    let (_, queue) = api(&fixture.app, "GET", "/api/approvals", &fixture.token, None).await;
    assert_eq!(queue, json!([]));
}

/// A crash mid-send must not leave the reply looking as if it will still go.
#[tokio::test]
async fn a_reply_caught_by_a_restart_is_marked_failed_not_resent() {
    let fixture = seed().await;
    let staged = fixture.stage(CONTACT, "hello").await;
    fixture.decide(&staged, "approve").await;
    sqlx::query("UPDATE outbound_jobs SET status = 'sending'")
        .execute(fixture.store.pool())
        .await
        .unwrap();
    fixture.store.fail_inflight_sending_jobs().await.unwrap();
    let (status, error) = fixture.status(&staged).await;
    assert_eq!(status, StagedSendStatus::Failed);
    assert_eq!(error.as_deref(), Some("worker restarted during send"));
    let later = Utc::now() + Duration::days(2);
    let tick = fixture.work(WorkerConfig {
        now: Some(later),
        ..WorkerConfig::for_tests()
    });
    assert_eq!(tick.await.sent, 0);
}

#[tokio::test]
async fn the_same_answer_to_several_people_does_not_pause_the_number() {
    let fixture = seed().await;
    for index in 0..5 {
        let to = format!("23480100001{index:02}");
        let staged = fixture.stage(&to, "We open at nine tomorrow morning").await;
        fixture.decide(&staged, "approve").await;
    }
    let mut now = Utc::now();
    for minutes in [3, 11, 4, 19, 6, 8] {
        now += Duration::minutes(minutes);
        let config = WorkerConfig {
            enforce_pattern_matchers: true,
            batch_size: 1,
            now: Some(now),
            ..WorkerConfig::for_tests()
        };
        fixture.work(config).await;
    }
    assert_eq!(fixture.sent().await, 5);
}
