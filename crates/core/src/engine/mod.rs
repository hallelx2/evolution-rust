mod evolution;
mod mock;
mod types;

use async_trait::async_trait;

pub use evolution::EvolutionAdapter;
pub use mock::MockEngine;
pub use types::{Chat, EngineError, InstanceStatus, Message, SendTextRequest, SentMessage};

/// Pluggable WhatsApp backend. Future `WhatsappRustEngine` and `CloudApiAdapter`
/// implementations sit behind this trait. Callers pass the engine-native
/// instance name only after the control plane has resolved ownership.
#[async_trait]
pub trait WhatsAppEngine: Send + Sync {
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
}
