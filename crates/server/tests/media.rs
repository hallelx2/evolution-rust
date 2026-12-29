//! Files of received messages: what is recorded, and who can fetch them.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use evolution_core::{
    AuthScope, Content, InboundEvent, MediaInfo, SimulatedTransport, Store, WhatsAppInstance,
    WhatsappRustEngine,
};
use evolution_server::{app, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    store: Store,
    whatsapp: SimulatedTransport,
    line: WhatsAppInstance,
    tenant: String,
    other: String,
}

async fn seed() -> Fixture {
    let store = Store::connect_memory().await.unwrap();
    let whatsapp = SimulatedTransport::new();
    let engine = WhatsappRustEngine::with_transport(Arc::new(whatsapp.clone()));
    engine.seed_instance("line-a", "open").await;
    let mut state = AppState::new(store.clone(), Arc::new(engine.clone()));
    state.native_engine = Some(engine);
    state.connect_native_inbound();

    let org = store.insert_organization("Org").await.unwrap();
    let mut tokens = Vec::new();
    let mut tenants = Vec::new();
    for name in ["A", "B"] {
        let tenant = store.insert_tenant(org.id, name).await.unwrap();
        let scope = AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant.id,
        };
        tokens.push(store.issue_token(scope).await.unwrap().raw_token);
        tenants.push(tenant.id);
    }
    let line = store
        .insert_instance(org.id, tenants[0], "Line", "line-a")
        .await
        .unwrap();
    Fixture {
        app: app(state),
        store,
        whatsapp,
        line,
        other: tokens.pop().unwrap(),
        tenant: tokens.pop().unwrap(),
    }
}

impl Fixture {
    async fn get(&self, token: &str, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let request = Request::get(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let (status, headers) = (response.status(), response.headers().clone());
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, body.to_vec())
    }

    /// The newest message, as the API lists it.
    async fn newest(&self) -> Value {
        let (_, _, body) = self.get(&self.tenant, "/api/inbound-messages").await;
        serde_json::from_slice::<Value>(&body).unwrap()[0].take()
    }

    async fn receive(&self, id: &str, media: Option<MediaInfo>) -> Value {
        let content = Content {
            kind: Some(if media.is_some() { "document" } else { "text" }.into()),
            media,
            media_ref: Some("secret-ref".into()),
        };
        let event = InboundEvent {
            message_id: id.into(),
            chat_id: "111@s.whatsapp.net".into(),
            from_me: false,
            push_name: None,
            text: None,
            timestamp: None,
            content,
        };
        self.whatsapp.receive("line-a", event).await.unwrap();
        self.newest().await
    }

    async fn webhook(&self, id: &str, message: Value) -> Value {
        let (_, secret) = self
            .store
            .rotate_webhook_secret_with_grace(
                AuthScope::Tenant {
                    organization_id: self.line.organization_id,
                    tenant_id: self.line.tenant_id,
                },
                self.line.id,
                None,
            )
            .await
            .unwrap();
        let body = json!({ "event": "messages.upsert", "data": {
            "key": { "id": id, "remoteJid": "111@s.whatsapp.net", "fromMe": false },
            "message": message,
        } });
        let request = Request::post(format!("/webhooks/evolution/{}", self.line.id))
            .header("x-webhook-secret", secret)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{message}");
        self.newest().await
    }
}

fn file(mimetype: &str, size: u64, name: &str) -> MediaInfo {
    MediaInfo::new(Some(mimetype.into()), Some(size), Some(name.into()), false)
}

fn media_path(message: &Value) -> String {
    let id = message["id"].as_str().unwrap();
    format!("/api/inbound-messages/{id}/media")
}

#[tokio::test]
async fn only_the_tenant_that_received_a_file_can_fetch_it() {
    let fixture = seed().await;
    let message = fixture
        .receive("f-1", Some(file("application/pdf", 10, "Ré çu.pdf")))
        .await;
    assert_eq!(message["kind"], "document");
    assert_eq!(message["media"]["mimetype"], "application/pdf");
    assert_eq!(message["media"]["size"], 10);
    assert_eq!(message["media"]["file_name"], "Ré çu.pdf");
    let shown = message.to_string();
    assert!(
        !shown.contains("secret-ref"),
        "the key must stay here: {shown}"
    );

    let path = media_path(&message);
    let (status, headers, body) = fixture.get(&fixture.tenant, &path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"secret-ref", "the simulated file is its reference");
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename*=UTF-8''R%C3%A9%20%C3%A7u.pdf"
    );

    let (status, _, body) = fixture.get(&fixture.other, &path).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!body.windows(6).any(|part| part == b"secret"));
}

#[tokio::test]
async fn a_web_page_is_never_served_as_one() {
    let fixture = seed().await;
    for sent in ["text/html", "image/svg+xml", "IMAGE/PNG\r\nX: y"] {
        let message = fixture
            .receive(sent, Some(file(sent, 10, "a\r\nb\"c")))
            .await;
        let (status, headers, _) = fixture.get(&fixture.tenant, &media_path(&message)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}

#[tokio::test]
async fn what_cannot_be_fetched_says_why() {
    let fixture = seed().await;
    let huge = file("video/mp4", 17 * 1024 * 1024, "film.mp4");
    let once = MediaInfo {
        view_once: true,
        ..file("image/jpeg", 10, "x.jpg")
    };
    for (id, media, expected) in [
        ("huge", Some(huge), StatusCode::PAYLOAD_TOO_LARGE),
        ("once", Some(once), StatusCode::CONFLICT),
        ("text", None, StatusCode::NOT_FOUND),
    ] {
        let message = fixture.receive(id, media).await;
        let (status, _, _) = fixture.get(&fixture.tenant, &media_path(&message)).await;
        assert_eq!(status, expected, "{id}");
    }
}

#[tokio::test]
async fn a_webhook_message_records_its_file_and_its_caption() {
    let fixture = seed().await;
    let photo = json!({ "mimetype": "image/jpeg", "caption": "the receipt",
        "fileLength": { "low": 2048, "high": 0, "unsigned": true } });
    let stored = fixture
        .webhook("w-1", json!({ "imageMessage": photo }))
        .await;
    assert_eq!(stored["text"], "the receipt");
    assert_eq!(stored["kind"], "image");
    assert_eq!(stored["media"]["size"], 2048);

    let note = json!({ "ptt": true, "mimetype": "audio/ogg; codecs=opus", "fileLength": "99" });
    let stored = fixture
        .webhook("w-2", json!({ "audioMessage": note }))
        .await;
    assert_eq!(stored["kind"], "voice");
    assert_eq!(stored["media"]["size"], 99);

    // Chats with disappearing messages wrap every message.
    let wrapped = json!({ "ephemeralMessage": { "message": {
        "extendedTextMessage": { "text": "still here" } } } });
    let stored = fixture.webhook("w-3", wrapped).await;
    assert_eq!(stored["text"], "still here");
    assert_eq!(stored["kind"], "text");

    let once = json!({ "viewOnceMessageV2": { "message": { "imageMessage": photo } } });
    let stored = fixture.webhook("w-4", once).await;
    assert_eq!(stored["media"]["view_once"], true);

    let stored = fixture
        .webhook("w-5", json!({ "pollCreationMessageV3": {} }))
        .await;
    assert_eq!(stored["kind"], "poll");
}
