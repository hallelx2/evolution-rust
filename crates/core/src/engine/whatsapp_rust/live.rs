use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{watch, Mutex};
use tokio::time::Instant;
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::*;
use whatsapp_rust::proto_helpers::MessageExt;
use whatsapp_rust::{HookResult, InboundDurabilityHook};

use super::super::{
    Chat, EngineError, InboundEvent, InboundSink, InstanceStatus, Message, PairingCode, PairingQr,
    SendTextRequest, SentMessage,
};
use super::cache::ChatCache;
use super::{normalize_chat_id, NativeTransport};

/// How long a pairing request waits for WhatsApp to issue a QR code.
const QR_WAIT: Duration = Duration::from_secs(15);
/// WhatsApp accepts a pairing code for about three minutes.
const PAIR_CODE_SECS: u64 = 180;

type Sink = Arc<OnceLock<Arc<dyn InboundSink>>>;

#[derive(Clone)]
struct Qr {
    code: String,
    expires_at: Instant,
}

struct LiveSession {
    client: Arc<Client>,
    cache: Arc<Mutex<ChatCache>>,
    qr: watch::Receiver<Option<Qr>>,
    logged_out: Arc<AtomicBool>,
    /// While someone may be typing a pairing code, the session must stay up.
    pair_code_until: Option<Instant>,
    handle: BotHandle,
}

/// Live transport backed by the `whatsapp-rust` crate. Sessions stay local
/// until a device is paired; unpaired instances report `close`.
pub struct LiveTransport {
    store_dir: PathBuf,
    sessions: Mutex<HashMap<String, LiveSession>>,
    sink: Sink,
}

/// WhatsApp is told a message arrived only after the sink has stored it. After
/// a crash or a failed write WhatsApp sends it again.
struct StoreBeforeAck {
    instance_name: String,
    cache: Arc<Mutex<ChatCache>>,
    sink: Sink,
}

#[async_trait]
impl InboundDurabilityHook for StoreBeforeAck {
    async fn on_messages(&self, _client: Arc<Client>, batch: &[InboundMessage]) -> HookResult<()> {
        let events: Vec<InboundEvent> = batch
            .iter()
            .map(|item| InboundEvent {
                message_id: item.info.id.to_string(),
                chat_id: item.info.source.chat.to_string(),
                from_me: item.info.source.is_from_me,
                push_name: Some(item.info.push_name.to_string()).filter(|name| !name.is_empty()),
                text: item.message.text_content().map(ToOwned::to_owned),
                timestamp: Some(item.info.timestamp.as_secs()),
            })
            .collect();
        if let Some(sink) = self.sink.get() {
            sink.store(&self.instance_name, &events).await?;
        }
        let mut cache = self.cache.lock().await;
        for event in events {
            cache.record(event);
        }
        Ok(())
    }
}

impl LiveTransport {
    pub async fn new(store_dir: impl Into<PathBuf>) -> Result<Self, EngineError> {
        let store_dir = store_dir.into();
        tokio::fs::create_dir_all(&store_dir)
            .await
            .map_err(|err| EngineError::Http(format!("native session dir: {err}")))?;
        Ok(Self {
            store_dir,
            sessions: Mutex::new(HashMap::new()),
            sink: Arc::default(),
        })
    }

    async fn start_session(&self, instance_name: &str) -> Result<LiveSession, EngineError> {
        let db_path = self.store_dir.join(format!("{instance_name}.db"));
        let store = SqliteStore::open(db_path.to_string_lossy().as_ref())
            .await
            .map_err(|err| EngineError::Http(format!("native store open failed: {err}")))?;

        let cache = Arc::new(Mutex::new(ChatCache::default()));
        let logged_out = Arc::new(AtomicBool::new(false));
        let logged_out_flag = Arc::clone(&logged_out);
        let (qr_tx, qr) = watch::channel(None);
        let bot = Bot::builder()
            .with_backend(store)
            .with_inbound_durability_hook(StoreBeforeAck {
                instance_name: instance_name.to_string(),
                cache: Arc::clone(&cache),
                sink: Arc::clone(&self.sink),
            })
            .on_qr_code(move |code, valid_for| {
                qr_tx.send_replace(Some(Qr {
                    code,
                    expires_at: Instant::now() + valid_for,
                }));
                async {}
            })
            .on_logged_out(move |_| {
                logged_out_flag.store(true, Ordering::SeqCst);
                async {}
            })
            .build()
            .await
            .map_err(|err| EngineError::Http(format!("native bot build failed: {err}")))?;

        Ok(LiveSession {
            client: bot.client(),
            cache,
            qr,
            logged_out,
            pair_code_until: None,
            handle: bot.spawn(),
        })
    }

