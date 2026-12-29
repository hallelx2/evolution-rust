use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::Content;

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

/// The code a person types on their phone under "Link with phone number".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairingCode {
    pub instance_name: String,
    pub code: String,
    pub expires_in_secs: u64,
}

/// A message that reached a native session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundEvent {
    pub message_id: String,
    pub chat_id: String,
    pub from_me: bool,
    pub push_name: Option<String>,
    pub text: Option<String>,
    pub timestamp: Option<i64>,
    pub content: Content,
}

pub type SinkError = Box<dyn std::error::Error + Send + Sync>;

/// Where a native session puts incoming messages. `Ok` means they are stored:
/// only then is WhatsApp told that they arrived. The same message can come
/// again, so storing it must be idempotent.
#[async_trait]
pub trait InboundSink: Send + Sync {
    async fn store(&self, instance_name: &str, events: &[InboundEvent]) -> Result<(), SinkError>;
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
    #[error("{0}")]
    Invalid(String),
    #[error("this engine does not support {0}")]
    Unsupported(&'static str),
    #[error("instance `{0}` is not registered on the mock engine")]
    UnknownInstance(String),
}

impl EngineError {
    /// Whether the message may have reached WhatsApp despite the error.
    pub fn may_have_sent(&self) -> bool {
        matches!(self, Self::Unconfirmed(_) | Self::Parse(_))
    }
}
