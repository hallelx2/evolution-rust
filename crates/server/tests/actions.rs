//! Chat actions over REST and MCP: who may do them, and what stops them.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{AuthScope, MockEngine, RateLimitDefaults, Store, WhatsAppInstance};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const TO: &str = "2348010000001";

struct Fixture {
    app: axum::Router,
    store: Store,
    mock: MockEngine,
    line: WhatsAppInstance,
    tenant: AuthScope,
    admin: String,
    agent: String,
    other_tenant: String,
}

async fn seed() -> Fixture {
    let store = Store::connect_memory().await.unwrap();
    let mock = MockEngine::new();
    let org = store.insert_organization("Org").await.unwrap();
    let mut tokens = Vec::new();
    let mut lines = Vec::new();
    for name in ["line-a", "line-b"] {
        let tenant = store.insert_tenant(org.id, name).await.unwrap();
        let line = store.insert_instance(org.id, tenant.id, name, name).await;
        mock.seed_instance(name, "open").await;
        lines.push(line.unwrap());
        tokens.push(AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant.id,
        });
    }
    let line = lines.remove(0);
    let agent = AuthScope::Instance {
        organization_id: org.id,
        tenant_id: line.tenant_id,
        instance_id: line.id,
    };
    Fixture {
        app: app(AppState::with_mock(store.clone(), mock.clone())),
        admin: store.issue_token(tokens[0]).await.unwrap().raw_token,
        other_tenant: store.issue_token(tokens[1]).await.unwrap().raw_token,
        agent: store.issue_token(agent).await.unwrap().raw_token,
        tenant: tokens[0],
        line,
        mock,
        store,
    }
}

impl Fixture {
    async fn call(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        self.request(
            token,
            method,
            &format!("/api/instances/{}/{path}", self.line.id),
            &[],
            body,
        )
        .await
    }

    async fn act(&self, token: &str, action: Value) -> (StatusCode, Value) {
        let body = json!({ "to": TO, "action": action });
        self.call(token, "POST", "actions", body).await
    }

    async fn tool(&self, token: &str, name: &str, mut arguments: Value) -> Value {
        arguments["instance_id"] = json!(self.line.id);
        let headers = [
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", name),
        ];
        let params = json!({ "name": name, "arguments": arguments });
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params });
        self.request(token, "POST", "/mcp", &headers, body).await.1
    }

    async fn request(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Value,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn sent(&self) -> usize {
        self.mock.outbound_messages("line-a").await.len()
    }

    async fn audited(&self) -> Vec<String> {
        let mut logs = self.store.list_audit_logs(self.tenant).await.unwrap();
        logs.reverse();
        logs.into_iter()
            .map(|log| log.action)
            .filter(|action| action.starts_with("message."))
            .collect()
    }
}

