//! Everything an engine can be asked to do to a chat, besides plain text.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::{Chat, EngineError, Message};

/// WhatsApp's own ceiling for most media is 16 MB; documents may be larger,
/// but a request is held in memory, so this is the limit here.
pub const MAX_MEDIA_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    /// Audio shown as a recorded voice note.
    Voice,
    Document,
    Sticker,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Media {
    pub kind: MediaKind,
    pub mimetype: String,
    /// The file itself, base64.
    pub data: String,
    #[serde(default)]
    pub caption: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
}

/// A message already in the chat.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageKey {
    pub id: String,
    #[serde(default)]
    pub from_me: bool,
    /// Who wrote it. Needed in groups for messages that are not ours.
    #[serde(default)]
    pub participant: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Outgoing {
    Text {
        text: String,
    },
    Reply {
        text: String,
        to: MessageKey,
        /// The text being answered, shown above the reply.
        #[serde(default)]
        quoted_text: Option<String>,
    },
    Media(Media),
    Location {
        latitude: f64,
        longitude: f64,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        address: Option<String>,
    },
    Contact {
        name: String,
        phone: String,
    },
    Poll {
        question: String,
        options: Vec<String>,
        /// How many options one person may pick.
        #[serde(default = "one")]
        choices: u32,
    },
    /// An empty emoji removes the reaction.
    Reaction {
        message: MessageKey,
        emoji: String,
    },
    /// Only our own messages, within WhatsApp's 15 minutes.
    Edit {
        message_id: String,
        text: String,
    },
    /// Delete for everyone.
    Delete {
        message: MessageKey,
    },
}

fn one() -> u32 {
    1
}

impl Outgoing {
    /// A short name for the audit log.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Reply { .. } => "reply",
            Self::Media(_) => "media",
            Self::Location { .. } => "location",
            Self::Contact { .. } => "contact",
            Self::Poll { .. } => "poll",
            Self::Reaction { .. } => "reaction",
            Self::Edit { .. } => "edit",
            Self::Delete { .. } => "delete",
        }
    }

    /// False when it only changes a message that is already there.
    pub fn is_new_message(&self) -> bool {
        !matches!(
            self,
            Self::Reaction { .. } | Self::Edit { .. } | Self::Delete { .. }
        )
    }

    /// How a new message reads in a message list. `None` when it changes an
    /// existing message instead.
    pub(crate) fn preview(&self) -> Option<String> {
        Some(match self {
            Self::Text { text } | Self::Reply { text, .. } => text.clone(),
            Self::Media(media) => media
                .caption
                .clone()
                .or_else(|| media.file_name.clone())
                .unwrap_or_else(|| "[media]".into()),
            Self::Location { name, .. } => name.clone().unwrap_or_else(|| "[location]".into()),
            Self::Contact { name, .. } => name.clone(),
            Self::Poll { question, .. } => question.clone(),
            Self::Reaction { .. } | Self::Edit { .. } | Self::Delete { .. } => return None,
        })
    }

    /// Refuse what WhatsApp would refuse, before it reaches any engine.
    pub fn validate(&self) -> Result<(), EngineError> {
        let filled = |value: &str, what: &str| {
            if value.trim().is_empty() {
                return Err(EngineError::Invalid(format!("{what} is required")));
            }
            Ok(())
        };
        match self {
            Self::Text { text } => filled(text, "text"),
            Self::Reply { text, to, .. } => {
                filled(text, "text")?;
                filled(&to.id, "to.id")
            }
            Self::Media(media) => {
                filled(&media.mimetype, "mimetype")?;
                media.bytes().map(|_| ())
            }
            Self::Location {
                latitude,
                longitude,
                ..
            } => {
                if latitude.abs() <= 90.0 && longitude.abs() <= 180.0 {
                    return Ok(());
                }
                Err(EngineError::Invalid(
                    "latitude or longitude out of range".into(),
                ))
            }
            Self::Contact { name, phone } => {
                filled(name, "name")?;
                filled(&digits(phone), "phone")
            }
            Self::Poll {
                question,
                options,
                choices,
            } => {
                filled(question, "question")?;
                let mut unique: Vec<&str> = options.iter().map(|option| option.trim()).collect();
                unique.sort_unstable();
                unique.dedup();
                let fine = (2..=12).contains(&options.len())
                    && unique.len() == options.len()
                    && !unique.contains(&"")
                    && (1..=options.len()).contains(&(*choices as usize));
                if fine {
                    return Ok(());
                }
                Err(EngineError::Invalid(
                    "a poll needs 2 to 12 different options, and choices between 1 and that number"
                        .into(),
                ))
            }
            Self::Reaction { message, .. } | Self::Delete { message } => {
                filled(&message.id, "message.id")
            }
            Self::Edit { message_id, text } => {
                filled(message_id, "message_id")?;
                filled(text, "text")
            }
        }
    }
}

impl Media {
    pub fn bytes(&self) -> Result<Vec<u8>, EngineError> {
        if self.data.len() / 4 * 3 > MAX_MEDIA_BYTES + 2 {
            return Err(EngineError::Invalid("media is larger than 16 MB".into()));
        }
        let bytes = STANDARD
            .decode(self.data.trim())
            .map_err(|_| EngineError::Invalid("media data must be base64".into()))?;
        if bytes.is_empty() {
            return Err(EngineError::Invalid("media data is required".into()));
        }
        Ok(bytes)
    }
}

