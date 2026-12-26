mod evolution;
mod mock;
mod types;

use async_trait::async_trait;

pub use evolution::EvolutionAdapter;
pub use mock::MockEngine;
pub use types::{
    Chat, EngineError, InstanceStatus, Message, PairingQr, SendTextRequest, SentMessage,
};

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
    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError> {
        let status = self.instance_status(instance_name).await?;
        Ok(PairingQr {
            instance_name: status.instance_name,
            state: status.state,
            code: None,
            base64: None,
        })
    }
}
