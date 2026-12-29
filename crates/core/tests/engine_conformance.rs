//! Shared `WhatsAppEngine` contract. The same assertions run against
//! `MockEngine`, `EvolutionAdapter` (wiremock), and `WhatsappRustEngine`.

use evolution_core::{
    Chat, EngineError, EvolutionAdapter, MediaRequest, Message, MessageKey, MockEngine, Outgoing,
    Presence, SendTextRequest, WhatsAppEngine, WhatsappRustEngine,
};
use serde_json::json;
use wiremock::matchers::{header, method, path, path_regex};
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

/// One of everything, on the seeded chat. The last one deletes `own`, a
/// message sent earlier, after editing it.
fn every_action(own: &str) -> Vec<Outgoing> {
    let file = |kind: &str, mimetype: &str| {
        json!({ "type": "media", "kind": kind, "mimetype": mimetype, "data": "aGVsbG8=",
                "caption": "a file", "file_name": "file.bin" })
    };
    let theirs = json!({ "id": "msg-1" });
    [
        json!({ "type": "text", "text": "hi" }),
        json!({ "type": "reply", "text": "yes", "to": theirs, "quoted_text": "hello" }),
        file("image", "image/png"),
        file("video", "video/mp4"),
        file("audio", "audio/mpeg"),
        file("voice", "audio/ogg; codecs=opus"),
        file("document", "application/pdf"),
        file("sticker", "image/webp"),
        json!({ "type": "location", "latitude": 7.4, "longitude": 3.9, "name": "Ibadan" }),
        json!({ "type": "contact", "name": "Ada", "phone": "+234 801 234 5678" }),
        json!({ "type": "poll", "question": "When?", "options": ["Mon", "Tue"], "choices": 1 }),
        json!({ "type": "reaction", "message": theirs, "emoji": "+" }),
        json!({ "type": "edit", "message_id": own, "text": "fixed" }),
        json!({ "type": "delete", "message": { "id": own, "from_me": true } }),
    ]
    .into_iter()
    .map(|raw| serde_json::from_value(raw).unwrap())
    .collect()
}

async fn assert_actions(engine: &dyn WhatsAppEngine) {
    let hello = SendTextRequest {
        to: CHAT_ID.into(),
        text: "helo".into(),
    };
    let own = engine.send_text(INSTANCE, hello).await.unwrap().id;
    for action in every_action(&own) {
        // The number as a person writes it, and the chat id, reach one chat.
        for to in ["+55 11 99999-9999", CHAT_ID] {
            if to == CHAT_ID && matches!(action, Outgoing::Delete { .. }) {
                continue;
            }
            let done = engine.perform(INSTANCE, to, &action).await;
            let done = done.unwrap_or_else(|err| panic!("{}: {err}", action.kind()));
            assert!(!done.id.is_empty(), "{}", action.kind());
            assert_eq!(done.chat_id, CHAT_ID, "{}", action.kind());
        }
    }

    let text = Outgoing::Text { text: "hi".into() };
    assert!(engine
        .perform("missing-line", CHAT_ID, &text)
        .await
        .is_err());
    for nobody in ["", "abc", "@s.whatsapp.net"] {
        let refused = engine.perform(INSTANCE, nobody, &text).await;
        assert!(
            matches!(refused, Err(EngineError::Invalid(_))),
            "{nobody:?}"
        );
    }
    let empty = Outgoing::Text { text: " ".into() };
    let refused = engine.perform(INSTANCE, CHAT_ID, &empty).await;
    assert!(matches!(refused, Err(EngineError::Invalid(_))));

    let key: MessageKey = serde_json::from_value(json!({ "id": "msg-1" })).unwrap();
    engine.mark_read(INSTANCE, CHAT_ID, &[key]).await.unwrap();
    for presence in [Presence::Typing, Presence::Recording, Presence::Paused] {
        engine
            .set_presence(INSTANCE, CHAT_ID, presence)
            .await
            .unwrap();
    }

    let numbers = ["+55 11 99999-9999".to_string(), "12".to_string()];
    let checked = engine.check_numbers(INSTANCE, &numbers).await.unwrap();
    assert_eq!(checked.len(), 2);
    assert_eq!(checked[0].number, numbers[0]);
    assert!(checked[0].exists);
    assert_eq!(checked[0].chat_id.as_deref(), Some(CHAT_ID));
    assert!(!checked[1].exists);
    assert_eq!(checked[1].chat_id, None);
}

async fn assert_groups(engine: &dyn WhatsAppEngine) {
    let groups = engine.list_groups(INSTANCE).await.unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].id, "120363@g.us");
    assert_eq!(groups[0].subject.as_deref(), Some("Team"));
}