    /// Run `read` on the session, starting it first if needed. The map stays
    /// locked while a session starts, so one device file is never opened twice.
    async fn with_session<T>(
        &self,
        instance_name: &str,
        read: impl FnOnce(&mut LiveSession) -> T,
    ) -> Result<T, EngineError> {
        let mut sessions = self.sessions.lock().await;
        if !sessions.contains_key(instance_name) {
            let session = self.start_session(instance_name).await?;
            sessions.insert(instance_name.to_string(), session);
        }
        sessions
            .get_mut(instance_name)
            .map(read)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))
    }

    async fn client(&self, instance_name: &str) -> Result<Arc<Client>, EngineError> {
        self.with_session(instance_name, |session| Arc::clone(&session.client))
            .await
    }

    async fn cache(&self, instance_name: &str) -> Result<Arc<Mutex<ChatCache>>, EngineError> {
        self.with_session(instance_name, |session| Arc::clone(&session.cache))
            .await
    }

    /// After the phone unlinks us the stored device can never log in again.
    /// Set its files aside, so that pairing starts with a new device.
    async fn reset_if_logged_out(&self, instance_name: &str) -> Result<(), EngineError> {
        let mut sessions = self.sessions.lock().await;
        let gone = sessions
            .get(instance_name)
            .is_some_and(|session| session.logged_out.load(Ordering::SeqCst));
        if !gone {
            return Ok(());
        }
        if let Some(session) = sessions.remove(instance_name) {
            stop(session).await;
        }
        set_aside(&self.store_dir, instance_name)
            .await
            .map_err(|err| EngineError::Http(format!("native session reset failed: {err}")))
    }
}

async fn stop(session: LiveSession) {
    let report = session.handle.shutdown().await;
    tracing::debug!(?report, "native session stopped");
}

