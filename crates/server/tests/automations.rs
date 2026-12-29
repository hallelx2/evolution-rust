//! Rules on incoming messages: what they match, what they do, and what stops
//! them from talking to themselves or to another bot.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use evolution_core::{
    AuthScope, MockEngine, NewInboundMessage, StagedSend, StagedSendStatus, Store, WhatsAppInstance,
};
use evolution_server::worker::{process_due_jobs, WorkerConfig};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const CONTACT: &str = "2348010000001@s.whatsapp.net";

struct Fixture {
    app: axum::Router,
    state: AppState,
    store: Store,
    mock: MockEngine,
    line: WhatsAppInstance,
    other: WhatsAppInstance,
    admin: String,
    agent: String,
    other_admin: String,
    scope: AuthScope,
    now: DateTime<Utc>,
}

async fn seed() -> Fixture {
    let store = Store::connect_memory().await.unwrap();
    let mock = MockEngine::new();
    let org = store.insert_organization("Org").await.unwrap();
    let mut scopes = Vec::new();
    let mut lines = Vec::new();
    for name in ["line-a", "line-b"] {
        let tenant = store.insert_tenant(org.id, name).await.unwrap();
        let line = store.insert_instance(org.id, tenant.id, name, name).await;
        mock.seed_instance(name, "open").await;
        lines.push(line.unwrap());
        scopes.push(AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant.id,
        });
    }
    let agent = AuthScope::Instance {
        organization_id: org.id,
        tenant_id: lines[0].tenant_id,
        instance_id: lines[0].id,
    };
    let state = AppState::with_mock(store.clone(), mock.clone());
    Fixture {
        app: app(state.clone()),
        state,
        admin: store.issue_token(scopes[0]).await.unwrap().raw_token,
        other_admin: store.issue_token(scopes[1]).await.unwrap().raw_token,
        agent: store.issue_token(agent).await.unwrap().raw_token,
        other: lines.remove(1),
        line: lines.remove(0),
        scope: scopes[0],
        mock,
        store,
        now: Utc::now(),
    }
}

impl Fixture {
    async fn call(&self, token: &str, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn rule(&self, when: Value, then: Value) -> Value {
        let rule = json!({ "name": "rule", "when": [when], "then": [then] });
        let (status, body) = self
            .call(&self.admin, "POST", "/api/automations", rule)
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }

    async fn auto_send(&self) {
        let uri = format!("/api/instances/{}/auto-send", self.line.id);
        let on = json!({ "enabled": true });
        let (status, body) = self.call(&self.admin, "PUT", &uri, on.clone()).await;
        assert_eq!((status, body), (StatusCode::OK, on.clone()));
        assert_eq!(self.call(&self.agent, "GET", &uri, json!({})).await.1, on);
        let (status, _) = self.call(&self.agent, "PUT", &uri, on).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    async fn store_message(&self, id: &str, chat: &str, from_me: bool, text: &str, sent: i64) {
        let message = NewInboundMessage {
            instance: self.line.clone(),
            provider_message_id: id.into(),
            chat_id: chat.into(),
            from_me,
            push_name: Some("Ada".into()),
            text: Some(text.into()),
            content: Default::default(),
            message_timestamp: Some(sent),
            payload: Value::Null,
            payload_json: None,
        };
        self.store.insert_inbound_message(message).await.unwrap();
    }

    /// Receive a message now and run the rules on it.
    async fn receive(&self, id: &str, text: &str) -> usize {
        let sent = Utc::now().timestamp();
        self.store_message(id, CONTACT, false, text, sent).await;
        self.store.run_automations(10, self.now).await.unwrap()
    }

    async fn staged(&self) -> Vec<StagedSend> {
        self.store
            .list_staged_sends(self.scope, None)
            .await
            .unwrap()
    }

    async fn work(&self) -> usize {
        let config = WorkerConfig {
            now: Some(self.now),
            ..WorkerConfig::for_tests()
        };
        process_due_jobs(&self.state, &config).await.unwrap().sent
    }

    /// What the rules did, oldest first: outcome and result.
    async fn log(&self) -> Vec<(String, String)> {
        let mut logs = self.store.list_audit_logs(self.scope).await.unwrap();
        logs.reverse();
        logs.into_iter()
            .filter(|log| log.action == "automation.run")
            .map(|log| {
                (
                    log.outcome,
                    log.details["result"].as_str().unwrap_or("").into(),
                )
            })
            .collect()
    }
}

fn keyword(word: &str) -> Value {
    json!({ "type": "keyword", "words": [word] })
}

fn says(text: &str) -> Value {
    json!({ "type": "reply", "text": text })
}

#[tokio::test]
async fn a_reply_is_a_draft_until_auto_send_is_on() {
    let fixture = seed().await;
    fixture.rule(keyword("price"), says("It is 5,000")).await;
    assert_eq!(fixture.receive("m1", "hello").await, 1);
    assert!(fixture.staged().await.is_empty());
    fixture.receive("m2", "What's the price?").await;
    let staged = fixture.staged().await;
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].status, StagedSendStatus::Draft);
    assert_eq!(staged[0].to_jid, CONTACT);
    assert_eq!(fixture.work().await, 0);

