use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;
use whatsapp_rust::prelude::*;
use whatsapp_rust::proto_helpers::MessageExt;

use super::super::{Chat, EngineError, InstanceStatus, Message, SendTextRequest, SentMessage};
use super::{normalize_chat_id, NativeTransport};

struct LiveSession {
    client: Arc<Client>,
    cache: Arc<Mutex<LiveCache>>,
    _handle: BotHandle,
}

/// Live transport backed by the `whatsapp-rust` crate. Sessions stay local
/// until a device is paired; unpaired instances report `close`.
pub struct LiveTransport {
    store_dir: PathBuf,
    sessions: Mutex<HashMap<String, LiveSession>>,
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
        })
    }

    async fn session(&self, instance_name: &str) -> Result<(), EngineError> {
        {
            let guard = self.sessions.lock().await;
            if guard.contains_key(instance_name) {
                return Ok(());
            }
        }
        self.start_session(instance_name).await
    }

    async fn start_session(&self, instance_name: &str) -> Result<(), EngineError> {
        let db_path = self.store_dir.join(format!("{instance_name}.db"));
        let store = SqliteStore::open(db_path.to_string_lossy().as_ref())
            .await
            .map_err(|err| EngineError::Http(format!("native store open failed: {err}")))?;

        let cache = Arc::new(Mutex::new(LiveCache::default()));
        let cache_for_handler = Arc::clone(&cache);
        let bot = Bot::builder()
            .with_backend(store)
            .on_message(move |ctx| {
                let cache = Arc::clone(&cache_for_handler);
                async move {
                    cache.lock().await.record_inbound(&ctx);
                }
            })
            .build()
            .await
            .map_err(|err| EngineError::Http(format!("native bot build failed: {err}")))?;

        let client = bot.client();
        let handle = bot.spawn();

        let mut guard = self.sessions.lock().await;
        guard
            .entry(instance_name.to_string())
            .or_insert(LiveSession {
                client,
                cache,
                _handle: handle,
            });
        Ok(())
    }

    async fn client_and_cache(
        &self,
        instance_name: &str,
    ) -> Result<(Arc<Client>, Arc<Mutex<LiveCache>>), EngineError> {
        self.session(instance_name).await?;
        let guard = self.sessions.lock().await;
        let session = guard
            .get(instance_name)
            .ok_or_else(|| EngineError::UnknownInstance(instance_name.to_string()))?;
        Ok((Arc::clone(&session.client), Arc::clone(&session.cache)))
    }
}

#[derive(Default)]
struct LiveCache {
    chats: HashMap<String, Chat>,
    messages: HashMap<String, Vec<Message>>,
}

impl LiveCache {
    fn record_inbound(&mut self, ctx: &MessageContext) {
        let chat_id = ctx.info.source.chat.to_string();
        let id = ctx.info.id.to_string();
        let from_me = ctx.info.source.is_from_me;
        let text = ctx.message.text_content().map(ToOwned::to_owned);
        let timestamp = Some(ctx.info.timestamp.as_secs());
        self.messages
            .entry(chat_id.clone())
            .or_default()
            .push(Message {
                id,
                chat_id: chat_id.clone(),
                from_me,
                text,
                timestamp,
            });
        let name = ctx.info.push_name.to_string();
        self.chats.entry(chat_id.clone()).or_insert(Chat {
            remote_jid: chat_id,
            name: if name.is_empty() { None } else { Some(name) },
            unread_count: Some(if from_me { 0 } else { 1 }),
        });
    }
}

#[async_trait]
impl NativeTransport for LiveTransport {
    async fn instance_status(&self, instance_name: &str) -> Result<InstanceStatus, EngineError> {
        let (client, _) = self.client_and_cache(instance_name).await?;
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
        let (_, cache) = self.client_and_cache(instance_name).await?;
        let guard = cache.lock().await;
        Ok(guard.chats.values().cloned().collect())
    }

    async fn get_messages(
        &self,
        instance_name: &str,
        chat_id: &str,
    ) -> Result<Vec<Message>, EngineError> {
        let (_, cache) = self.client_and_cache(instance_name).await?;
        let guard = cache.lock().await;
        Ok(guard.messages.get(chat_id).cloned().unwrap_or_default())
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
        let (client, cache) = self.client_and_cache(instance_name).await?;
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
        let mut guard = cache.lock().await;
        guard
            .messages
            .entry(chat_id.clone())
            .or_default()
            .push(Message {
                id: id.clone(),
                chat_id: chat_id.clone(),
                from_me: true,
                text: Some(request.text.clone()),
                timestamp: None,
            });
        guard.chats.entry(chat_id.clone()).or_insert(Chat {
            remote_jid: chat_id.clone(),
            name: None,
            unread_count: Some(0),
        });
        Ok(SentMessage {
            id,
            chat_id,
            text: request.text,
        })
    }

    async fn seed_instance(&self, instance_name: &str, _state: &str) {
        let _ = self.session(instance_name).await;
    }

    async fn seed_chat(&self, instance_name: &str, chat: Chat) {
        if let Ok((_, cache)) = self.client_and_cache(instance_name).await {
            cache
                .lock()
                .await
                .chats
                .insert(chat.remote_jid.clone(), chat);
        }
    }

    async fn seed_message(&self, instance_name: &str, message: Message) {
        if let Ok((_, cache)) = self.client_and_cache(instance_name).await {
            cache
                .lock()
                .await
                .messages
                .entry(message.chat_id.clone())
                .or_default()
                .push(message);
        }
    }
}
