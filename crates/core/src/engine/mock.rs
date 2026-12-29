use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;

use super::{
    outgoing, Chat, EngineError, Group, InstanceStatus, MediaRequest, Message, MessageKey,
    NumberCheck, Outgoing, PairingQr, Performed, Presence, SendTextRequest, SentMessage,
    WhatsAppEngine,
};

/// A PNG of one pixel.
const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\x9cc\xf8\xcf\xc0\xf0\x1f\0\x05\0\x01\xff\x89\x99=\x1d\0\0\0\0IEND\xaeB`\x82";

#[derive(Debug, Default, Clone)]
struct InstanceData {
    state: String,
    chats: Vec<Chat>,
    messages: HashMap<String, Vec<Message>>,
    fail_sends: bool,
    actions: usize,
}

/// Deterministic in-memory engine for tests and local development.
#[derive(Debug, Clone, Default)]
pub struct MockEngine {
    inner: Arc<Mutex<HashMap<String, InstanceData>>>,
}

impl MockEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn seed_instance(&self, instance_name: &str, state: &str) {
        let mut guard = self.inner.lock();
        guard.insert(
            instance_name.to_string(),
            InstanceData {
                state: state.to_string(),
                chats: Vec::new(),
                messages: HashMap::new(),
                fail_sends: false,
                actions: 0,
            },
        );
    }

    pub async fn seed_chat(&self, instance_name: &str, chat: Chat) {
        let mut guard = self.inner.lock();
        let entry = guard.entry(instance_name.to_string()).or_default();
        if entry.state.is_empty() {
            entry.state = "open".to_string();
        }
        entry.messages.entry(chat.remote_jid.clone()).or_default();
        entry.chats.push(chat);
    }

    pub async fn seed_message(&self, instance_name: &str, message: Message) {
        let mut guard = self.inner.lock();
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

    pub async fn set_instance_state(&self, instance_name: &str, state: &str) {
        let mut guard = self.inner.lock();
        let entry = guard.entry(instance_name.to_string()).or_default();
        entry.state = state.to_string();
    }

    pub async fn set_send_failure(&self, instance_name: &str, fail: bool) {
        let mut guard = self.inner.lock();
        let entry = guard.entry(instance_name.to_string()).or_default();
        if entry.state.is_empty() {
            entry.state = "open".to_string();
        }
        entry.fail_sends = fail;
    }

    pub async fn outbound_messages(&self, instance_name: &str) -> Vec<Message> {
        let guard = self.inner.lock();
        guard
            .get(instance_name)
            .map(|data| {
                data.messages
                    .values()
                    .flatten()
                    .filter(|message| message.from_me)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[async_trait]
impl WhatsAppEngine for MockEngine {
    fn kind(&self) -> super::EngineKind {
        super::EngineKind::Mock
    }

    async fn instance_status(&self, instance_name: &str) -> Result<InstanceStatus, EngineError> {
        let guard = self.inner.lock();
        let data = guard
            .get(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        Ok(InstanceStatus {
            instance_name: instance_name.to_string(),
            state: data.state.clone(),
        })
    }

    async fn list_chats(&self, instance_name: &str) -> Result<Vec<Chat>, EngineError> {
        let guard = self.inner.lock();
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
        let guard = self.inner.lock();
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
        let mut guard = self.inner.lock();
        let data = guard
            .get_mut(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        if data.fail_sends {
            return Err(EngineError::Http(format!(
                "mock send failure for {instance_name}"
            )));
        }
        let chat_id = if request.to.contains('@') {
            request.to.clone()
        } else {
            format!("{}@s.whatsapp.net", request.to)
        };
        let id = format!(
            "mock-{}",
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
        let mut guard = self.inner.lock();
        let data = guard
            .get_mut(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        if data.fail_sends {
            return Err(EngineError::Http(format!(
                "mock send failure for {instance_name}"
            )));
        }
        data.actions += 1;
        let id = format!("mock-action-{}", data.actions);
        outgoing::apply(&mut data.messages, &mut data.chats, id, to, action)
    }

    async fn mark_read(
        &self,
        instance_name: &str,
        to: &str,
        _messages: &[MessageKey],
    ) -> Result<(), EngineError> {
        let mut guard = self.inner.lock();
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

    /// Always the same small picture.
    async fn fetch_media(
        &self,
        instance_name: &str,
        _request: &MediaRequest,
    ) -> Result<Vec<u8>, EngineError> {
        self.instance_status(instance_name).await?;
        Ok(PICTURE.to_vec())
    }

    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError> {
        let status = self.instance_status(instance_name).await?;
        Ok(PairingQr {
            instance_name: instance_name.to_string(),
            state: status.state,
            code: Some(format!("MOCK-QR-{instance_name}")),
            base64: None,
        })
    }
}
