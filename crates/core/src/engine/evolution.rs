use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    outgoing, Chat, EngineError, Group, InstanceStatus, MediaKind, MediaRequest, Message,
    MessageKey, NumberCheck, Outgoing, PairingCode, PairingQr, Performed, Presence,
    SendTextRequest, SentMessage, WhatsAppEngine,
};

/// WhatsApp accepts a pairing code for about three minutes.
const PAIRING_CODE_SECS: u64 = 180;
/// Evolution API shows typing for this long, and answers only afterwards.
const TYPING_MS: u64 = 3_000;

/// Evolution API `v2.3.7` REST adapter.
///
/// Endpoints:
/// - `GET  /instance/connectionState/{instance}`
/// - `POST /chat/findChats/{instance}`
/// - `POST /chat/findMessages/{instance}`
/// - `POST /message/send*/{instance}`
/// - `/chat/*` for edits, deletes, read receipts, presence, number checks and files
/// - `GET  /group/fetchAllGroups/{instance}`
///
/// Authentication uses the `apikey` header.
#[derive(Clone)]
pub struct EvolutionAdapter {
    client: reqwest::Client,
    base_url: String,
    headers: HeaderMap,
}

impl EvolutionAdapter {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Result<Self, EngineError> {
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(std::time::Duration::from_secs(30))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .pool_max_idle_per_host(32)
            .tcp_keepalive(std::time::Duration::from_secs(30))
            .tcp_nodelay(true)
            .build()
            .map_err(|err| EngineError::Http(err.to_string()))?;
        let api_key = api_key.into();
        let mut headers = HeaderMap::new();
        let value = HeaderValue::from_str(&api_key)
            .map_err(|err| EngineError::Http(format!("invalid apikey header: {err}")))?;
        headers.insert("apikey", value);
        Ok(Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            headers,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn send_bytes(&self, request: reqwest::RequestBuilder) -> Result<Vec<u8>, EngineError> {
        let mut response = request
            .headers(self.headers.clone())
            .send()
            .await
            .map_err(request_error)?;
        let status = response.status();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(request_error)? {
            if body.len() + chunk.len() > MAX_RESPONSE {
                return Err(EngineError::Parse("the response is too large".into()));
            }
            body.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            return Err(EngineError::Status {
                status: status.as_u16(),
                body: String::from_utf8_lossy(&body).into_owned(),
            });
        }
        Ok(body)
    }

    async fn post(&self, path: String, body: Value) -> Result<Value, EngineError> {
        self.send(self.client.post(self.url(&path)).json(&body))
            .await
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, EngineError> {
        let body = self.send_bytes(request).await?;
        serde_json::from_slice(&body).map_err(|err| EngineError::Parse(err.to_string()))
    }
}

/// The largest file in base64, and room for a long list of chats.
const MAX_RESPONSE: usize = 32 * 1024 * 1024;

/// Only a failed connection proves the request never left this process.
fn request_error(err: reqwest::Error) -> EngineError {
    if err.is_connect() || err.is_builder() {
        EngineError::Http(err.to_string())
    } else {
        EngineError::Unconfirmed(err.to_string())
    }
}

#[derive(Debug, Deserialize)]
struct ConnectionStateResponse {
    instance: ConnectionStateInstance,
}

#[derive(Debug, Deserialize)]
struct ConnectionStateInstance {
    #[serde(rename = "instanceName")]
    instance_name: String,
    state: String,
}

#[async_trait]
impl WhatsAppEngine for EvolutionAdapter {
    fn kind(&self) -> super::EngineKind {
        super::EngineKind::Evolution
    }

    async fn instance_status(&self, instance_name: &str) -> Result<InstanceStatus, EngineError> {
        let path = format!("/instance/connectionState/{instance_name}");
        let body = self.send_bytes(self.client.get(self.url(&path))).await?;
        let parsed: ConnectionStateResponse =
            serde_json::from_slice(&body).map_err(|err| EngineError::Parse(err.to_string()))?;
        Ok(InstanceStatus {
            instance_name: parsed.instance.instance_name,
            state: parsed.instance.state,
        })
    }

    async fn list_chats(&self, instance_name: &str) -> Result<Vec<Chat>, EngineError> {
        let path = format!("/chat/findChats/{instance_name}");
        let value = self
            .send(self.client.post(self.url(&path)).json(&json!({
                "where": {},
            })))
            .await?;
        parse_chats(value)
    }

    async fn get_messages(
        &self,
        instance_name: &str,
        chat_id: &str,
    ) -> Result<Vec<Message>, EngineError> {
        let path = format!("/chat/findMessages/{instance_name}");
        let value = self
            .send(self.client.post(self.url(&path)).json(&json!({
                "where": {
                    "key": { "remoteJid": chat_id }
                }
            })))
            .await?;
        parse_messages(value, chat_id)
    }

    async fn send_text(
        &self,
        instance_name: &str,
        request: SendTextRequest,
    ) -> Result<SentMessage, EngineError> {
        let path = format!("/message/sendText/{instance_name}");
        let value = self
            .send(self.client.post(self.url(&path)).json(&json!({
                "number": request.to,
                "text": request.text,
            })))
            .await?;
        parse_sent(value, &request)
    }

    async fn perform(
        &self,
        instance_name: &str,
        to: &str,
        action: &Outgoing,
    ) -> Result<Performed, EngineError> {
        action.validate()?;
        let chat_id = outgoing::recipient(to)?;
        let (route, mut body) = action_request(&chat_id, action);
        let path = format!("/{route}/{instance_name}");
        let value = if matches!(action, Outgoing::Delete { .. }) {
            let request = self.client.delete(self.url(&path)).json(&body);
            self.send(request).await?
        } else {
            body["number"] = json!(chat_id);
            self.post(path, body).await?
        };
        // Without an id the message could never be edited, deleted or matched.
        let id = value.pointer("/key/id").and_then(Value::as_str);
        let id = id.ok_or_else(|| EngineError::Unconfirmed("no message id returned".into()))?;
        let chat = value.pointer("/key/remoteJid").and_then(Value::as_str);
        Ok(Performed {
            id: id.to_string(),
            chat_id: chat.unwrap_or(&chat_id).to_string(),
        })
    }

    async fn mark_read(
        &self,
        instance_name: &str,
        to: &str,
        messages: &[MessageKey],
    ) -> Result<(), EngineError> {
        let chat_id = outgoing::chat_id(to);
        let keys: Vec<Value> = messages.iter().map(|key| key_json(&chat_id, key)).collect();
        let path = format!("/chat/markMessageAsRead/{instance_name}");
        self.post(path, json!({ "readMessages": keys })).await?;
        Ok(())
    }

    async fn set_presence(
        &self,
        instance_name: &str,
        to: &str,
        presence: Presence,
    ) -> Result<(), EngineError> {
        let (presence, delay) = match presence {
            Presence::Typing => ("composing", TYPING_MS),
            Presence::Recording => ("recording", TYPING_MS),
            Presence::Paused => ("paused", 0),
        };
        let body = json!({ "number": outgoing::chat_id(to), "presence": presence, "delay": delay });
        let path = format!("/chat/sendPresence/{instance_name}");
        self.post(path, body).await?;
        Ok(())
    }

    async fn check_numbers(
        &self,
        instance_name: &str,
        numbers: &[String],
    ) -> Result<Vec<NumberCheck>, EngineError> {
        let digits: Vec<String> = numbers.iter().map(|raw| outgoing::digits(raw)).collect();
        let path = format!("/chat/whatsappNumbers/{instance_name}");
        let value = self.post(path, json!({ "numbers": digits })).await?;
        let rows = value
            .as_array()
            .ok_or_else(|| EngineError::Parse("expected a list of numbers".into()))?;
        let check = |(number, digits): (&String, &String)| {
            let row = rows.iter().find(|row| row["number"] == **digits);
            let exists = row.is_some_and(|row| row["exists"] == true);
            let jid = row.and_then(|row| row["jid"].as_str()).filter(|_| exists);
            NumberCheck {
                number: number.clone(),
                exists,
                chat_id: jid.map(ToOwned::to_owned),
            }
        };
        Ok(numbers.iter().zip(&digits).map(check).collect())
    }

    async fn list_groups(&self, instance_name: &str) -> Result<Vec<Group>, EngineError> {
        let path = format!("/group/fetchAllGroups/{instance_name}");
        let request = self.client.get(self.url(&path));
        let value = self
            .send(request.query(&[("getParticipants", "false")]))
            .await?;
        let rows = value
            .as_array()
            .ok_or_else(|| EngineError::Parse("expected a list of groups".into()))?;
        let group = |row: &Value| {
            Some(Group {
                id: row["id"].as_str()?.to_string(),
                subject: row["subject"].as_str().map(ToOwned::to_owned),
                size: row["size"].as_u64().and_then(|size| size.try_into().ok()),
            })
        };
        Ok(rows.iter().filter_map(group).collect())
    }

    async fn fetch_media(
        &self,
        instance_name: &str,
        request: &MediaRequest,
    ) -> Result<Vec<u8>, EngineError> {
        let path = format!("/chat/getBase64FromMediaMessage/{instance_name}");
        let body = json!({ "message": { "key": {
            "id": request.message_id,
            "remoteJid": request.chat_id,
            "fromMe": request.from_me,
        } } });
        let value = self.post(path, body).await?;
        let data = value.get("base64").and_then(Value::as_str);
        let data = data.ok_or_else(|| EngineError::Parse("no file in the response".into()))?;
        STANDARD
            .decode(data)
            .map_err(|_| EngineError::Parse("the file is not valid base64".into()))
    }

    async fn pairing_code(
        &self,
        instance_name: &str,
        phone: &str,
    ) -> Result<PairingCode, EngineError> {
        let path = format!("/instance/connect/{instance_name}");
        let request = self.client.get(self.url(&path)).query(&[("number", phone)]);
        let value = self.send(request).await?;
        let code = value.get("pairingCode").and_then(Value::as_str);
        Ok(PairingCode {
            instance_name: instance_name.to_string(),
            code: code
                .ok_or_else(|| EngineError::Parse("no pairing code in the response".into()))?
                .to_string(),
            expires_in_secs: PAIRING_CODE_SECS,
        })
    }

    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError> {
        let path = format!("/instance/connect/{instance_name}");
        let value = self.send(self.client.get(self.url(&path))).await?;
        let status = self.instance_status(instance_name).await.ok();
        Ok(PairingQr {
            instance_name: instance_name.to_string(),
            state: status
                .map(|item| item.state)
                .unwrap_or_else(|| "connecting".into()),
            code: value
                .get("code")
                .or_else(|| value.get("pairingCode"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            base64: value
                .get("base64")
                .or_else(|| value.get("qrcode").and_then(|qr| qr.get("base64")))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        })
    }
}

fn key_json(chat_id: &str, key: &MessageKey) -> Value {
    let mut json = json!({ "remoteJid": chat_id, "fromMe": key.from_me, "id": key.id });
    if let Some(participant) = &key.participant {
        json["participant"] = json!(participant);
    }
    json
}

/// The route and body for an action, without the instance and the number.
fn action_request(chat_id: &str, action: &Outgoing) -> (&'static str, Value) {
    match action {
        Outgoing::Text { text } => ("message/sendText", json!({ "text": text })),
        Outgoing::Reply {
            text,
            to,
            quoted_text,
        } => {
            let quoted = json!({
                "key": key_json(chat_id, to),
                "message": { "conversation": quoted_text.as_deref().unwrap_or("") },
            });
            (
                "message/sendText",
                json!({ "text": text, "quoted": quoted }),
            )
        }
        Outgoing::Media(media) => match media.kind {
            MediaKind::Voice => ("message/sendWhatsAppAudio", json!({ "audio": media.data })),
            MediaKind::Sticker => ("message/sendSticker", json!({ "sticker": media.data })),
            kind => {
                let mut body = json!({
                    "mediatype": kind,
                    "mimetype": media.mimetype,
                    "media": media.data,
                });
                if let Some(caption) = &media.caption {
                    body["caption"] = json!(caption);
                }
                if let Some(file_name) = &media.file_name {
                    body["fileName"] = json!(file_name);
                }
                ("message/sendMedia", body)
            }
        },
        Outgoing::Location {
            latitude,
            longitude,
            name,
            address,
        } => (
            "message/sendLocation",
            json!({
                "latitude": latitude,
                "longitude": longitude,
                "name": name.as_deref().unwrap_or(""),
                "address": address.as_deref().unwrap_or(""),
            }),
        ),
        Outgoing::Contact { name, phone } => {
            let digits = outgoing::digits(phone);
            let phone = format!("+{digits}");
            let contact = json!({ "fullName": name, "wuid": digits, "phoneNumber": phone });
            ("message/sendContact", json!({ "contact": [contact] }))
        }
        Outgoing::Poll {
            question,
            options,
            choices,
        } => (
            "message/sendPoll",
            json!({ "name": question, "selectableCount": choices, "values": options }),
        ),
        Outgoing::Reaction { message, emoji } => (
            "message/sendReaction",
            json!({ "key": key_json(chat_id, message), "reaction": emoji }),
        ),
        Outgoing::Edit { message_id, text } => {
            let key = json!({ "remoteJid": chat_id, "fromMe": true, "id": message_id });
            ("chat/updateMessage", json!({ "key": key, "text": text }))
        }
        Outgoing::Delete { message } => {
            ("chat/deleteMessageForEveryone", key_json(chat_id, message))
        }
    }
}

fn parse_chats(value: Value) -> Result<Vec<Chat>, EngineError> {
    let items = match value {
        Value::Array(items) => items,
        Value::Object(mut map) => match map.remove("chats") {
            Some(Value::Array(items)) => items,
            _ => return Err(EngineError::Parse("expected chat array".into())),
        },
        _ => return Err(EngineError::Parse("expected chat array".into())),
    };
    items.into_iter().map(parse_chat).collect()
}

fn parse_chat(value: Value) -> Result<Chat, EngineError> {
    let remote_jid = value
        .get("remoteJid")
        .or_else(|| value.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| EngineError::Parse("chat missing remoteJid".into()))?
        .to_string();
    let name = value
        .get("pushName")
        .or_else(|| value.get("name"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let unread_count = value.get("unreadCount").and_then(Value::as_i64);
    Ok(Chat {
        remote_jid,
        name,
        unread_count,
    })
}

fn parse_messages(value: Value, fallback_chat: &str) -> Result<Vec<Message>, EngineError> {
    let records = match value {
        Value::Object(mut map) => map
            .get_mut("messages")
            .and_then(Value::as_object_mut)
            .and_then(|messages| messages.remove("records"))
            .and_then(|records| match records {
                Value::Array(items) => Some(items),
                _ => None,
            })
            .ok_or_else(|| EngineError::Parse("expected messages.records".into()))?,
        Value::Array(items) => items,
        _ => return Err(EngineError::Parse("expected messages.records".into())),
    };
    records
        .into_iter()
        .map(|record| parse_message(record, fallback_chat))
        .collect()
}

fn parse_message(value: Value, fallback_chat: &str) -> Result<Message, EngineError> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("key")
                .and_then(|key| key.get("id"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_string();
    let chat_id = value
        .get("key")
        .and_then(|key| key.get("remoteJid"))
        .and_then(Value::as_str)
        .unwrap_or(fallback_chat)
        .to_string();
    let from_me = value
        .get("fromMe")
        .or_else(|| value.get("key").and_then(|key| key.get("fromMe")))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = extract_text(&value);
    let timestamp = value
        .get("timestamp")
        .or_else(|| value.get("messageTimestamp"))
        .and_then(Value::as_i64);
    Ok(Message {
        id,
        chat_id,
        from_me,
        text,
        timestamp,
    })
}

fn extract_text(value: &Value) -> Option<String> {
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    let message = value.get("message")?;
    message
        .get("conversation")
        .and_then(Value::as_str)
        .or_else(|| {
            message
                .get("extendedTextMessage")
                .and_then(|ext| ext.get("text"))
                .and_then(Value::as_str)
        })
        .map(ToOwned::to_owned)
}

fn parse_sent(value: Value, request: &SendTextRequest) -> Result<SentMessage, EngineError> {
    let id = value
        .get("key")
        .and_then(|key| key.get("id"))
        .and_then(Value::as_str)
        .or_else(|| value.get("id").and_then(Value::as_str))
        .unwrap_or("unknown")
        .to_string();
    let chat_id = value
        .get("key")
        .and_then(|key| key.get("remoteJid"))
        .and_then(Value::as_str)
        .unwrap_or(&request.to)
        .to_string();
    Ok(SentMessage {
        id,
        chat_id,
        text: request.text.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::WhatsAppEngine;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn adapter(server: &MockServer) -> EvolutionAdapter {
        EvolutionAdapter::new(server.uri(), "test-api-key").unwrap()
    }

    #[tokio::test]
    async fn instance_status_sends_apikey_and_parses_state() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/instance/connectionState/acme-line"))
            .and(header("apikey", "test-api-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "instance": { "instanceName": "acme-line", "state": "open" }
            })))
            .mount(&server)
            .await;

        let status = adapter(&server)
            .await
            .instance_status("acme-line")
            .await
            .unwrap();
        assert_eq!(status.instance_name, "acme-line");
        assert_eq!(status.state, "open");
    }

    #[tokio::test]
    async fn list_chats_posts_find_chats_payload() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/findChats/acme-line"))
            .and(header("apikey", "test-api-key"))
            .and(body_json(json!({ "where": {} })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "remoteJid": "5511999999999@s.whatsapp.net",
                    "pushName": "Ada",
                    "unreadCount": 2
                }
            ])))
            .mount(&server)
            .await;

        let chats = adapter(&server)
            .await
            .list_chats("acme-line")
            .await
            .unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].remote_jid, "5511999999999@s.whatsapp.net");
        assert_eq!(chats[0].name.as_deref(), Some("Ada"));
        assert_eq!(chats[0].unread_count, Some(2));
    }