async fn set_aside(dir: &Path, instance_name: &str) -> std::io::Result<()> {
    let stamp = chrono::Utc::now().timestamp();
    for suffix in ["", "-wal", "-shm"] {
        let from = dir.join(format!("{instance_name}.db{suffix}"));
        let to = dir.join(format!("{instance_name}.unlinked-{stamp}.db{suffix}"));
        match tokio::fs::rename(from, to).await {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

#[async_trait]
impl NativeTransport for LiveTransport {
    async fn instance_status(&self, instance_name: &str) -> Result<InstanceStatus, EngineError> {
        let client = self.client(instance_name).await?;
        let state = if client.is_logged_in() {
            "open"
        } else {
            "close"
        };
        Ok(InstanceStatus {
            instance_name: instance_name.to_string(),
            state: state.to_string(),
        })
    }

    async fn list_chats(&self, instance_name: &str) -> Result<Vec<Chat>, EngineError> {
        let cache = self.cache(instance_name).await?;
        let chats = cache.lock().await.chats();
        Ok(chats)
    }

    async fn get_messages(
        &self,
        instance_name: &str,
        chat_id: &str,
    ) -> Result<Vec<Message>, EngineError> {
        let cache = self.cache(instance_name).await?;
        let messages = cache.lock().await.messages(chat_id);
        Ok(messages)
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
        let client = self.client(instance_name).await?;
        if !client.is_logged_in() {
            return Err(EngineError::Http(
                "native session is not logged in; pair the instance before sending".into(),
            ));
        }
        let chat_id = normalize_chat_id(&request.to);
        let jid: Jid = chat_id
            .parse()
            .map_err(|err| EngineError::Http(format!("invalid chat jid `{chat_id}`: {err}")))?;
        let sent = client
            .send_text(&jid, request.text.clone())
            .await
            .map_err(|err| EngineError::Http(err.to_string()))?;
        let id = sent.message_id.to_string();
        self.cache(instance_name).await?.lock().await.push(Message {
            id: id.clone(),
            chat_id: chat_id.clone(),
            from_me: true,
            text: Some(request.text.clone()),
            timestamp: Some(chrono::Utc::now().timestamp()),
        });
        Ok(SentMessage {
            id,
            chat_id,
            text: request.text,
        })
    }

    async fn pairing_qr(&self, instance_name: &str) -> Result<PairingQr, EngineError> {
        self.reset_if_logged_out(instance_name).await?;
        let (client, mut qr) = self
            .with_session(instance_name, |session| {
                (Arc::clone(&session.client), session.qr.clone())
            })
            .await?;
        let answer = |state: &str, code: Option<String>| PairingQr {
            instance_name: instance_name.to_string(),
            state: state.to_string(),
            code,
            base64: None,
        };
        let give_up = Instant::now() + QR_WAIT;
        loop {
            if client.is_logged_in() {
                return Ok(answer("open", None));
            }
            let current = qr.borrow_and_update().clone();
            if let Some(current) = current.filter(|qr| qr.expires_at > Instant::now()) {
                return Ok(answer("connecting", Some(current.code)));
            }
            if !matches!(
                tokio::time::timeout_at(give_up, qr.changed()).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
        // WhatsApp issues a handful of codes per connection and then stops, so
        // connect again. Only our own session: another request may already have
        // replaced it. It is restarted at once, because a linked
        // phone that is only offline still needs a session to receive with.
        let mut sessions = self.sessions.lock().await;
        let stale = sessions.get(instance_name).is_some_and(|session| {
            Arc::ptr_eq(&session.client, &client)
                && !session
                    .pair_code_until
                    .is_some_and(|until| until > Instant::now())
        });
        if stale && !client.is_logged_in() {
            if let Some(session) = sessions.remove(instance_name) {
                stop(session).await;
            }
            let session = self.start_session(instance_name).await?;
            sessions.insert(instance_name.to_string(), session);
        }
        drop(sessions);
        Err(EngineError::Http(
            "WhatsApp did not issue a pairing code in time; try again".into(),
        ))
    }

    async fn pairing_code(
        &self,
        instance_name: &str,
        phone: &str,
    ) -> Result<PairingCode, EngineError> {
        // The first QR code also shows that the connection is ready to pair.
        if self.pairing_qr(instance_name).await?.state == "open" {
            return Err(EngineError::Http("the instance is already paired".into()));
        }
        let client = self
            .with_session(instance_name, |session| {
                session.pair_code_until =
                    Some(Instant::now() + Duration::from_secs(PAIR_CODE_SECS));
                Arc::clone(&session.client)
            })
            .await?;
        // A new request replaces a code that nobody used.
        client.cancel_pair_code().await;
        let code = client
            .pair_with_code(PairCodeOptions {
                phone_number: phone.to_string(),
                ..Default::default()
            })
            .await
            .map_err(|err| EngineError::Http(format!("pairing code refused: {err}")))?;
        Ok(PairingCode {
            instance_name: instance_name.to_string(),
            code,
            expires_in_secs: PAIR_CODE_SECS,
        })
    }

    fn set_inbound_sink(&self, sink: Arc<dyn InboundSink>) {
        let _ = self.sink.set(sink);
    }

    async fn seed_instance(&self, instance_name: &str, _state: &str) {
        if let Err(err) = self.client(instance_name).await {
            tracing::warn!(instance_name, "native session did not start: {err}");
        }
    }

    async fn seed_chat(&self, instance_name: &str, chat: Chat) {
        if let Ok(cache) = self.cache(instance_name).await {
            cache.lock().await.put_chat(chat);
        }
    }

    async fn seed_message(&self, instance_name: &str, message: Message) {
        if let Ok(cache) = self.cache(instance_name).await {
            cache.lock().await.push(message);
        }
    }
}
