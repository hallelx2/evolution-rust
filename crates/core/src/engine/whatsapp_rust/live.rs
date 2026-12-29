use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Mutex};
use tokio::time::Instant;
use whatsapp_rust::download::{ClientDownloadError, DownloadLimits, DownloadParams, MediaType};
use whatsapp_rust::features::{MediaRetryResult, MediaReuploadRequest};
use whatsapp_rust::media::{
    audio_message, document_message, image_message, video_message, AudioOptions, DocumentOptions,
    ImageOptions, VideoOptions,
};
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::*;
use whatsapp_rust::proto_helpers::{build_quote_context, MessageExt};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::UploadOptions;
use whatsapp_rust::{HookResult, InboundDurabilityHook};

use super::super::{
    Chat, Content, EngineError, Group, InboundEvent, InboundSink, InstanceStatus, Media, MediaInfo,
    MediaKind, MediaRequest, Message, MessageKey, NumberCheck, Outgoing, PairingCode, PairingQr,
    Performed, Presence, SendTextRequest, SentMessage, MAX_MEDIA_BYTES,
};
use super::cache::ChatCache;
use super::{no_media_ref, outgoing, NativeTransport};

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
                text: text(&item.message),
                timestamp: Some(item.info.timestamp.as_secs()),
                content: content(&item.message, &item.info.source.sender),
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

    async fn paired_client(&self, instance_name: &str) -> Result<Arc<Client>, EngineError> {
        let client = self.client(instance_name).await?;
        if client.is_logged_in() {
            return Ok(client);
        }
        Err(EngineError::Http(
            "native session is not logged in; pair the instance before sending".into(),
        ))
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

fn refused(err: impl std::fmt::Display) -> EngineError {
    EngineError::Http(err.to_string())
}

fn parse_jid(raw: &str) -> Result<Jid, EngineError> {
    raw.parse()
        .map_err(|_| EngineError::Invalid(format!("`{raw}` is not a WhatsApp id")))
}

/// Hand an action to WhatsApp and return the id it was sent under.
async fn deliver(client: &Client, chat: &Jid, action: &Outgoing) -> Result<String, EngineError> {
    let mut message = wa::Message::default();
    match action {
        Outgoing::Text { text } => message = wa::Message::text(text.clone()),
        Outgoing::Reply {
            text,
            to,
            quoted_text,
        } => {
            let author = match &to.participant {
                Some(participant) => participant.clone(),
                None if to.from_me => client.pn().map(|jid| jid.to_string()).unwrap_or_default(),
                None => chat.to_string(),
            };
            let quoted = wa::Message::text(quoted_text.clone().unwrap_or_default());
            let mut reply = wa::message::ExtendedTextMessage::default();
            reply.text = Some(text.clone());
            reply.context_info =
                MessageField::some(build_quote_context(to.id.clone(), author, &quoted));
            message.extended_text_message = MessageField::some(reply);
        }
        Outgoing::Media(media) => message = upload(client, media).await?,
        Outgoing::Location {
            latitude,
            longitude,
            name,
            address,
        } => {
            let mut location = wa::message::LocationMessage::default();
            location.degrees_latitude = Some(*latitude);
            location.degrees_longitude = Some(*longitude);
            location.name = name.clone();
            location.address = address.clone();
            message.location_message = MessageField::some(location);
        }
        Outgoing::Contact { name, phone } => {
            let mut contact = wa::message::ContactMessage::default();
            contact.display_name = Some(name.clone());
            contact.vcard = Some(outgoing::vcard(name, phone));
            message.contact_message = MessageField::some(contact);
        }
        Outgoing::Poll {
            question,
            options,
            choices,
        } => {
            let polls = client.polls();
            let poll = polls.create(chat, question, options, *choices).await;
            return Ok(poll.map_err(refused)?.send_result().message_id.to_string());
        }
        Outgoing::Reaction { message, emoji } => {
            let author = message.participant.as_deref().map(parse_jid).transpose()?;
            let target = target(chat, message, author.as_ref())?;
            let sent = client.send_reaction(&target, emoji).await;
            return Ok(sent.map_err(refused)?.message_id.to_string());
        }
        Outgoing::Edit { message_id, text } => {
            let text = wa::Message::text(text.clone());
            let options = EditOptions::default();
            let sent = client.edit_message_raw(chat, message_id.as_str(), text, options);
            return Ok(sent.await.map_err(refused)?.message_id.to_string());
        }
        Outgoing::Delete { message } => {
            let author = message.participant.as_deref().map(parse_jid).transpose()?;
            let target = target(chat, message, author.as_ref())?;
            let sent = client.revoke_message(&target).await;
            return Ok(sent.map_err(refused)?.message_id.to_string());
        }
    }
    let sent = client.send_message(chat, message).await;
    Ok(sent.map_err(refused)?.message_id.to_string())
}

fn target<'a>(
    chat: &'a Jid,
    key: &MessageKey,
    author: Option<&'a Jid>,
) -> Result<MessageRef<'a>, EngineError> {
    let invalid = |err: MessageRefError| EngineError::Invalid(err.to_string());
    let id = MessageId::try_from(key.id.clone()).map_err(invalid)?;
    MessageRef::new(chat, id, author, key.from_me).map_err(invalid)
}

