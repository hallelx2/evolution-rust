use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use tokio::sync::Mutex;

use super::{
    outgoing, Chat, EngineError, Group, InboundEvent, InboundSink, InstanceStatus, MediaRequest,
    Message, MessageKey, NumberCheck, Outgoing, PairingCode, PairingQr, Performed, Presence,
    SendTextRequest, SentMessage, SinkError, WhatsAppEngine,
};

#[cfg(any(test, feature = "native-whatsapp-rust"))]
#[cfg_attr(not(feature = "native-whatsapp-rust"), allow(dead_code))]
mod cache;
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
    async fn perform(
        &self,
        instance_name: &str,
        to: &str,
        action: &Outgoing,
    ) -> Result<Performed, EngineError>;
    async fn mark_read(
        &self,
        instance_name: &str,
        to: &str,
        messages: &[MessageKey],
    ) -> Result<(), EngineError>;
    async fn set_presence(
        &self,
        instance_name: &str,
        to: &str,
        presence: Presence,
    ) -> Result<(), EngineError>;
    async fn check_numbers(
        &self,
        instance_name: &str,
        numbers: &[String],
    ) -> Result<Vec<NumberCheck>, EngineError>;
    async fn list_groups(&self, instance_name: &str) -> Result<Vec<Group>, EngineError>;
    async fn fetch_media(
        &self,
        instance_name: &str,
        request: &MediaRequest,
    ) -> Result<Vec<u8>, EngineError>;
    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError>;
    async fn pairing_code(
        &self,
        instance_name: &str,
        phone: &str,
    ) -> Result<PairingCode, EngineError>;
    /// Set once, before the first session starts.
    fn set_inbound_sink(&self, sink: Arc<dyn InboundSink>);
    async fn seed_instance(&self, instance_name: &str, state: &str);
    async fn seed_chat(&self, instance_name: &str, chat: Chat);
    async fn seed_message(&self, instance_name: &str, message: Message);
}

#[derive(Debug, Default, Clone)]
struct InstanceData {
    state: String,
    chats: Vec<Chat>,
    messages: HashMap<String, Vec<Message>>,
    actions: usize,
}

fn no_media_ref() -> EngineError {
    EngineError::Invalid("the details needed to fetch this file were not kept".into())
}

/// In-process WhatsApp session stand-in. No sockets, pairing, or credentials.
#[derive(Clone, Default)]
pub struct SimulatedTransport {
    inner: Arc<Mutex<HashMap<String, InstanceData>>>,
    sink: Arc<OnceLock<Arc<dyn InboundSink>>>,
}

