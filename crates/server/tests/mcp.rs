use axum::body::Body;
use axum::http::{Request, StatusCode};
use evolution_core::{AuthScope, Chat, Message, MockEngine, Store, WhatsAppEngine};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    store: Store,
    mock: MockEngine,
    tenant_a_token: String,
    tenant_b_token: String,
    instance_a_id: String,
    instance_b_id: String,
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

    mock.seed_instance("line-a", "open").await;
    mock.seed_instance("line-b", "open").await;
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
            text: Some("hello from alice".into()),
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

    let state = AppState::with_mock(store.clone(), mock.clone());
    Fixture {
        app: app(state),
        store,
        mock,
        tenant_a_token: tenant_a_token.raw_token,
        tenant_b_token: tenant_b_token.raw_token,
        instance_a_id: instance_a.id.to_string(),
        instance_b_id: instance_b.id.to_string(),
    }
}

fn modern_headers(method: &str, name: Option<&str>) -> Vec<(String, String)> {
    let mut headers = vec![
        ("mcp-protocol-version".into(), "2026-07-28".into()),
        ("mcp-method".into(), method.into()),
        (
            "accept".into(),
            "application/json, text/event-stream".into(),
        ),
    ];
    if let Some(name) = name {
        headers.push(("mcp-name".into(), name.into()));
    }
    headers
}

fn rpc(id: i64, method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    })
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "0.0.1" },
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