    // A delivery of the same message again changes nothing.
    assert_eq!(fixture.receive("m2", "What's the price?").await, 0);
    assert_eq!(fixture.staged().await.len(), 1);

    let reject = format!("/api/approvals/{}/reject", staged[0].id);
    fixture
        .call(&fixture.admin, "POST", &reject, json!({}))
        .await;
    fixture.auto_send().await;
    fixture.receive("m3", "price").await;
    assert_eq!(fixture.work().await, 1);
    let sent = fixture.mock.outbound_messages("line-a").await;
    assert_eq!(sent.len(), 1);
    assert_eq!(fixture.staged().await[1].status, StagedSendStatus::Sent);
}

#[tokio::test]
async fn first_contact_and_out_of_hours_and_regex_match() {
    let fixture = seed().await;
    let note = |text: &str| json!({ "type": "note", "text": text });
    fixture
        .rule(json!({ "type": "first_contact" }), note("new"))
        .await;
    let regex = json!({ "type": "regex", "pattern": "#[0-9]+" });
    fixture.rule(regex, note("order")).await;
    // Open for the one hour that starts twelve hours from now.
    let open = (Utc::now() + Duration::hours(12)).format("%H").to_string();
    let open: i64 = open.parse().unwrap();
    let closed = json!({ "type": "out_of_hours", "open": open, "close": (open + 1) % 24,
        "timezone": "UTC" });
    fixture.rule(closed, note("late")).await;

    fixture.receive("m1", "hi").await;
    fixture.receive("m2", "about #12").await;
    fixture.receive("m3", "about #13").await;
    let line = fixture.line.id;
    let notes = fixture
        .store
        .get_contact_notes(fixture.scope, line, CONTACT);
    assert_eq!(notes.await.unwrap().unwrap().notes, "new\nlate\norder");
}

/// The loop guard: no rule sees our own messages, and another bot that
/// answers every reply gets a few and then silence, even with no cooldown.
#[tokio::test]
async fn a_rule_never_answers_itself_or_keeps_a_bot_talking() {
    let mut fixture = seed().await;
    let anything = json!({ "type": "regex", "pattern": "." });
    fixture.rule(anything, says("Thanks, noted")).await;
    fixture.auto_send().await;
    let limits = format!("/api/instances/{}/rate-limits", fixture.line.id);
    fixture
        .call(&fixture.admin, "GET", &limits, json!({}))
        .await;
    let changed = sqlx::query(
        "UPDATE instance_rate_limits
         SET min_recipient_cooldown_secs = 0, daily_cap = 1000, max_unreplied_outbound = 1000",
    )
    .execute(fixture.store.pool())
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);

    let sent = Utc::now().timestamp();
    for (id, chat, from_me) in [
        ("own", CONTACT, true),
        ("group", "120363@g.us", false),
        ("status", "status@broadcast", false),
    ] {
        fixture
            .store_message(id, chat, from_me, "Thanks, noted", sent)
            .await;
    }
    assert_eq!(
        fixture
            .store
            .run_automations(10, fixture.now)
            .await
            .unwrap(),
        0
    );

    for round in 0..20 {
        fixture.now += Duration::seconds(5);
        fixture
            .receive(&format!("bot-{round}"), "Thanks, noted")
            .await;
        fixture.work().await;
    }
    assert_eq!(fixture.mock.outbound_messages("line-a").await.len(), 3);
    let (outcome, why) = fixture.log().await.pop().unwrap();
    assert_eq!(outcome, "blocked");
    assert_eq!(why, "too many automatic replies to this chat today");
}