impl SimulatedTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Act as WhatsApp delivering a message. `Ok` stands for the
    /// acknowledgement; on `Err` WhatsApp would deliver it again.
    pub async fn receive(&self, instance_name: &str, event: InboundEvent) -> Result<(), SinkError> {
        if let Some(sink) = self.sink.get() {
            sink.store(instance_name, std::slice::from_ref(&event))
                .await?;
        }
        let message = Message {
            id: event.message_id,
            chat_id: event.chat_id,
            from_me: event.from_me,
            text: event.text,
            timestamp: event.timestamp,
        };
        self.seed_message(instance_name, message).await;
        Ok(())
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
        let chat_id = outgoing::chat_id(&request.to);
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

    async fn perform(
        &self,
        instance_name: &str,
        to: &str,
        action: &Outgoing,
    ) -> Result<Performed, EngineError> {
        let mut guard = self.inner.lock().await;
        let data = guard
            .get_mut(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        data.actions += 1;
        let id = format!("wa-rust-action-{}", data.actions);
        outgoing::apply(&mut data.messages, &mut data.chats, id, to, action)
    }

    async fn mark_read(
        &self,
        instance_name: &str,
        to: &str,
        _messages: &[MessageKey],
    ) -> Result<(), EngineError> {
        let mut guard = self.inner.lock().await;
        let data = guard
            .get_mut(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        let chat_id = outgoing::chat_id(to);
        for chat in data
            .chats
            .iter_mut()
            .filter(|chat| chat.remote_jid == chat_id)
        {
            chat.unread_count = Some(0);
        }
        Ok(())
    }

    async fn set_presence(
        &self,
        instance_name: &str,
        _to: &str,
        _presence: Presence,
    ) -> Result<(), EngineError> {
        self.instance_status(instance_name).await.map(|_| ())
    }

    async fn check_numbers(
        &self,
        instance_name: &str,
        numbers: &[String],
    ) -> Result<Vec<NumberCheck>, EngineError> {
        self.instance_status(instance_name).await?;
        Ok(outgoing::plausible_numbers(numbers))
    }

    async fn list_groups(&self, instance_name: &str) -> Result<Vec<Group>, EngineError> {
        let chats = self.list_chats(instance_name).await?;
        let groups = chats
            .into_iter()
            .filter(|chat| chat.remote_jid.ends_with("@g.us"));
        Ok(groups
            .map(|chat| Group {
                id: chat.remote_jid,
                subject: chat.name,
                size: None,
            })
            .collect())
    }

    /// The simulated file is its own reference.
    async fn fetch_media(
        &self,
        instance_name: &str,
        request: &MediaRequest,
    ) -> Result<Vec<u8>, EngineError> {
        self.instance_status(instance_name).await?;
        let file = request.media_ref.clone();
        file.map(String::into_bytes).ok_or_else(no_media_ref)
    }

    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError> {
        let state = self.instance_status(instance_name).await?.state;
        let code = (state != "open").then(|| format!("simulated-qr-{instance_name}"));
        Ok(PairingQr {
            instance_name: instance_name.to_string(),
            state,
            code,
            base64: None,
        })
    }

    async fn pairing_code(
        &self,
        instance_name: &str,
        _phone: &str,
    ) -> Result<PairingCode, EngineError> {
        if self.instance_status(instance_name).await?.state == "open" {
            return Err(EngineError::Http("the instance is already paired".into()));
        }
        Ok(PairingCode {
            instance_name: instance_name.to_string(),
            code: "SIMU-LATE".into(),
            expires_in_secs: 180,
        })
    }

    fn set_inbound_sink(&self, sink: Arc<dyn InboundSink>) {
        let _ = self.sink.set(sink);
    }

    async fn seed_instance(&self, instance_name: &str, state: &str) {
        let mut guard = self.inner.lock().await;
        guard.insert(
            instance_name.to_string(),
            InstanceData {
                state: state.to_string(),
                chats: Vec::new(),
                messages: HashMap::new(),
                actions: 0,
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

    /// Where incoming messages go. Set it before any session starts.
    pub fn set_inbound_sink(&self, sink: Arc<dyn InboundSink>) {
        self.transport.set_inbound_sink(sink);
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
    fn kind(&self) -> super::EngineKind {
        super::EngineKind::WhatsappRust
    }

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

    async fn perform(
        &self,
        instance_name: &str,
        to: &str,
        action: &Outgoing,
    ) -> Result<Performed, EngineError> {
        self.transport.perform(instance_name, to, action).await
    }
    async fn mark_read(
        &self,
        instance_name: &str,
        to: &str,
        messages: &[MessageKey],
    ) -> Result<(), EngineError> {
        self.transport.mark_read(instance_name, to, messages).await
    }
    async fn set_presence(
        &self,
        instance_name: &str,
        to: &str,
        presence: Presence,
    ) -> Result<(), EngineError> {
        self.transport
            .set_presence(instance_name, to, presence)
            .await
    }
    async fn check_numbers(
        &self,
        instance_name: &str,
        numbers: &[String],
    ) -> Result<Vec<NumberCheck>, EngineError> {
        self.transport.check_numbers(instance_name, numbers).await
    }
    async fn list_groups(&self, instance_name: &str) -> Result<Vec<Group>, EngineError> {
        self.transport.list_groups(instance_name).await
    }

    async fn fetch_media(
        &self,
        instance_name: &str,
        request: &MediaRequest,
    ) -> Result<Vec<u8>, EngineError> {
        self.transport.fetch_media(instance_name, request).await
    }

    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError> {
        self.transport.pairing_qr(instance_name).await
    }

    async fn pairing_code(
        &self,
        instance_name: &str,
        phone: &str,
    ) -> Result<PairingCode, EngineError> {
        self.transport.pairing_code(instance_name, phone).await
    }
}