    #[tokio::test]
    async fn get_messages_posts_remote_jid_filter() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/findMessages/acme-line"))
            .and(header("apikey", "test-api-key"))
            .and(body_json(json!({
                "where": { "key": { "remoteJid": "5511999999999@s.whatsapp.net" } }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "messages": {
                    "total": 1,
                    "pages": 1,
                    "currentPage": 1,
                    "records": [{
                        "id": "msg-1",
                        "key": {
                            "remoteJid": "5511999999999@s.whatsapp.net",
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

        let messages = adapter(&server)
            .await
            .get_messages("acme-line", "5511999999999@s.whatsapp.net")
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, "msg-1");
        assert_eq!(messages[0].text.as_deref(), Some("hello"));
        assert!(!messages[0].from_me);
    }

    #[tokio::test]
    async fn send_text_posts_number_and_text() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/message/sendText/acme-line"))
            .and(header("apikey", "test-api-key"))
            .and(body_json(json!({
                "number": "5511999999999",
                "text": "hello from rust"
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "key": {
                    "remoteJid": "5511999999999@s.whatsapp.net",
                    "fromMe": true,
                    "id": "sent-1"
                },
                "message": { "conversation": "hello from rust" },
                "status": "PENDING"
            })))
            .mount(&server)
            .await;

        let sent = adapter(&server)
            .await
            .send_text(
                "acme-line",
                SendTextRequest {
                    to: "5511999999999".into(),
                    text: "hello from rust".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(sent.id, "sent-1");
        assert_eq!(sent.chat_id, "5511999999999@s.whatsapp.net");
        assert_eq!(sent.text, "hello from rust");
    }
}