#[tokio::test]
async fn a_reply_waits_for_the_cooldown_quiet_hours_and_people() {
    let mut fixture = seed().await;
    fixture.rule(keyword("price"), says("5,000")).await;
    fixture.auto_send().await;
    // Three at once get one answer.
    let sent = Utc::now().timestamp();
    for id in ["a", "b", "c"] {
        fixture
            .store_message(id, CONTACT, false, "price", sent)
            .await;
    }
    fixture
        .store
        .run_automations(10, fixture.now)
        .await
        .unwrap();
    assert_eq!(fixture.staged().await.len(), 1);

    let quiet = |start: Option<i64>, end: Option<i64>| {
        sqlx::query("UPDATE instance_rate_limits SET quiet_hours_start = ?, quiet_hours_end = ?")
            .bind(start)
            .bind(end)
            .execute(fixture.store.pool())
    };
    fixture.work().await;
    assert_eq!(fixture.mock.outbound_messages("line-a").await.len(), 1);
    fixture.receive("d", "price").await;
    assert_eq!(
        fixture.log().await.pop().unwrap().1,
        "the contact is in cooldown"
    );

    // A day later the rule may answer again, but not in quiet hours.
    let hour: i64 = fixture.now.format("%H").to_string().parse().unwrap();
    quiet(Some(hour), Some((hour + 1) % 24)).await.unwrap();
    sqlx::query("UPDATE recipient_suppressions SET last_outbound_at = '2026-01-01T00:00:00Z'")
        .execute(fixture.store.pool())
        .await
        .unwrap();
    fixture.receive("e", "price").await;
    assert_eq!(fixture.work().await, 0);
    let start = fixture.now;
    fixture.now += Duration::hours(1);
    assert_eq!(fixture.work().await, 1);

    // Someone answered by hand, so the rule stays out of it.
    fixture.now = start;
    let sent = Utc::now().timestamp();
    let other = "2348010000009@s.whatsapp.net";
    fixture
        .store_message("mine", other, true, "Hello, Ada here", sent)
        .await;
    fixture
        .store_message("f", other, false, "price", sent)
        .await;
    fixture
        .store
        .run_automations(10, fixture.now)
        .await
        .unwrap();
    assert_eq!(
        fixture.log().await.pop().unwrap().1,
        "the contact is in cooldown"
    );
}

#[tokio::test]
async fn an_old_message_or_a_paused_number_gets_a_draft_not_a_send() {
    let fixture = seed().await;
    fixture.rule(keyword("price"), says("5,000")).await;
    fixture.auto_send().await;
    let hour_ago = (Utc::now() - Duration::hours(1)).timestamp();
    fixture
        .store_message("old", CONTACT, false, "price", hour_ago)
        .await;
    fixture
        .store
        .run_automations(10, fixture.now)
        .await
        .unwrap();
    let pause = format!("/api/instances/{}/pause", fixture.line.id);
    fixture
        .call(&fixture.admin, "POST", &pause, json!({}))
        .await;
    let other = "2348010000002@s.whatsapp.net";
    let sent = Utc::now().timestamp();
    fixture
        .store_message("new", other, false, "price", sent)
        .await;
    fixture
        .store
        .run_automations(10, fixture.now)
        .await
        .unwrap();
    let staged = fixture.staged().await;
    assert_eq!(staged.len(), 2);
    assert!(staged
        .iter()
        .all(|one| one.status == StagedSendStatus::Draft));
}