async fn upload(client: &Client, media: &Media) -> Result<wa::Message, EngineError> {
    let kind = match media.kind {
        MediaKind::Image => MediaType::Image,
        MediaKind::Video => MediaType::Video,
        MediaKind::Audio | MediaKind::Voice => MediaType::Audio,
        MediaKind::Document => MediaType::Document,
        MediaKind::Sticker => MediaType::Sticker,
    };
    let file = client.upload(media.bytes()?, kind, UploadOptions::default());
    let file = file.await.map_err(refused)?;
    let mimetype = Some(media.mimetype.clone());
    let caption = media.caption.clone();
    Ok(match media.kind {
        MediaKind::Image => {
            let mut options = ImageOptions::default();
            options.mimetype = mimetype;
            options.caption = caption;
            image_message(file, options)
        }
        MediaKind::Video => {
            let mut options = VideoOptions::default();
            options.mimetype = mimetype;
            options.caption = caption;
            video_message(file, options)
        }
        MediaKind::Audio | MediaKind::Voice => {
            let mut options = AudioOptions::default();
            options.mimetype = mimetype;
            options.ptt = Some(media.kind == MediaKind::Voice);
            audio_message(file, options)
        }
        MediaKind::Document => {
            let mut options = DocumentOptions::default();
            options.mimetype = mimetype;
            options.caption = caption;
            options.file_name = media.file_name.clone();
            document_message(file, options)
        }
        MediaKind::Sticker => {
            let mut sticker = wa::message::StickerMessage::default();
            sticker.url = Some(file.url);
            sticker.direct_path = Some(file.direct_path);
            sticker.media_key = Some(file.media_key.to_vec());
            sticker.file_sha256 = Some(file.file_sha256.to_vec());
            sticker.file_enc_sha256 = Some(file.file_enc_sha256.to_vec());
            sticker.file_length = Some(file.file_length);
            sticker.media_key_timestamp = Some(file.media_key_timestamp);
            sticker.mimetype = mimetype;
            let mut message = wa::Message::default();
            message.sticker_message = MessageField::some(sticker);
            message
        }
    })
}

/// What it takes to download a file later: where it is, the key that decrypts
/// it, and who to ask for it again once WhatsApp has deleted its copy.
#[derive(Serialize, Deserialize)]
struct FileRef {
    path: String,
    key: String,
    sha256: String,
    enc_sha256: String,
    size: u64,
    sender: String,
}