fn seeded_group() -> Chat {
    Chat {
        remote_jid: "120363@g.us".into(),
        name: Some("Team".into()),
        unread_count: None,
    }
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
    assert_actions(&engine).await;
    engine.seed_chat(INSTANCE, seeded_group()).await;
    assert_groups(&engine).await;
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
    assert_actions(&engine).await;
    engine.seed_chat(INSTANCE, seeded_group()).await;
    assert_groups(&engine).await;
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

/// The requests must be the ones Evolution API 2.3.7 accepts, so this checks
/// each route with its body against the fields its own schemas require.
#[tokio::test]
async fn evolution_adapter_performs_every_action() {
    let server = MockServer::start().await;
    let sent = json!({ "key": { "remoteJid": CHAT_ID, "fromMe": true, "id": "sent-1" } });
    for (verb, route, answer) in [
        ("POST", "/message/[a-zA-Z]+", sent.clone()),
        ("POST", "/chat/updateMessage", sent.clone()),
        ("DELETE", "/chat/deleteMessageForEveryone", sent),
        (
            "POST",
            "/chat/markMessageAsRead",
            json!({ "read": "success" }),
        ),
        (
            "POST",
            "/chat/sendPresence",
            json!({ "presence": "composing" }),
        ),
        (
            "POST",
            "/chat/whatsappNumbers",
            json!([
                { "number": "5511999999999", "exists": true, "jid": CHAT_ID },
                { "number": "12", "exists": false, "jid": "12@s.whatsapp.net" }
            ]),
        ),
        (
            "GET",
            "/group/fetchAllGroups",
            json!([{ "id": "120363@g.us", "subject": "Team", "size": 3 }]),
        ),
    ] {
        Mock::given(method(verb))
            .and(path_regex(format!("^{route}/{INSTANCE}$")))
            .and(header("apikey", "test-api-key"))
            .respond_with(ResponseTemplate::new(201).set_body_json(answer))
            .mount(&server)
            .await;
    }
    let engine = EvolutionAdapter::new(server.uri(), "test-api-key").unwrap();
    assert_actions(&engine).await;
    assert_groups(&engine).await;

    let theirs = json!({ "remoteJid": CHAT_ID, "fromMe": false, "id": "msg-1" });
    let own = json!({ "remoteJid": CHAT_ID, "fromMe": true, "id": "sent-1" });
    let media = |kind: &str, mimetype: &str| {
        json!({ "number": CHAT_ID, "mediatype": kind, "mimetype": mimetype,
                "media": "aGVsbG8=", "caption": "a file", "fileName": "file.bin" })
    };
    let expected = [
        (
            "message/sendText",
            json!({ "number": CHAT_ID, "text": "hi" }),
        ),
        (
            "message/sendText",
            json!({ "number": CHAT_ID, "text": "yes",
                    "quoted": { "key": theirs, "message": { "conversation": "hello" } } }),
        ),
        ("message/sendMedia", media("image", "image/png")),
        ("message/sendMedia", media("video", "video/mp4")),
        ("message/sendMedia", media("audio", "audio/mpeg")),
        (
            "message/sendWhatsAppAudio",
            json!({ "number": CHAT_ID, "audio": "aGVsbG8=" }),
        ),
        ("message/sendMedia", media("document", "application/pdf")),
        (
            "message/sendSticker",
            json!({ "number": CHAT_ID, "sticker": "aGVsbG8=" }),
        ),
        (
            "message/sendLocation",
            json!({ "number": CHAT_ID, "latitude": 7.4, "longitude": 3.9,
                    "name": "Ibadan", "address": "" }),
        ),
        (
            "message/sendContact",
            json!({ "number": CHAT_ID, "contact": [{ "fullName": "Ada",
                    "wuid": "2348012345678", "phoneNumber": "+2348012345678" }] }),
        ),
        (
            "message/sendPoll",
            json!({ "number": CHAT_ID, "name": "When?", "selectableCount": 1,
                    "values": ["Mon", "Tue"] }),
        ),
        (
            "message/sendReaction",
            json!({ "number": CHAT_ID, "key": theirs, "reaction": "+" }),
        ),
        (
            "chat/updateMessage",
            json!({ "number": CHAT_ID, "key": own, "text": "fixed" }),
        ),
        ("chat/deleteMessageForEveryone", own.clone()),
        (
            "chat/markMessageAsRead",
            json!({ "readMessages": [theirs] }),
        ),
        (
            "chat/sendPresence",
            json!({ "number": CHAT_ID, "presence": "recording", "delay": 3000 }),
        ),
        (
            "chat/whatsappNumbers",
            json!({ "numbers": ["5511999999999", "12"] }),
        ),
    ];
    let requests = server.received_requests().await.unwrap();
    for (route, body) in expected {
        let found = requests.iter().any(|request| {
            request.url.path() == format!("/{route}/{INSTANCE}")
                && request
                    .body_json::<serde_json::Value>()
                    .is_ok_and(|got| got == body)
        });
        assert!(found, "no request to {route} with {body}");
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

#[tokio::test]
async fn evolution_adapter_fetches_a_file_by_message_id() {
    let server = MockServer::start().await;
    let route = format!("/chat/getBase64FromMediaMessage/{INSTANCE}");
    Mock::given(method("POST"))
        .and(path(route))
        .and(wiremock::matchers::body_partial_json(
            json!({ "message": { "key": { "id": "msg-1" } } }),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "base64": "aGVsbG8=" })))
        .mount(&server)
        .await;
    let engine = EvolutionAdapter::new(server.uri(), "test-key").unwrap();
    let request = MediaRequest {
        message_id: "msg-1".into(),
        chat_id: CHAT_ID.into(),
        from_me: false,
        kind: "image".into(),
        media_ref: None,
    };
    let file = engine.fetch_media(INSTANCE, &request).await.unwrap();
    assert_eq!(file, b"hello");
}