#[tokio::test]
async fn an_opt_out_beats_every_reply() {
    let fixture = seed().await;
    let anything = json!({ "type": "regex", "pattern": "." });
    fixture.rule(anything, says("Hi")).await;
    let stop = json!({ "type": "keyword", "words": ["stop"], "whole_message": true });
    fixture.rule(stop, json!({ "type": "opt_out" })).await;
    fixture.auto_send().await;
    fixture.receive("m1", "Stop.").await;
    let tenant = fixture.line.tenant_id;
    let out = fixture
        .store
        .recipient_is_opted_out(tenant, "+2348010000001");
    assert!(out.await.unwrap());
    fixture.receive("m2", "are you there?").await;
    assert!(fixture.staged().await.is_empty());
    let log = fixture.log().await;
    let blocked = ("blocked".to_string(), "the contact opted out".to_string());
    assert_eq!(log[0], ("allowed".into(), "opted out".into()));
    assert_eq!(log[1..], [blocked.clone(), blocked]);
}

#[tokio::test]
async fn notify_queues_one_event_for_the_chosen_subscriber() {
    let fixture = seed().await;
    let mut ids = Vec::new();
    for path in ["one", "two"] {
        let url = json!({ "url": format!("https://example.com/{path}") });
        let uri = "/api/webhooks/subscriptions";
        ids.push(fixture.call(&fixture.admin, "POST", uri, url).await.1["id"].clone());
    }
    let notify = json!({ "type": "notify", "subscription_id": ids[1] });
    let rule = fixture.rule(keyword("refund"), notify).await;
    fixture.receive("m1", "a refund please").await;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT subscription_id, payload FROM webhook_deliveries
         WHERE event_type = 'automation.matched' AND status = 'pending'",
    )
    .fetch_all(fixture.store.pool())
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, ids[1].as_str().unwrap());
    let event: Value = serde_json::from_str(&rows[0].1).unwrap();
    assert_eq!(event["event"], "automation.matched");
    assert_eq!(event["rule_id"], rule["id"]);
    assert_eq!(event["text"], "a refund please");
    assert_ne!(event["id"], event["message_id"]);
}

#[tokio::test]
async fn rules_belong_to_a_tenant_and_only_administrators_touch_them() {
    let fixture = seed().await;
    let rule = fixture.rule(keyword("price"), says("5,000")).await;
    let one = format!("/api/automations/{}", rule["id"].as_str().unwrap());
    let body = json!({ "name": "x", "when": [keyword("a")], "then": [says("b")] });
    for token in [&fixture.agent, &fixture.other_admin] {
        for method in ["GET", "PUT", "DELETE"] {
            let (status, _) = fixture.call(token, method, &one, body.clone()).await;
            assert!(!status.is_success(), "{method}: {status}");
        }
    }
    let (status, _) = fixture
        .call(&fixture.agent, "POST", "/api/automations", body.clone())
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, listed) = fixture
        .call(&fixture.other_admin, "GET", "/api/automations", json!({}))
        .await;
    assert_eq!(listed, json!([]));

    // Nothing of another tenant can be named in a rule.
    let url = json!({ "url": "https://example.com/b" });
    let uri = "/api/webhooks/subscriptions";
    let (_, theirs) = fixture.call(&fixture.other_admin, "POST", uri, url).await;
    let mut elsewhere = body.clone();
    elsewhere["instance_id"] = json!(fixture.other.id);
    let mut leak = body.clone();
    leak["then"] = json!([{ "type": "notify", "subscription_id": theirs["id"] }]);
    for bad in [elsewhere, leak] {
        let (status, _) = fixture
            .call(&fixture.admin, "POST", "/api/automations", bad)
            .await;
        assert!(status.is_client_error(), "{status}");
    }

    let mut off = body;
    off["enabled"] = json!(false);
    let (status, updated) = fixture.call(&fixture.admin, "PUT", &one, off).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["enabled"], false);
    assert_eq!(fixture.receive("m1", "a").await, 0, "nothing is queued");
    let (status, _) = fixture
        .call(&fixture.admin, "DELETE", &one, json!({}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}