#[tokio::test]
async fn an_administrator_can_do_everything_and_it_is_audited() {
    let fixture = seed().await;
    let admin = fixture.admin.as_str();
    let (status, sent) = fixture
        .act(admin, json!({ "type": "text", "text": "helo" }))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{sent}");
    let id = sent["id"].as_str().unwrap();
    for action in [
        json!({ "type": "media", "kind": "image", "mimetype": "image/png", "data": "aGk=" }),
        json!({ "type": "edit", "message_id": id, "text": "hello" }),
        json!({ "type": "delete", "message": { "id": id, "from_me": true } }),
    ] {
        let (status, body) = fixture.act(admin, action).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let read = json!({ "chat_id": TO, "messages": [{ "id": "m1" }] });
    let typing = json!({ "chat_id": TO, "presence": "typing" });
    for (path, body) in [("read", read), ("presence", typing)] {
        let (status, _) = fixture.call(admin, "POST", path, body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}");
    }
    let (_, checked) = fixture
        .call(admin, "POST", "numbers", json!({ "numbers": [TO, "1"] }))
        .await;
    assert_eq!(checked[0]["exists"], true);
    assert_eq!(checked[1]["exists"], false);
    let (status, groups) = fixture.call(admin, "GET", "groups", Value::Null).await;
    assert_eq!((status, groups), (StatusCode::OK, json!([])));
    assert_eq!(
        fixture.audited().await,
        [
            "message.text",
            "message.media",
            "message.edit",
            "message.delete",
            "message.mark_read",
            "message.presence",
            "message.check_numbers",
        ]
    );
}

#[tokio::test]
async fn a_file_larger_than_the_default_body_limit_is_accepted() {
    let fixture = seed().await;
    let file = |bytes: usize| {
        json!({ "type": "media", "kind": "document", "mimetype": "application/pdf",
                "data": "AAAA".repeat(bytes / 3) })
    };
    let (status, _) = fixture.act(&fixture.admin, file(6 * 1024 * 1024)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = fixture.act(&fixture.admin, file(17 * 1024 * 1024)).await;
    assert!(status.is_client_error(), "{status}");
    assert_eq!(fixture.sent().await, 1);
}

#[tokio::test]
async fn agents_and_other_tenants_can_send_nothing() {
    let fixture = seed().await;
    let policy = fixture
        .store
        .set_auto_send_policy(fixture.tenant, fixture.line.id, true);
    policy.await.unwrap();
    let text = json!({ "type": "text", "text": "hi" });
    let read = json!({ "chat_id": TO, "messages": [{ "id": "m1" }] });
    let presence = json!({ "chat_id": TO, "presence": "typing" });
    let numbers = json!({ "numbers": [TO] });
    let action = json!({ "to": TO, "action": text });
    for token in [&fixture.agent, &fixture.other_tenant] {
        for (path, body) in [
            ("actions", &action),
            ("read", &read),
            ("presence", &presence),
            ("numbers", &numbers),
        ] {
            let (status, _) = fixture.call(token, "POST", path, body.clone()).await;
            let refused = [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND];
            assert!(refused.contains(&status), "{path}: {status}");
        }
        for (tool, arguments) in [
            ("send_message", &action),
            ("mark_read", &read),
            ("set_presence", &presence),
            ("check_numbers", &numbers),
        ] {
            let answer = fixture.tool(token, tool, arguments.clone()).await;
            assert!(answer["error"].is_object(), "{tool}: {answer}");
        }
    }
    // With auto-send on, an agent's own message is still only a draft.
    let message = json!({ "to": TO, "text": "hi" });
    let staged = fixture.tool(&fixture.agent, "stage_send", message).await;
    assert!(staged.to_string().contains("draft"), "{staged}");
    let (status, _) = fixture
        .call(&fixture.other_tenant, "GET", "groups", Value::Null)
        .await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(fixture.sent().await, 0);
    assert!(fixture.audited().await.is_empty());
}

#[tokio::test]
async fn mcp_sends_only_with_the_auto_send_policy() {
    let fixture = seed().await;
    let poll = json!({ "to": TO, "action":
        { "type": "poll", "question": "When?", "options": ["Mon", "Tue"] } });
    let admin = fixture.admin.as_str();
    let refused = fixture.tool(admin, "send_message", poll.clone()).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert_eq!(fixture.sent().await, 0);

    let policy = fixture
        .store
        .set_auto_send_policy(fixture.tenant, fixture.line.id, true);
    policy.await.unwrap();
    let sent = fixture.tool(admin, "send_message", poll).await;
    assert_ne!(sent["result"]["isError"], true, "{sent}");
    assert_eq!(fixture.sent().await, 1);
    let bad = json!({ "to": TO, "action": { "type": "dance" } });
    let refused = fixture.tool(admin, "send_message", bad).await;
    assert_eq!(refused["error"]["code"], -32602, "{refused}");
    let groups = fixture.tool(admin, "list_groups", json!({})).await;
    assert_ne!(groups["result"]["isError"], true, "{groups}");
}

/// A pause and an opt-out used to stop campaigns only.
#[tokio::test]
async fn a_pause_and_an_opt_out_stop_every_direct_send() {
    let fixture = seed().await;
    let admin = fixture.admin.as_str();
    let policy = fixture
        .store
        .set_auto_send_policy(fixture.tenant, fixture.line.id, true);
    policy.await.unwrap();
    let (_, first) = fixture
        .act(admin, json!({ "type": "text", "text": "oops" }))
        .await;

    let text = json!({ "to": TO, "text": "hi" });
    let action = json!({ "to": TO, "action": { "type": "text", "text": "hi" } });
    let everything_is_refused = || async {
        for (path, body) in [("messages", &text), ("actions", &action)] {
            let (status, body) = fixture.call(admin, "POST", path, body.clone()).await;
            assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        }
        for (tool, arguments) in [("stage_send", &text), ("send_message", &action)] {
            let answer = fixture.tool(admin, tool, arguments.clone()).await;
            assert_eq!(answer["result"]["isError"], true, "{tool}: {answer}");
        }
        assert_eq!(fixture.sent().await, 1);
    };

    let (status, _) = fixture.call(admin, "POST", "pause", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    everything_is_refused().await;
    let (status, _) = fixture.call(admin, "POST", "resume", json!({})).await;
    assert_eq!(status, StatusCode::OK);

    let tripped = fixture
        .store
        .trip_instance_circuit(fixture.line.id, "errors");
    tripped.await.unwrap();
    everything_is_refused().await;
    let (status, _) = fixture
        .call(admin, "POST", "breaker/reset", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);

    // Opted out under another spelling of the same number.
    let tenant = fixture.line.tenant_id;
    let written = format!("+{TO}@s.whatsapp.net");
    let opt_out = fixture
        .store
        .suppress_recipient(fixture.tenant, tenant, &written, "stop");
    opt_out.await.unwrap();
    everything_is_refused().await;

    // A message sent by mistake can still be taken back.
    let delete = json!({ "type": "delete", "message": { "id": first["id"], "from_me": true } });
    let (status, body) = fixture.act(admin, delete).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(fixture.sent().await, 0);
}

impl Fixture {
    async fn limit(&self, cap: Option<i64>) {
        let defaults = RateLimitDefaults {
            daily_cap: cap,
            ..RateLimitDefaults::default()
        };
        let line = &self.line;
        let made = self.store.ensure_instance_rate_limit(line, &defaults).await;
        made.unwrap();
        let set = self
            .store
            .configure_instance_rate_limit(line.id, &defaults, None);
        set.await.unwrap();
    }

    async fn counted(&self) -> i64 {
        let limit = self.store.get_instance_rate_limit(self.line.id).await;
        limit.unwrap().sent_count
    }
}

/// Direct sends used to ignore the daily limit (#57).
#[tokio::test]
async fn every_direct_send_counts_towards_the_daily_limit() {
    let fixture = seed().await;
    let admin = fixture.admin.as_str();
    let policy = fixture
        .store
        .set_auto_send_policy(fixture.tenant, fixture.line.id, true);
    policy.await.unwrap();
    fixture.limit(Some(4)).await;

    let text = json!({ "to": TO, "text": "hi" });
    let action = json!({ "to": TO, "action": { "type": "text", "text": "hi" } });
    let (status, first) = fixture.call(admin, "POST", "messages", text.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = fixture.call(admin, "POST", "actions", action.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    fixture.tool(admin, "stage_send", text.clone()).await;
    fixture.tool(admin, "send_message", action.clone()).await;
    assert_eq!((fixture.sent().await, fixture.counted().await), (4, 4));

    for (path, body) in [("messages", &text), ("actions", &action)] {
        let (status, body) = fixture.call(admin, "POST", path, body.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        assert!(body["message"].as_str().unwrap().contains("daily limit"));
    }
    for (tool, arguments) in [("stage_send", &text), ("send_message", &action)] {
        let answer = fixture.tool(admin, tool, arguments.clone()).await;
        assert_eq!(answer["result"]["isError"], true, "{tool}: {answer}");
        assert!(answer.to_string().contains("daily limit"), "{answer}");
    }
    assert_eq!((fixture.sent().await, fixture.counted().await), (4, 4));

    // Changing a message that is already there is not another message.
    let id = first["id"].as_str().unwrap();
    for action in [
        json!({ "type": "edit", "message_id": id, "text": "hello" }),
        json!({ "type": "reaction", "message": { "id": id, "from_me": true }, "emoji": "👍" }),
        json!({ "type": "delete", "message": { "id": id, "from_me": true } }),
    ] {
        let (status, body) = fixture.act(admin, action).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    assert_eq!(fixture.counted().await, 4);

    fixture.limit(None).await;
    let (status, _) = fixture.call(admin, "POST", "messages", text).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(fixture.counted().await, 5, "counted with no limit too");
}

#[tokio::test]
async fn simultaneous_direct_sends_cannot_pass_the_limit() {
    let fixture = seed().await;
    fixture.limit(Some(5)).await;
    // The first sends of a new day all find yesterday's count.
    sqlx::query("UPDATE instance_rate_limits SET sent_on_date = '2020-01-01', sent_count = 5")
        .execute(fixture.store.pool())
        .await
        .unwrap();
    let text = json!({ "to": TO, "text": "hi" });
    let sends = (0..30).map(|_| fixture.call(&fixture.admin, "POST", "messages", text.clone()));
    let answers = futures_util::future::join_all(sends).await;
    let accepted = answers.iter().filter(|(s, _)| *s == StatusCode::CREATED);
    assert_eq!(accepted.count(), 5);
    assert_eq!((fixture.sent().await, fixture.counted().await), (5, 5));
}

#[tokio::test]
async fn a_send_that_never_left_gives_its_place_back() {
    let fixture = seed().await;
    fixture.limit(Some(1)).await;
    let text = json!({ "to": TO, "text": "hi" });
    fixture.mock.set_send_failure("line-a", true).await;
    let (status, _) = fixture
        .call(&fixture.admin, "POST", "messages", text.clone())
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(fixture.counted().await, 0);
    fixture.mock.set_send_failure("line-a", false).await;
    let (status, _) = fixture.call(&fixture.admin, "POST", "messages", text).await;
    assert_eq!(status, StatusCode::CREATED);
}