/// A caption counts as the text of a message.
fn text(message: &wa::Message) -> Option<String> {
    let text = message.text_content().or_else(|| message.get_caption());
    text.map(ToOwned::to_owned)
}

fn content(message: &wa::Message, sender: &Jid) -> Content {
    let view_once = message.is_view_once();
    let base = message.get_base_message();
    macro_rules! file {
        ($file:expr, $kind:expr, $name:expr) => {{
            let file = $file;
            // Without all of these WhatsApp will not hand the file over.
            let media_ref = (|| {
                Some(FileRef {
                    path: file.direct_path.clone()?,
                    key: STANDARD.encode(file.media_key.as_ref()?),
                    sha256: STANDARD.encode(file.file_sha256.as_ref()?),
                    enc_sha256: STANDARD.encode(file.file_enc_sha256.as_ref()?),
                    size: file.file_length?,
                    sender: sender.to_string(),
                })
            })();
            let media_ref = media_ref.filter(|_| !view_once);
            let media = MediaInfo::new(file.mimetype.clone(), file.file_length, $name, view_once);
            return Content {
                kind: Some($kind.to_string()),
                media: Some(media),
                media_ref: media_ref.and_then(|file| serde_json::to_string(&file).ok()),
            };
        }};
    }
    if let Some(image) = base.image_message.as_option() {
        file!(image, "image", None);
    }
    let video = base.video_message.as_option();
    if let Some(video) = video.or(base.ptv_message.as_option()) {
        file!(video, "video", None);
    }
    if let Some(audio) = base.audio_message.as_option() {
        let voice = audio.ptt == Some(true);
        file!(audio, if voice { "voice" } else { "audio" }, None);
    }
    if let Some(document) = base.document_message.as_option() {
        let name = document.file_name.clone().or(document.title.clone());
        file!(document, "document", name);
    }
    if let Some(sticker) = base.sticker_message.as_option() {
        file!(sticker, "sticker", None);
    }
    let location = base.location_message.as_option().is_some()
        || base.live_location_message.as_option().is_some();
    let contact = base.contact_message.as_option().is_some()
        || base.contacts_array_message.as_option().is_some();
    let polls = [
        &base.poll_creation_message,
        &base.poll_creation_message_v2,
        &base.poll_creation_message_v3,
    ];
    let kind = if message.text_content().is_some() {
        "text"
    } else if location {
        "location"
    } else if contact {
        "contact"
    } else if polls.iter().any(|poll| poll.as_option().is_some()) {
        "poll"
    } else if base.reaction_message.as_option().is_some() {
        "reaction"
    } else {
        "other"
    };
    Content {
        kind: Some(kind.to_string()),
        ..Content::default()
    }
}