async fn mcp_post(
    app: &axum::Router,
    token: Option<&str>,
    extra_headers: &[(String, String)],
    body: Value,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    for (name, value) in extra_headers {
        builder = builder.header(name, value);
    }
    let request = builder.body(Body::from(body.to_string())).unwrap();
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

async fn call_tool(
    fixture: &Fixture,
    token: &str,
    name: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    let mut params = json!({
        "name": name,
        "arguments": arguments,
        "_meta": meta()
    });
    if params.get("_meta").is_none() {
        params["_meta"] = meta();
    }
    mcp_post(
        &fixture.app,
        Some(token),
        &modern_headers("tools/call", Some(name)),
        rpc(7, "tools/call", params),
    )
    .await
}

#[tokio::test]
async fn get_mcp_is_method_not_allowed() {
    let fixture = seed().await;
    let request = Request::builder()
        .method("GET")
        .uri("/mcp")
        .body(Body::empty())
        .unwrap();
    let response = fixture.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn mcp_requires_bearer_token() {
    let fixture = seed().await;
    let (status, _) = mcp_post(
        &fixture.app,
        None,
        &modern_headers("server/discover", None),
        rpc(1, "server/discover", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn server_discover_returns_stateless_capabilities() {
    let fixture = seed().await;
    let (status, body) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &modern_headers("server/discover", None),
        rpc(1, "server/discover", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["id"], 1);
    assert_eq!(body["result"]["resultType"], "complete");
    assert_eq!(body["result"]["supportedVersions"][0], "2026-07-28");
    assert!(body["result"]["capabilities"]["tools"].is_object());
    assert_eq!(
        body["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "evolution-rust"
    );
}

#[tokio::test]
async fn initialize_is_supported_for_legacy_clients() {
    let fixture = seed().await;
    let (status, body) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &[],
        rpc(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "legacy", "version": "0.0.1" }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["protocolVersion"], "2026-07-28");
    assert_eq!(body["result"]["serverInfo"]["name"], "evolution-rust");
}

#[tokio::test]
async fn tools_list_is_deterministically_ordered() {
    let fixture = seed().await;
    let (status, body) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &modern_headers("tools/list", None),
        rpc(2, "tools/list", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "add_recipients",
            "check_numbers",
            "create_campaign",
            "draft_calendar_item",
            "draft_sequence",
            "get_calendar",
            "get_thread_context",
            "instance_health",
            "list_groups",
            "list_instances",
            "list_threads",
            "mark_read",
            "pause_campaign",
            "plan_calendar_slots",
            "reschedule_slot",
            "search_messages",
            "send_message",
            "set_presence",
            "stage_send",
            "submit_campaign_for_approval",
            "upsert_contact_notes"
        ]
    );
    let (status_again, body_again) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &modern_headers("tools/list", None),
        rpc(3, "tools/list", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status_again, StatusCode::OK);
    assert_eq!(body["result"]["tools"], body_again["result"]["tools"]);
}

#[tokio::test]
async fn tools_call_list_instances_and_inbox_tools() {
    let fixture = seed().await;
    let token = fixture.tenant_a_token.as_str();

    let (status, listed) = call_tool(&fixture, token, "list_instances", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["result"]["isError"], false);
    let instances = listed["result"]["structuredContent"]["instances"]
        .as_array()
        .unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0]["id"], fixture.instance_a_id);

    let (status, health) = call_tool(
        &fixture,
        token,
        "instance_health",
        json!({ "instance_id": fixture.instance_a_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        health["result"]["structuredContent"]["status"]["state"],
        "open"
    );

    let (status, threads) = call_tool(
        &fixture,
        token,
        "list_threads",
        json!({ "instance_id": fixture.instance_a_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        threads["result"]["structuredContent"]["threads"][0]["remote_jid"],
        "111@s.whatsapp.net"
    );

    let (status, context) = call_tool(
        &fixture,
        token,
        "get_thread_context",
        json!({
            "instance_id": fixture.instance_a_id,
            "chat_id": "111@s.whatsapp.net"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        context["result"]["structuredContent"]["messages"][0]["text"],
        "hello from alice"
    );

    let (status, search) = call_tool(
        &fixture,
        token,
        "search_messages",
        json!({
            "instance_id": fixture.instance_a_id,
            "query": "alice"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        search["result"]["structuredContent"]["messages"][0]["id"],
        "a-1"
    );

    // Stored earlier, and since forgotten by the engine.
    sqlx::query(
        "INSERT INTO inbound_messages
         (id, organization_id, tenant_id, instance_id, provider_message_id, chat_id, text,
          payload, created_at)
         SELECT 'c1d5f0a4-7c1b-4b53-9d0e-0c7f6b1f0a01', organization_id, tenant_id, id, 'old-1',
                '999@s.whatsapp.net', 'Alice asked last week', '{}', '2026-01-01T00:00:00+00:00'
         FROM whatsapp_instances WHERE id = ?",
    )
    .bind(fixture.instance_a_id.to_string())
    .execute(fixture.store.pool())
    .await
    .unwrap();
    let find = json!({ "instance_id": fixture.instance_a_id, "query": "ALICE" });
    let (_, search) = call_tool(&fixture, token, "search_messages", find).await;
    let found = search["result"]["structuredContent"]["messages"].as_array();
    let ids: Vec<_> = found.unwrap().iter().map(|hit| &hit["id"]).collect();
    assert!(
        ids.contains(&&json!("a-1")) && ids.contains(&&json!("old-1")),
        "{ids:?}"
    );

    let (status, notes) = call_tool(
        &fixture,
        token,
        "upsert_contact_notes",
        json!({
            "instance_id": fixture.instance_a_id,
            "contact_jid": "111@s.whatsapp.net",
            "notes": "VIP"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(notes["result"]["structuredContent"]["note"]["notes"], "VIP");
}

#[tokio::test]
async fn unknown_method_and_tool_use_jsonrpc_error_shapes() {
    let fixture = seed().await;
    let (status, body) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &modern_headers("no/such", None),
        rpc(9, "no/such", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], -32601);
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Method not found"));

    let (status, body) =
        call_tool(&fixture, &fixture.tenant_a_token, "not_a_tool", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["error"]["code"], -32602);
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Unknown tool"));
}

#[tokio::test]
async fn header_mismatch_and_missing_headers_are_rejected() {
    let fixture = seed().await;
    let (status, body) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &modern_headers("tools/list", None),
        rpc(1, "server/discover", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], -32020);

    let (status, body) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &modern_headers("tools/call", Some("list_threads")),
        rpc(
            2,
            "tools/call",
            json!({
                "name": "list_instances",
                "arguments": {},
                "_meta": meta()
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], -32020);

    let (status, body) = mcp_post(
        &fixture.app,
        Some(&fixture.tenant_a_token),
        &[],
        rpc(3, "tools/list", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], -32020);
}

#[tokio::test]
async fn tenant_a_cannot_invoke_tools_on_tenant_b_instance() {
    let fixture = seed().await;
    let token = fixture.tenant_a_token.as_str();
    for (tool, args) in [
        (
            "instance_health",
            json!({ "instance_id": fixture.instance_b_id }),
        ),
        (
            "list_threads",
            json!({ "instance_id": fixture.instance_b_id }),
        ),
        (
            "get_thread_context",
            json!({
                "instance_id": fixture.instance_b_id,
                "chat_id": "222@s.whatsapp.net"
            }),
        ),
        (
            "search_messages",
            json!({
                "instance_id": fixture.instance_b_id,
                "query": "secret"
            }),
        ),
        (
            "upsert_contact_notes",
            json!({
                "instance_id": fixture.instance_b_id,
                "contact_jid": "222@s.whatsapp.net",
                "notes": "stolen"
            }),
        ),
        (
            "stage_send",
            json!({
                "instance_id": fixture.instance_b_id,
                "to": "222",
                "text": "cross-tenant"
            }),
        ),
    ] {
        let (status, body) = call_tool(&fixture, token, tool, args).await;
        assert_eq!(status, StatusCode::OK, "{tool}");
        assert_eq!(body["error"]["code"], -32602, "{tool}: {body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("authenticated tenant scope"),
            "{tool}: {body}"
        );
    }

    let (status, listed) = call_tool(
        &fixture,
        token,
        "list_instances",
        json!({ "tenant_id": fixture.instance_b_id }),
    )
    .await;
    // tenant_id must be a tenant UUID; an instance UUID is rejected as invalid params
    // or forbidden by scoped list. Either way Tenant A never sees Line B.
    if status == StatusCode::OK && listed.get("error").is_none() {
        let instances = listed["result"]["structuredContent"]["instances"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(instances
            .iter()
            .all(|instance| instance["id"] != fixture.instance_b_id));
    }

    let drafts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM staged_sends")
        .fetch_one(fixture.store.pool())
        .await
        .unwrap();
    assert_eq!(drafts, 0);
    let notes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM contact_notes")
        .fetch_one(fixture.store.pool())
        .await
        .unwrap();
    assert_eq!(notes, 0);
}

#[tokio::test]
async fn tenant_scope_ignores_untrusted_tenant_id_argument() {
    let fixture = seed().await;
    let tenant_b = fixture.tenant_b_token.as_str();
    let (status, listed) = call_tool(
        &fixture,
        tenant_b,
        "list_instances",
        json!({ "tenant_id": "00000000-0000-0000-0000-000000000000" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["error"]["code"], -32602);
}

#[tokio::test]
async fn stage_send_defaults_to_draft_and_does_not_live_send() {
    let fixture = seed().await;
    let (status, body) = call_tool(
        &fixture,
        &fixture.tenant_a_token,
        "stage_send",
        json!({
            "instance_id": fixture.instance_a_id,
            "to": "111",
            "text": "please approve"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], false);
    assert_eq!(body["result"]["structuredContent"]["live_send"], false);
    assert_eq!(body["result"]["structuredContent"]["status"], "draft");

    let messages = fixture
        .mock
        .get_messages("line-a", "111@s.whatsapp.net")
        .await
        .unwrap();
    assert!(messages
        .iter()
        .all(|message| message.text.as_deref() != Some("please approve")));

    let status_row: String = sqlx::query_scalar("SELECT status FROM staged_sends LIMIT 1")
        .fetch_one(fixture.store.pool())
        .await
        .unwrap();
    assert_eq!(status_row, "draft");

    let actions: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_logs")
        .fetch_all(fixture.store.pool())
        .await
        .unwrap();
    assert!(actions
        .iter()
        .any(|action| action == "mcp.stage_send.draft"));
}

#[tokio::test]
async fn stage_send_live_fires_only_with_explicit_auto_send_policy() {
    let fixture = seed().await;
    let instance_id = fixture.instance_a_id.parse().unwrap();
    let scope = fixture
        .store
        .resolve_bearer(&fixture.tenant_a_token)
        .await
        .unwrap()
        .scope;
    fixture
        .store
        .set_auto_send_policy(scope, instance_id, true)
        .await
        .unwrap();

    let (status, body) = call_tool(
        &fixture,
        &fixture.tenant_a_token,
        "stage_send",
        json!({
            "instance_id": fixture.instance_a_id,
            "to": "111",
            "text": "auto approved"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["structuredContent"]["live_send"], true);
    assert_eq!(body["result"]["structuredContent"]["status"], "sent");

    let messages = fixture
        .mock
        .get_messages("line-a", "111@s.whatsapp.net")
        .await
        .unwrap();
    assert!(messages
        .iter()
        .any(|message| message.text.as_deref() == Some("auto approved")));
}

#[tokio::test]
async fn service_secret_is_enforced_when_configured() {
    let store = Store::connect_memory().await.unwrap();
    let mock = MockEngine::new();
    let org = store.insert_organization("Org").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
    let token = store
        .issue_token(AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant.id,
        })
        .await
        .unwrap();
    let mut state = AppState::with_mock(store, mock);
    state.mcp_service_secret = Some("edge-secret".into());
    let app = app(state);

    let (status, _) = mcp_post(
        &app,
        Some(&token.raw_token),
        &modern_headers("server/discover", None),
        rpc(1, "server/discover", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let mut headers = modern_headers("server/discover", None);
    headers.push(("x-evolution-service-secret".into(), "edge-secret".into()));
    let (status, body) = mcp_post(
        &app,
        Some(&token.raw_token),
        &headers,
        rpc(1, "server/discover", json!({ "_meta": meta() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["resultType"], "complete");
}

#[tokio::test]
async fn mcp_campaign_tools_enforce_tenant_isolation() {
    let fixture = seed().await;
    let (status, created) = call_tool(
        &fixture,
        &fixture.tenant_a_token,
        "create_campaign",
        json!({
            "instance_id": fixture.instance_a_id,
            "name": "Tenant A launch"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(created["result"]["isError"], false);
    let campaign_id = created["result"]["structuredContent"]["campaign"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (cross_status, cross) = call_tool(
        &fixture,
        &fixture.tenant_b_token,
        "add_recipients",
        json!({
            "campaign_id": campaign_id,
            "recipients": ["5511888888888"]
        }),
    )
    .await;
    assert_eq!(cross_status, StatusCode::OK);
    assert_eq!(cross["error"]["code"], -32602);

    let (foreign_status, foreign) = call_tool(
        &fixture,
        &fixture.tenant_a_token,
        "create_campaign",
        json!({
            "instance_id": fixture.instance_b_id,
            "name": "should fail"
        }),
    )
    .await;
    assert_eq!(foreign_status, StatusCode::OK);
    assert_eq!(foreign["error"]["code"], -32602);
}
