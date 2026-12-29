//! What an incoming message is, and how to get its file.

use serde::{Deserialize, Serialize};

/// The part of a message that is not text. The file itself is not stored; it
/// is fetched when somebody asks for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    /// `text`, a file (`image`, `video`, `audio`, `voice`, `document`,
    /// `sticker`), `location`, `contact`, `poll`, `reaction` or `other`.
    pub kind: Option<String>,
    pub media: Option<MediaInfo>,
    /// What the engine needs to fetch the file. Only that engine reads it.
    pub media_ref: Option<String>,
}

/// As the sender described it. None of it has been checked.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaInfo {
    pub mimetype: Option<String>,
    pub size: Option<u64>,
    pub file_name: Option<String>,
    /// Opens once on the phone, so it is never fetched here.
    #[serde(default)]
    pub view_once: bool,
}

impl MediaInfo {
    pub fn new(
        mimetype: Option<String>,
        size: Option<u64>,
        file_name: Option<String>,
        view_once: bool,
    ) -> Self {
        let short = |text: String| text.chars().take(200).collect();
        Self {
            mimetype: mimetype.map(short),
            size,
            file_name: file_name.map(short),
            view_once,
        }
    }
}

/// A stored message whose file is wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRequest {
    pub message_id: String,
    pub chat_id: String,
    pub from_me: bool,
    pub kind: String,
    pub media_ref: Option<String>,
}
