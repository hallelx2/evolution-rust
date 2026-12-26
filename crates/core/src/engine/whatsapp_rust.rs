use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use super::{
    Chat, EngineError, InstanceStatus, Message, SendTextRequest, SentMessage, WhatsAppEngine,
};

#[cfg(feature = "native-whatsapp-rust")]
mod live;

/// Session operations the native engine needs from either a simulated store
/// or a live `whatsapp-rust` client. Tests and CI use [`SimulatedTransport`].
#[async_trait]
pub trait NativeTransport: Send + Sync {
    async fn instance_status(&self, instance_name: &str) -> Result<InstanceStatus, EngineError>;
    async fn list_chats(&self, instance_name: &str) -> Result<Vec<Chat>, EngineError>;
    async fn get_messages(
        &self,
        instance_name: &str,
        chat_id: &str,
    ) -> Result<Vec<Message>, EngineError>;
    async fn send_text(
        &self,
        instance_name: &str,
        request: SendTextRequest,
    ) -> Result<SentMessage, EngineError>;
    async fn seed_instance(&self, instance_name: &str, state: &str);
    async fn seed_chat(&self, instance_name: &str, chat: Chat);
    async fn seed_message(&self, instance_name: &str, message: Message);
}

#[derive(Debug, Default, Clone)]
struct InstanceData {
    state: String,
    chats: Vec<Chat>,
    messages: HashMap<String, Vec<Message>>,
}

/// In-process WhatsApp session stand-in. No sockets, pairing, or credentials.
#[derive(Debug, Clone, Default)]
pub struct SimulatedTransport {
    inner: Arc<Mutex<HashMap<String, InstanceData>>>,
}

impl SimulatedTransport {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl NativeTransport for SimulatedTransport {
    async fn instance_status(&self, instance_name: &str) -> Result<InstanceStatus, EngineError> {
        let guard = self.inner.lock().await;
        let data = guard
            .get(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        Ok(InstanceStatus {
            instance_name: instance_name.to_string(),
            state: data.state.clone(),
        })
    }

    async fn list_chats(&self, instance_name: &str) -> Result<Vec<Chat>, EngineError> {
        let guard = self.inner.lock().await;
        let data = guard
            .get(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        Ok(data.chats.clone())
    }

    async fn get_messages(
        &self,
        instance_name: &str,
        chat_id: &str,
    ) -> Result<Vec<Message>, EngineError> {
        let guard = self.inner.lock().await;
        let data = guard
            .get(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        Ok(data.messages.get(chat_id).cloned().unwrap_or_default())
    }

    async fn send_text(
        &self,
        instance_name: &str,
        request: SendTextRequest,
    ) -> Result<SentMessage, EngineError> {
        if request.to.trim().is_empty() || request.text.trim().is_empty() {
            return Err(EngineError::Http(
                "native send_text requires non-empty to and text".into(),
            ));
        }
        let mut guard = self.inner.lock().await;
        let data = guard
            .get_mut(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        let chat_id = normalize_chat_id(&request.to);
        let id = format!(
            "wa-rust-{}",
            data.messages.values().map(Vec::len).sum::<usize>() + 1
        );
        let message = Message {
            id: id.clone(),
            chat_id: chat_id.clone(),
            from_me: true,
            text: Some(request.text.clone()),
            timestamp: Some(0),
        };
        data.messages
            .entry(chat_id.clone())
            .or_default()
            .push(message);
        if !data.chats.iter().any(|chat| chat.remote_jid == chat_id) {
            data.chats.push(Chat {
                remote_jid: chat_id.clone(),
                name: None,
                unread_count: Some(0),
            });
        }
        Ok(SentMessage {
            id,
            chat_id,
            text: request.text,
        })
    }

    async fn seed_instance(&self, instance_name: &str, state: &str) {
        let mut guard = self.inner.lock().await;
        guard.insert(
            instance_name.to_string(),
            InstanceData {
                state: state.to_string(),
                chats: Vec::new(),
                messages: HashMap::new(),
            },
        );
    }

    async fn seed_chat(&self, instance_name: &str, chat: Chat) {
        let mut guard = self.inner.lock().await;
        let entry = guard.entry(instance_name.to_string()).or_default();
        if entry.state.is_empty() {
            entry.state = "open".to_string();
        }
        entry.messages.entry(chat.remote_jid.clone()).or_default();
        entry.chats.push(chat);
    }

    async fn seed_message(&self, instance_name: &str, message: Message) {
        let mut guard = self.inner.lock().await;
        let entry = guard.entry(instance_name.to_string()).or_default();
        if entry.state.is_empty() {
            entry.state = "open".to_string();
        }
        entry
            .messages
            .entry(message.chat_id.clone())
            .or_default()
            .push(message);
    }
}

/// Native WhatsApp Web engine. Defaults to [`SimulatedTransport`]. Live
/// sessions require the `native-whatsapp-rust` feature and `WHATSAPP_RUST_LIVE=1`.
#[derive(Clone)]
pub struct WhatsappRustEngine {
    transport: Arc<dyn NativeTransport>,
}

impl WhatsappRustEngine {
    pub fn simulated() -> Self {
        Self::with_transport(Arc::new(SimulatedTransport::new()))
    }

    pub fn with_transport(transport: Arc<dyn NativeTransport>) -> Self {
        Self { transport }
    }

    pub async fn from_env() -> Result<Self, EngineError> {
        let live = std::env::var("WHATSAPP_RUST_LIVE")
            .map(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes"))
            .unwrap_or(false);
        if live {
            #[cfg(feature = "native-whatsapp-rust")]
            {
                let store_dir = std::env::var("WHATSAPP_RUST_STORE_DIR")
                    .unwrap_or_else(|_| "whatsapp-rust-sessions".to_string());
                return Ok(Self::with_transport(Arc::new(
                    live::LiveTransport::new(store_dir).await?,
                )));
            }
            #[cfg(not(feature = "native-whatsapp-rust"))]
            {
                return Err(EngineError::Http(
                    "WHATSAPP_RUST_LIVE=1 requires building with the native-whatsapp-rust feature"
                        .into(),
                ));
            }
        }
        Ok(Self::simulated())
    }

    pub async fn seed_instance(&self, instance_name: &str, state: &str) {
        self.transport.seed_instance(instance_name, state).await;
    }

    pub async fn seed_chat(&self, instance_name: &str, chat: Chat) {
        self.transport.seed_chat(instance_name, chat).await;
    }

    pub async fn seed_message(&self, instance_name: &str, message: Message) {
        self.transport.seed_message(instance_name, message).await;
    }
}

#[async_trait]
impl WhatsAppEngine for WhatsappRustEngine {
    async fn instance_status(&self, instance_name: &str) -> Result<InstanceStatus, EngineError> {
        self.transport.instance_status(instance_name).await
    }

    async fn list_chats(&self, instance_name: &str) -> Result<Vec<Chat>, EngineError> {
        self.transport.list_chats(instance_name).await
    }

    async fn get_messages(
        &self,
        instance_name: &str,
        chat_id: &str,
    ) -> Result<Vec<Message>, EngineError> {
        self.transport.get_messages(instance_name, chat_id).await
    }

    async fn send_text(
        &self,
        instance_name: &str,
        request: SendTextRequest,
    ) -> Result<SentMessage, EngineError> {
        self.transport.send_text(instance_name, request).await
    }
}

pub(crate) fn normalize_chat_id(to: &str) -> String {
    if to.contains('@') {
        to.to_string()
    } else {
        format!("{to}@s.whatsapp.net")
    }
}
