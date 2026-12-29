mod evolution;
mod incoming;
mod mock;
mod outgoing;
mod types;
mod whatsapp_rust;

use std::sync::Arc;

use async_trait::async_trait;

pub use evolution::EvolutionAdapter;
pub use incoming::{Content, MediaInfo, MediaRequest};
pub use mock::MockEngine;
pub use outgoing::{
    Group, Media, MediaKind, MessageKey, NumberCheck, Outgoing, Performed, Presence,
    MAX_MEDIA_BYTES,
};
pub use types::{
    Chat, EngineError, InboundEvent, InboundSink, InstanceStatus, Message, PairingCode, PairingQr,
    SendTextRequest, SentMessage, SinkError,
};
pub use whatsapp_rust::{NativeTransport, SimulatedTransport, WhatsappRustEngine};

/// Pluggable WhatsApp backend. `EvolutionAdapter`, `MockEngine`, and
/// `WhatsappRustEngine` sit behind this trait. Callers pass the engine-native
/// instance name only after the control plane has resolved ownership.
#[async_trait]
pub trait WhatsAppEngine: Send + Sync {
    fn kind(&self) -> EngineKind;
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
    /// Send or change something in a chat. `to` is a phone number or chat id.
    async fn perform(
        &self,
        _instance_name: &str,
        _to: &str,
        _action: &Outgoing,
    ) -> Result<Performed, EngineError> {
        Err(EngineError::Unsupported("this action"))
    }
    async fn mark_read(
        &self,
        _instance_name: &str,
        _to: &str,
        _messages: &[MessageKey],
    ) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("read receipts"))
    }
    async fn set_presence(
        &self,
        _instance_name: &str,
        _to: &str,
        _presence: Presence,
    ) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("typing indicators"))
    }
    /// One answer per number, in the same order.
    async fn check_numbers(
        &self,
        _instance_name: &str,
        _numbers: &[String],
    ) -> Result<Vec<NumberCheck>, EngineError> {
        Err(EngineError::Unsupported("number checks"))
    }
    async fn list_groups(&self, _instance_name: &str) -> Result<Vec<Group>, EngineError> {
        Err(EngineError::Unsupported("groups"))
    }
    /// The file of a received message, at most [`MAX_MEDIA_BYTES`].
    async fn fetch_media(
        &self,
        _instance_name: &str,
        _request: &MediaRequest,
    ) -> Result<Vec<u8>, EngineError> {
        Err(EngineError::Unsupported("fetching files"))
    }
    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError> {
        let status = self.instance_status(instance_name).await?;
        Ok(PairingQr {
            instance_name: status.instance_name,
            state: status.state,
            code: None,
            base64: None,
        })
    }
    /// A code for linking by phone number (digits with country code), for
    /// people who cannot scan a QR code.
    async fn pairing_code(
        &self,
        _instance_name: &str,
        _phone: &str,
    ) -> Result<PairingCode, EngineError> {
        Err(EngineError::Unsupported("pairing by phone number"))
    }
}

/// Runtime engine choice. `WHATSAPP_ENGINE` accepts `mock`, `evolution`,
/// `whatsapp-rust`, and the alias `native-whatsapp-rust`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    Mock,
    Evolution,
    WhatsappRust,
}

impl EngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::Evolution => "evolution",
            Self::WhatsappRust => "whatsapp-rust",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "mock" => Ok(Self::Mock),
            "evolution" => Ok(Self::Evolution),
            "whatsapp-rust" | "native-whatsapp-rust" => Ok(Self::WhatsappRust),
            other => Err(format!("unknown WHATSAPP_ENGINE `{other}`")),
        }
    }

    pub fn from_env() -> Result<Self, String> {
        let raw = std::env::var("WHATSAPP_ENGINE").unwrap_or_else(|_| "mock".to_string());
        Self::parse(&raw)
    }
}

/// Concrete engine plus optional in-process handles used to seed simulated
/// instances after the control plane creates them.
#[derive(Clone)]
pub struct EngineSelection {
    pub kind: EngineKind,
    pub engine: Arc<dyn WhatsAppEngine>,
    pub mock: Option<MockEngine>,
    pub native: Option<WhatsappRustEngine>,
}

impl EngineSelection {
    pub async fn seed_instance(&self, engine_name: &str) {
        if let Some(mock) = &self.mock {
            mock.seed_instance(engine_name, "open").await;
        }
        if let Some(native) = &self.native {
            native.seed_instance(engine_name, "open").await;
        }
    }
}

/// Build the configured engine from process environment.
///
/// - `mock` (default): in-memory `MockEngine`
/// - `evolution`: REST adapter (`EVOLUTION_BASE_URL`, `EVOLUTION_API_KEY`)
/// - `whatsapp-rust`: native adapter. Simulated sessions are the default.
///   Set `WHATSAPP_RUST_LIVE=1` and compile with `native-whatsapp-rust` to
///   bind the live crate.
pub async fn select_engine_from_env() -> Result<EngineSelection, String> {
    match EngineKind::from_env()? {
        EngineKind::Evolution => {
            let base = std::env::var("EVOLUTION_BASE_URL")
                .map_err(|_| "EVOLUTION_BASE_URL is required for the evolution engine")?;
            let key = std::env::var("EVOLUTION_API_KEY")
                .map_err(|_| "EVOLUTION_API_KEY is required for the evolution engine")?;
            let adapter = EvolutionAdapter::new(base, key).map_err(|err| err.to_string())?;
            Ok(EngineSelection {
                kind: EngineKind::Evolution,
                engine: Arc::new(adapter),
                mock: None,
                native: None,
            })
        }
        EngineKind::Mock => {
            let mock = MockEngine::new();
            Ok(EngineSelection {
                kind: EngineKind::Mock,
                engine: Arc::new(mock.clone()),
                mock: Some(mock),
                native: None,
            })
        }
        EngineKind::WhatsappRust => {
            let native = WhatsappRustEngine::from_env()
                .await
                .map_err(|err| err.to_string())?;
            Ok(EngineSelection {
                kind: EngineKind::WhatsappRust,
                engine: Arc::new(native.clone()),
                mock: None,
                native: Some(native),
            })
        }
    }
}