pub(crate) fn digits(phone: &str) -> String {
    phone.chars().filter(char::is_ascii_digit).collect()
}

#[cfg_attr(not(feature = "native-whatsapp-rust"), allow(dead_code))]
pub(crate) fn vcard(name: &str, phone: &str) -> String {
    // A line break would let a name add fields of its own.
    let name = name.replace(['\r', '\n'], " ");
    let phone = digits(phone);
    format!(
        "BEGIN:VCARD\nVERSION:3.0\nFN:{name}\nTEL;type=CELL;type=VOICE;waid={phone}:+{phone}\nEND:VCARD"
    )
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Presence {
    Typing,
    Recording,
    Paused,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NumberCheck {
    pub number: String,
    pub exists: bool,
    pub chat_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub id: String,
    pub subject: Option<String>,
    pub size: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Performed {
    pub id: String,
    pub chat_id: String,
}

/// What WhatsApp would do with an action, on plain collections. Shared by the
/// engines that have no WhatsApp behind them.
pub(crate) fn apply(
    messages: &mut HashMap<String, Vec<Message>>,
    chats: &mut Vec<Chat>,
    id: String,
    to: &str,
    action: &Outgoing,
) -> Result<Performed, EngineError> {
    action.validate()?;
    let chat_id = recipient(to)?;
    let known = messages.entry(chat_id.clone()).or_default();
    let find = |known: &[Message], id: &str| {
        let at = known.iter().position(|message| message.id == id);
        at.ok_or_else(|| EngineError::Invalid("no such message in this chat".into()))
    };
    match action {
        Outgoing::Edit { message_id, text } => {
            let at = find(known, message_id)?;
            if !known[at].from_me {
                return Err(EngineError::Invalid(
                    "only our own messages can be edited".into(),
                ));
            }
            known[at].text = Some(text.clone());
        }
        Outgoing::Delete { message } => {
            let at = find(known, &message.id)?;
            known.remove(at);
        }
        Outgoing::Reaction { message, .. } => {
            find(known, &message.id)?;
        }
        _ => {
            known.push(Message {
                id: id.clone(),
                chat_id: chat_id.clone(),
                from_me: true,
                text: action.preview(),
                timestamp: Some(0),
            });
            if !chats.iter().any(|chat| chat.remote_jid == chat_id) {
                chats.push(Chat {
                    remote_jid: chat_id.clone(),
                    name: None,
                    unread_count: Some(0),
                });
            }
        }
    }
    Ok(Performed { id, chat_id })
}

/// The answer of an engine without WhatsApp: a number exists when it looks
/// like one.
pub(crate) fn plausible_numbers(numbers: &[String]) -> Vec<NumberCheck> {
    let check = |number: &String| {
        let digits = digits(number);
        let exists = (8..=15).contains(&digits.len());
        NumberCheck {
            number: number.clone(),
            exists,
            chat_id: exists.then(|| chat_id(&digits)),
        }
    };
    numbers.iter().map(check).collect()
}

/// The chat to send to, refused when it names nobody.
pub(crate) fn recipient(to: &str) -> Result<String, EngineError> {
    if to.trim().starts_with('@') || !to.contains('@') && digits(to).is_empty() {
        return Err(EngineError::Invalid(
            "to must be a phone number or a chat id".into(),
        ));
    }
    Ok(chat_id(to))
}

/// The chat for a phone number, however it is written. Other ids are kept.
pub(crate) fn chat_id(to: &str) -> String {
    if to.contains('@') {
        to.trim().to_string()
    } else {
        format!("{}@s.whatsapp.net", digits(to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_whatsapp_would_refuse() {
        let bad = [
            r#"{"type":"text","text":" "}"#,
            r#"{"type":"media","kind":"image","mimetype":"image/png","data":"not base64!"}"#,
            r#"{"type":"media","kind":"image","mimetype":"image/png","data":""}"#,
            r#"{"type":"location","latitude":91,"longitude":0}"#,
            r#"{"type":"contact","name":"Ada","phone":"none"}"#,
            r#"{"type":"poll","question":"?","options":["a"]}"#,
            r#"{"type":"poll","question":"?","options":["a","a"]}"#,
            r#"{"type":"poll","question":"?","options":["a","b"],"choices":3}"#,
            r#"{"type":"reaction","message":{"id":""},"emoji":"x"}"#,
        ];
        for raw in bad {
            let action: Outgoing = serde_json::from_str(raw).unwrap();
            assert!(action.validate().is_err(), "{raw}");
        }
        let too_big = Media {
            kind: MediaKind::Document,
            mimetype: "application/pdf".into(),
            data: "A".repeat(MAX_MEDIA_BYTES / 3 * 4 + 8),
            caption: None,
            file_name: None,
        };
        assert!(too_big.bytes().is_err());
    }

    #[test]
    fn a_contact_name_cannot_add_vcard_fields() {
        let card = vcard("Ada\nTEL:+1", "+234 801");
        assert_eq!(
            card.lines().filter(|line| line.starts_with("TEL")).count(),
            1
        );
        assert!(card.contains("waid=234801:+234801"));
    }
}
