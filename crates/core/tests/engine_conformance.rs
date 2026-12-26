//! Shared `WhatsAppEngine` contract. The same assertions run against
//! `MockEngine`, `EvolutionAdapter` (wiremock), and `WhatsappRustEngine`.

use evolution_core::{
    Chat, EngineError, EvolutionAdapter, Message, MockEngine, SendTextRequest, WhatsAppEngine,
    WhatsappRustEngine,
};
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const INSTANCE: &str = "acme-line";
const CHAT_ID: &str = "5511999999999@s.whatsapp.net";

fn seeded_chat() -> Chat {
    Chat {
        remote_jid: CHAT_ID.into(),
        name: Some("Ada".into()),
        unread_count: Some(2),
    }
}

fn seeded_message() -> Message {
    Message {
        id: "msg-1".into(),
        chat_id: CHAT_ID.into(),
        from_me: false,
        text: Some("hello".into()),
        timestamp: Some(1_710_000_000),
    }
}

async fn assert_reads(engine: &dyn WhatsAppEngine) {
    let status = engine
        .instance_status(INSTANCE)
        .await
        .expect("instance_status");
    assert_eq!(status.instance_name, INSTANCE);
    assert_eq!(status.state, "open");

    let chats = engine.list_chats(INSTANCE).await.expect("list_chats");
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].remote_jid, CHAT_ID);
    assert_eq!(chats[0].name.as_deref(), Some("Ada"));
    assert_eq!(chats[0].unread_count, Some(2));

    let messages = engine
        .get_messages(INSTANCE, CHAT_ID)
        .await
        .expect("get_messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, "msg-1");
    assert_eq!(messages[0].chat_id, CHAT_ID);
    assert_eq!(messages[0].text.as_deref(), Some("hello"));
    assert!(!messages[0].from_me);
}

async fn assert_send(engine: &dyn WhatsAppEngine, expected_id: &str) {
    let sent = engine
        .send_text(
            INSTANCE,
            SendTextRequest {
                to: "5511999999999".into(),
                text: "hello from rust".into(),
            },
        )
        .await
        .expect("send_text");
    assert_eq!(sent.id, expected_id);
    assert!(
        sent.chat_id == CHAT_ID || sent.chat_id == "5511999999999",
        "unexpected chat_id {}",
        sent.chat_id
    );
    assert_eq!(sent.text, "hello from rust");
}

async fn assert_unknown_instance(engine: &dyn WhatsAppEngine) {
    assert!(
        engine.instance_status("missing-line").await.is_err(),
        "unknown instance_status must fail"
    );
    assert!(
        engine.list_chats("missing-line").await.is_err(),
        "unknown list_chats must fail"
    );
    assert!(
        engine.get_messages("missing-line", CHAT_ID).await.is_err(),
        "unknown get_messages must fail"
    );
    assert!(
        engine
            .send_text(
                "missing-line",
                SendTextRequest {
                    to: "5511999999999".into(),
                    text: "hello from rust".into(),
                },
            )
            .await
            .is_err(),
        "unknown send_text must fail"
    );
}

#[tokio::test]
async fn mock_engine_satisfies_contract() {
    let engine = MockEngine::new();
    engine.seed_instance(INSTANCE, "open").await;
    engine.seed_chat(INSTANCE, seeded_chat()).await;
    engine.seed_message(INSTANCE, seeded_message()).await;

    assert_reads(&engine).await;
    assert_send(&engine, "mock-2").await;
    assert_unknown_instance(&engine).await;
    match engine.instance_status("missing-line").await {
        Err(EngineError::UnknownInstance(name)) => assert_eq!(name, "missing-line"),
        other => panic!("expected UnknownInstance, got {other:?}"),
    }
}

#[tokio::test]
async fn whatsapp_rust_engine_satisfies_contract() {
    let engine = WhatsappRustEngine::simulated();
    engine.seed_instance(INSTANCE, "open").await;
    engine.seed_chat(INSTANCE, seeded_chat()).await;
    engine.seed_message(INSTANCE, seeded_message()).await;

    assert_reads(&engine).await;
    assert_send(&engine, "wa-rust-2").await;
    assert_unknown_instance(&engine).await;
    match engine.list_chats("missing-line").await {
        Err(EngineError::UnknownInstance(name)) => assert_eq!(name, "missing-line"),
        other => panic!("expected UnknownInstance, got {other:?}"),
    }

    let empty = engine
        .send_text(
            INSTANCE,
            SendTextRequest {
                to: String::new(),
                text: "hello".into(),
            },
        )
        .await;
    assert!(empty.is_err(), "empty recipient must fail");
}

#[tokio::test]
async fn evolution_adapter_satisfies_contract() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/instance/connectionState/acme-line"))
        .and(header("apikey", "test-api-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "instance": { "instanceName": "acme-line", "state": "open" }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/findChats/acme-line"))
        .and(header("apikey", "test-api-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {
                "remoteJid": CHAT_ID,
                "pushName": "Ada",
                "unreadCount": 2
            }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/findMessages/acme-line"))
        .and(header("apikey", "test-api-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "messages": {
                "records": [{
                    "id": "msg-1",
                    "key": {
                        "remoteJid": CHAT_ID,
                        "fromMe": false,
                        "id": "msg-1"
                    },
                    "message": { "conversation": "hello" },
                    "fromMe": false,
                    "timestamp": 1710000000
                }]
            }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/message/sendText/acme-line"))
        .and(header("apikey", "test-api-key"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "key": {
                "remoteJid": CHAT_ID,
                "fromMe": true,
                "id": "sent-1"
            },
            "message": { "conversation": "hello from rust" }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/instance/connectionState/missing-line"))
        .respond_with(ResponseTemplate::new(404).set_body_string("missing"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/findChats/missing-line"))
        .respond_with(ResponseTemplate::new(404).set_body_string("missing"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/findMessages/missing-line"))
        .respond_with(ResponseTemplate::new(404).set_body_string("missing"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/message/sendText/missing-line"))
        .respond_with(ResponseTemplate::new(404).set_body_string("missing"))
        .mount(&server)
        .await;

    let engine = EvolutionAdapter::new(server.uri(), "test-api-key").unwrap();
    assert_reads(&engine).await;
    assert_send(&engine, "sent-1").await;
    assert_unknown_instance(&engine).await;
    match engine.instance_status("missing-line").await {
        Err(EngineError::Status { status, .. }) => assert_eq!(status, 404),
        other => panic!("expected HTTP status error, got {other:?}"),
    }
}

#[tokio::test]
async fn engine_kind_parses_supported_names() {
    use evolution_core::EngineKind;
    assert_eq!(EngineKind::parse("mock").unwrap(), EngineKind::Mock);
    assert_eq!(
        EngineKind::parse("evolution").unwrap(),
        EngineKind::Evolution
    );
    assert_eq!(
        EngineKind::parse("whatsapp-rust").unwrap(),
        EngineKind::WhatsappRust
    );
    assert_eq!(
        EngineKind::parse("native-whatsapp-rust").unwrap(),
        EngineKind::WhatsappRust
    );
    assert!(EngineKind::parse("cloud-api").is_err());
}