async fn download(client: &Client, request: &MediaRequest) -> Result<Vec<u8>, EngineError> {
    let raw = request.media_ref.as_deref().ok_or_else(no_media_ref)?;
    let file: FileRef = serde_json::from_str(raw).map_err(|_| no_media_ref())?;
    let bytes = |text: &str| STANDARD.decode(text).map_err(|_| no_media_ref());
    let (key, sha256) = (bytes(&file.key)?, bytes(&file.sha256)?);
    let kind = match request.kind.as_str() {
        "image" => MediaType::Image,
        "video" => MediaType::Video,
        "audio" | "voice" => MediaType::Audio,
        "sticker" => MediaType::Sticker,
        _ => MediaType::Document,
    };
    let limit = MAX_MEDIA_BYTES as u64;
    // Encryption adds a little.
    let limits = DownloadLimits::new(limit + 1024, limit);
    let enc_sha256 = bytes(&file.enc_sha256)?;
    let stored = DownloadParams::encrypted(&file.path, &key, &sha256, &enc_sha256, file.size, kind)
        .map_err(refused)?;
    match client.download(&stored, limits).await {
        Err(ClientDownloadError::ReferenceRejected(_)) => {}
        done => return done.map_err(refused),
    }
    // WhatsApp keeps a file for some weeks. After that the phone that has it
    // can upload it again.
    let chat = parse_jid(&request.chat_id)?;
    let sender = parse_jid(&file.sender)?;
    let author = request.chat_id.ends_with("@g.us").then_some(&sender);
    let id = MessageId::try_from(request.message_id.clone()).map_err(refused)?;
    let again = MediaReuploadRequest {
        target: MessageRef::new(&chat, id, author, request.from_me).map_err(refused)?,
        media_key: key.as_slice().try_into().map_err(|_| no_media_ref())?,
    };
    let answer = client.media_reupload().request(&again).await;
    let MediaRetryResult::Success { direct_path, .. } = answer.map_err(refused)? else {
        return Err(refused(
            "the file has expired and the phone no longer has it",
        ));
    };
    let fresh = DownloadParams::reupload(direct_path, &key, &sha256, file.size, kind);
    let fresh = client.download(&fresh.map_err(refused)?, limits).await;
    fresh.map_err(refused)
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
        let action = Outgoing::Text { text: request.text };
        let sent = self.perform(instance_name, &request.to, &action).await?;
        Ok(SentMessage {
            id: sent.id,
            chat_id: sent.chat_id,
            text: action.preview().unwrap_or_default(),
        })
    }

    async fn perform(
        &self,
        instance_name: &str,
        to: &str,
        action: &Outgoing,
    ) -> Result<Performed, EngineError> {
        action.validate()?;
        let client = self.paired_client(instance_name).await?;
        let chat_id = outgoing::recipient(to)?;
        let id = deliver(&client, &parse_jid(&chat_id)?, action).await?;
        let cache = self.cache(instance_name).await?;
        let mut cache = cache.lock().await;
        match action {
            Outgoing::Edit { message_id, text } => cache.edit(&chat_id, message_id, text),
            Outgoing::Delete { message } => cache.remove(&chat_id, &message.id),
            Outgoing::Reaction { .. } => {}
            _ => cache.push(Message {
                id: id.clone(),
                chat_id: chat_id.clone(),
                from_me: true,
                text: action.preview(),
                timestamp: Some(chrono::Utc::now().timestamp()),
            }),
        }
        Ok(Performed { id, chat_id })
    }

    async fn mark_read(
        &self,
        instance_name: &str,
        to: &str,
        messages: &[MessageKey],
    ) -> Result<(), EngineError> {
        let client = self.paired_client(instance_name).await?;
        let chat = parse_jid(&outgoing::chat_id(to))?;
        // One receipt covers one author.
        let mut by_author: HashMap<Option<&str>, Vec<&str>> = HashMap::new();
        for key in messages.iter().filter(|key| !key.from_me) {
            let author = key.participant.as_deref();
            by_author.entry(author).or_default().push(&key.id);
        }
        for (author, ids) in by_author {
            let author = author.map(parse_jid).transpose()?;
            let receipt = client.mark_as_read(&chat, author.as_ref(), &ids);
            receipt.await.map_err(refused)?;
        }
        Ok(())
    }

    async fn set_presence(
        &self,
        instance_name: &str,
        to: &str,
        presence: Presence,
    ) -> Result<(), EngineError> {
        let client = self.paired_client(instance_name).await?;
        let chat = parse_jid(&outgoing::chat_id(to))?;
        let chatstate = client.chatstate();
        match presence {
            Presence::Typing => chatstate.send_composing(&chat).await,
            Presence::Recording => chatstate.send_recording(&chat).await,
            Presence::Paused => chatstate.send_paused(&chat).await,
        }
        .map_err(refused)
    }

    async fn check_numbers(
        &self,
        instance_name: &str,
        numbers: &[String],
    ) -> Result<Vec<NumberCheck>, EngineError> {
        let client = self.paired_client(instance_name).await?;
        let digits: Vec<String> = numbers.iter().map(|raw| outgoing::digits(raw)).collect();
        let jids: Vec<Jid> = digits.iter().map(Jid::pn).collect();
        let found = client.contacts().is_on_whatsapp(&jids).await;
        let found = found.map_err(refused)?;
        let check = |(number, digits): (&String, &String)| {
            let exists = found.iter().any(|row| {
                row.is_registered
                    && [Some(&row.jid), row.pn_jid.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|jid| jid.user == digits.as_str())
            });
            NumberCheck {
                number: number.clone(),
                exists,
                chat_id: exists.then(|| outgoing::chat_id(digits)),
            }
        };
        Ok(numbers.iter().zip(&digits).map(check).collect())
    }

    async fn list_groups(&self, instance_name: &str) -> Result<Vec<Group>, EngineError> {
        let client = self.paired_client(instance_name).await?;
        let groups = client.groups().list_participating().await;
        let groups = groups.map_err(refused)?.into_iter().map(|group| Group {
            id: group.id.to_string(),
            subject: group.subject,
            size: group.participant_count,
        });
        Ok(groups.collect())
    }

    async fn fetch_media(
        &self,
        instance_name: &str,
        request: &MediaRequest,
    ) -> Result<Vec<u8>, EngineError> {
        let client = self.paired_client(instance_name).await?;
        download(&client, request).await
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

#[cfg(test)]
mod tests {
    use super::*;

    fn photo() -> wa::message::ImageMessage {
        let mut image = wa::message::ImageMessage::default();
        image.mimetype = Some("image/jpeg".into());
        image.caption = Some("the receipt".into());
        image.file_length = Some(5);
        image.direct_path = Some("/v/t62/x".into());
        image.media_key = Some(vec![1; 32]);
        image.file_sha256 = Some(vec![2; 32]);
        image.file_enc_sha256 = Some(vec![3; 32]);
        image
    }

    fn read(image: wa::message::ImageMessage) -> (Option<String>, Content) {
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        let sender = "2348010000001@s.whatsapp.net".parse().unwrap();
        (text(&message), content(&message, &sender))
    }

    #[test]
    fn a_photo_keeps_its_caption_and_what_it_takes_to_download_it() {
        let (text, content) = read(photo());
        assert_eq!(text.as_deref(), Some("the receipt"));
        assert_eq!(content.kind.as_deref(), Some("image"));
        let media = content.media.unwrap();
        assert_eq!(media.mimetype.as_deref(), Some("image/jpeg"));
        assert_eq!(media.size, Some(5));

        let file: FileRef = serde_json::from_str(&content.media_ref.unwrap()).unwrap();
        let bytes = |text: &str| STANDARD.decode(text).unwrap();
        let (key, sha, enc) = (
            bytes(&file.key),
            bytes(&file.sha256),
            bytes(&file.enc_sha256),
        );
        assert_eq!((key[0], sha[0], enc[0]), (1, 2, 3));
        DownloadParams::encrypted(&file.path, &key, &sha, &enc, file.size, MediaType::Image)
            .expect("the library accepts what was kept");
    }

    #[test]
    fn nothing_is_kept_to_open_a_view_once_photo() {
        let mut image = photo();
        image.view_once = Some(true);
        let (_, content) = read(image);
        assert!(content.media.unwrap().view_once);
        assert_eq!(content.media_ref, None);
    }

    #[test]
    fn a_message_without_a_file_still_says_what_it_is() {
        let sender = "2348010000001@s.whatsapp.net".parse().unwrap();
        let kind = |message: &wa::Message| content(message, &sender).kind.unwrap();
        assert_eq!(kind(&wa::Message::text("hi".to_string())), "text");
        let mut place = wa::Message::default();
        place.location_message = MessageField::some(wa::message::LocationMessage::default());
        assert_eq!(kind(&place), "location");
        assert_eq!(kind(&wa::Message::default()), "other");
    }
}
