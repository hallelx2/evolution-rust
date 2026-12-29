use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstanceStatus {
    pub instance_name: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairingQr {
    pub instance_name: String,
    pub state: String,
    pub code: Option<String>,
    pub base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Chat {
    pub remote_jid: String,
    pub name: Option<String>,
    pub unread_count: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub chat_id: String,
    pub from_me: bool,
    pub text: Option<String>,
    pub timestamp: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SendTextRequest {
    pub to: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SentMessage {
    pub id: String,
    pub chat_id: String,
    pub text: String,
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("engine request failed: {0}")]
    Http(String),
    /// The request may have reached WhatsApp. Never retry it automatically.
    #[error("engine did not confirm the request: {0}")]
    Unconfirmed(String),
    #[error("engine returned status {status}: {body}")]
    Status { status: u16, body: String },
    #[error("engine response could not be parsed: {0}")]
    Parse(String),
    #[error("instance `{0}` is not registered on the mock engine")]
    UnknownInstance(String),
}
