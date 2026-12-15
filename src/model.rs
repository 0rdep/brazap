use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    #[serde(default)]
    pub has_session: bool,
    #[serde(default)]
    pub initial_sync: bool,
    #[serde(default)]
    pub syncing: bool,
    /// The offline backlog WhatsApp announced for this connection, while it is
    /// still being delivered.
    #[serde(default)]
    pub sync_offline: Option<OfflineBacklog>,
    /// A background history sync is arriving.
    #[serde(default)]
    pub sync_history: bool,
    /// Server-reported history progress (0–100), when WhatsApp provides it.
    #[serde(default)]
    pub sync_progress: Option<u32>,
    /// A real catch-up signal was observed for this connection. Service-internal:
    /// it decides whether a finished waiter may claim success.
    #[serde(default, skip_serializing)]
    pub sync_seen: bool,
    /// The startup waiter for this connection is still deciding its outcome.
    /// Service-internal, so the UI cannot mistake a timeout for a success.
    #[serde(default, skip_serializing)]
    pub sync_waiting: bool,
    /// This connection saw a catch-up failure (for example a history chunk that
    /// could not be archived). Service-internal and suppresses the success token.
    #[serde(default, skip_serializing)]
    pub sync_failed: bool,
    /// Increments only when a real catch-up completed successfully. The UI
    /// shows its confirmation when this changes.
    #[serde(default)]
    pub sync_completed: u64,
    pub phase: Phase,
    pub qr: Option<String>,
    pub qr_expires_at: Option<i64>,
    pub pairing_code: Option<String>,
    pub code_expires_at: Option<i64>,
    pub pair_retry_at: Option<i64>,
    pub notice: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OfflineBacklog {
    /// What WhatsApp announced for the whole backlog; it is authoritative.
    pub total: u32,
    pub messages: u32,
    /// App-state changes such as chat and group metadata.
    pub app_data: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Starting,
    Pairing,
    Connected,
    Reconnecting,
    LoggedOut,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, diesel::QueryableByName)]
pub struct Chat {
    #[serde(default)]
    #[diesel(sql_type=diesel::sql_types::Text, deserialize_as=String)]
    pub aliases: ChatAliases,
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub jid: String,
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub name: String,
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub preview: String,
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    pub updated_at: i64,
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    pub unread: i64,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub phone: String,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    pub photo_version: i64,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub preview_kind: String,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub preview_status: String,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pub preview_from_me: bool,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pub muted: bool,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pub pinned: bool,
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pub archived: bool,
    /// For a community's group: the community's address, else empty.
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub community: String,
    /// The community's name, when known.
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Text)]
    pub community_name: String,
    /// A community's announcement group, shown as "Announcements" like on phones.
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pub announcement: bool,
    /// A community itself: it holds groups, not messages.
    #[serde(default)]
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pub is_community: bool,
}

/// The kinds of conversation, each listed and searched on its own screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    /// Every conversation together, each kind listed as it is on its own screen.
    #[default]
    All,
    /// Private chats with people and businesses.
    Chats,
    Groups,
    /// A community's groups, including its announcement group.
    Communities,
    Channels,
    /// Broadcast lists sent from this account.
    Lists,
}
impl ChatKind {
    /// By address alone; a community's groups are only known from the chat. Never
    /// [`Self::All`].
    pub fn of_jid(jid: &str) -> Self {
        if jid.ends_with("@g.us") {
            Self::Groups
        } else if jid.ends_with("@newsletter") {
            Self::Channels
        } else if jid.ends_with("@broadcast") {
            Self::Lists
        } else {
            Self::Chats
        }
    }
    pub fn of(chat: &Chat) -> Self {
        match Self::of_jid(&chat.jid) {
            Self::Groups if !chat.community.is_empty() => Self::Communities,
            kind => kind,
        }
    }
    /// A community itself holds groups, not messages, and lists nowhere.
    pub fn includes(self, chat: &Chat) -> bool {
        !chat.is_community
            && chat.jid != crate::stories::CHAT
            && (self == Self::All || Self::of(chat) == self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChatAliases(pub Vec<String>);
impl From<String> for ChatAliases {
    fn from(value: String) -> Self {
        Self(serde_json::from_str(&value).unwrap_or_default())
    }
}
impl std::ops::Deref for ChatAliases {
    type Target = [String];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Chat {
    pub fn matches_jid(&self, jid: &str) -> bool {
        self.jid == jid || self.aliases.iter().any(|a| a == jid)
    }

    pub(crate) fn list_order(&self, other: &Self) -> std::cmp::Ordering {
        other
            .pinned
            .cmp(&self.pinned)
            .then_with(|| other.updated_at.cmp(&self.updated_at))
            .then_with(|| self.jid.cmp(&other.jid))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub peer: String,
    pub name: String,
    pub timestamp: Option<i64>,
    pub from_me: Option<bool>,
    pub video: bool,
    pub duration: Option<i64>,
    pub outcome: String,
    #[serde(default)]
    pub photo_version: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub link_preview: Option<LinkPreview>,
    #[serde(default)]
    pub background_argb: Option<u32>,
    #[serde(default)]
    pub deleted_at: Option<i64>,
    pub id: String,
    pub chat: String,
    pub sender: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub sender_phone: String,
    #[serde(default)]
    pub sender_photo_version: i64,
    pub from_me: bool,
    pub timestamp: i64,
    pub text: String,
    pub kind: String,
    pub file_name: Option<String>,
    pub mime: Option<String>,
    pub status: String,
    pub has_media: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub footer: String,
    #[serde(default)]
    pub actions: Vec<MessageAction>,
    #[serde(default)]
    pub quote: Option<Quote>,
    #[serde(default)]
    pub forwarded: bool,
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction_update: Option<ReactionUpdate>,
    #[serde(default)]
    pub duration_seconds: Option<u32>,
    /// For a photo or video sent in an album: the album's message ID. The album
    /// itself is a message of kind "album" that is not shown on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// Tags everyone in the group (`@all`, shown in the app's language).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mentions_everyone: bool,
    /// A sticker that plays a sound when opened.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sticker_sound: bool,
    #[serde(default)]
    pub waveform: Vec<u8>,
    /// People tagged with `@number` in the text. Only `jid` is stored; the
    /// display fields are filled from current contacts when a message is loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Mention>,
    /// A video WhatsApp plays as a looping, silent GIF.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gif: bool,
    /// The sticker's file hash, which identifies it in My stickers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker_hash: Option<String>,
    /// Local speech-to-text of a voice message, filled when messages are read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<crate::transcription::Transcript>,
    /// The sender edited the text or caption; `text` is the latest version.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// When the latest edit was made (Unix seconds), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<i64>,
    /// The edit a MESSAGE_EDIT protocol message carries for another message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_update: Option<EditUpdate>,
    /// For `kind == "view_once"`: the hidden media, `image`, `video` or `audio`, or
    /// empty when WhatsApp only delivered a placeholder. Its bytes are never kept or shown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub view_once: String,
    /// For `kind == "contact"`: the shared contact cards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<SharedContact>,
}

/// A contact shared in a message, from its vCard.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedContact {
    pub name: String,
    /// The WhatsApp Business name, for a business account.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub business: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phones: Vec<SharedPhone>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedPhone {
    /// The number as the vCard writes it.
    pub number: String,
    /// Its WhatsApp account (digits) when it has one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub waid: String,
}

/// New text for an earlier message. Only its author can edit it, so the
/// target's sender is the edit's own sender.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EditUpdate {
    pub target_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Mention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_preview: Option<LinkPreview>,
    /// The editor's clock when editing (milliseconds), which orders edits
    /// made within the same second.
    #[serde(default)]
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mention {
    pub jid: String,
    /// Contact name or phone number; empty when the person cannot be identified.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub phone: String,
    /// The connected WhatsApp account itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub me: bool,
}

/// A group member who can be mentioned.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Member {
    /// The address the group uses for this person.
    pub jid: String,
    /// Contact name; empty when unknown.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub phone: String,
}

impl Mention {
    /// The `@…` text WhatsApp puts in the message body for this person.
    pub fn token(&self) -> String {
        format!(
            "@{}",
            self.jid.split(['@', ':']).next().unwrap_or(&self.jid)
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LinkPreview {
    pub url: String,
    pub title: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusUpdate {
    pub message: Message,
    pub viewed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    #[serde(default)]
    pub chat: Option<String>,
    pub id: String,
    pub sender: String,
    pub text: String,
    /// People tagged in the quoted text, found when the message is loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Mention>,
    /// What the quoted message is ("image", "video", "sticker", "audio", "file"),
    /// empty for text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
}

impl Quote {
    /// The fixed wording a quoted message without text shows ("Photo"…).
    pub fn fallback(&self) -> &'static str {
        match self.kind.as_str() {
            "image" => "Photo",
            "video" => "Video",
            "sticker" => "Sticker",
            "audio" => "Voice message",
            "file" => "Document",
            _ => "Message",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reaction {
    pub sender: String,
    pub emoji: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReactionUpdate {
    pub target_sender: String,
    pub target_id: String,
    pub emoji: String,
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ForwardResult {
    pub destination: String,
    pub sent: Vec<MessageCursor>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageAction {
    pub label: String,
    /// The URL, phone number or code the button carries.
    pub target: Option<String>,
    /// `url`, `call`, `copy`, `reply`, `voice_call` or `unsupported`; empty in data stored before
    /// buttons were interactive (those fall back to opening `target` when it is a web address).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// Which protocol button a `reply` answers: `native`, `template` or `buttons`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub flow: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub index: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageCursor {
    pub timestamp: i64,
    pub id: String,
    pub sender: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceUpload {
    pub chat: String,
    pub path: String,
    pub duration_seconds: u32,
    #[serde(default)]
    pub waveform: Vec<u8>,
    #[serde(default)]
    pub reply_to: Option<MessageCursor>,
    /// Send as a view-once voice message.
    #[serde(default)]
    pub view_once: bool,
}

/// One photo or video of an album to send, with its own caption.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlbumItem {
    pub path: String,
    pub kind: String,
    #[serde(default)]
    pub caption: String,
    /// Members tagged in the caption (`@<number>` in the text), and whether it tags everyone.
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub mention_everyone: bool,
}

impl Message {
    pub fn is_call(&self) -> bool {
        matches!(self.kind.as_str(), "call" | "voice_call" | "video_call")
    }
    pub fn cursor(&self) -> MessageCursor {
        MessageCursor {
            timestamp: self.timestamp,
            id: self.id.clone(),
            sender: self.sender.clone(),
        }
    }
    pub fn attachment(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "image" | "video" | "audio" | "file" | "sticker"
        )
    }
    pub fn video_attachment(&self) -> bool {
        self.kind == "video"
            || (self.kind == "file"
                && (self
                    .mime
                    .as_deref()
                    .is_some_and(|mime| mime.starts_with("video/"))
                    || self.file_name.as_deref().is_some_and(|name| {
                        mime_guess::from_path(name)
                            .first()
                            .is_some_and(|mime| mime.type_() == "video")
                    })))
    }
    /// Whether the message can be forwarded: never view-once media.
    pub fn forwardable(&self) -> bool {
        self.actionable() && self.kind != "view_once"
    }
    pub fn visible(&self) -> bool {
        self.kind != "protocol" && self.kind != "album"
    }
    /// Show an edit's text in place of the original body or caption.
    pub fn apply_edit(&mut self, edit: &EditUpdate, edited_at: Option<i64>) {
        self.text = edit.text.clone();
        self.mentions = edit.mentions.clone();
        self.link_preview = edit.link_preview.clone();
        self.edited = true;
        self.edited_at = edited_at;
    }
    /// Why this message cannot be edited now, following WhatsApp's rules: only
    /// your own sent text messages and media captions, within 15 minutes.
    pub fn edit_blocker(&self, now: i64) -> Option<&'static str> {
        use whatsapp_rust::wacore_binary::JidExt;
        if !self.from_me {
            return Some("You can only edit messages you sent");
        }
        if self.deleted_at.is_some() {
            return Some("Deleted messages cannot be edited");
        }
        let chat = self.chat.parse::<whatsapp_rust::Jid>().ok();
        if chat.as_ref().is_none_or(|jid| {
            jid.is_status_broadcast() || jid.is_broadcast_list() || jid.is_newsletter()
        }) {
            return Some("Messages in this chat cannot be edited");
        }
        let captioned = matches!(self.kind.as_str(), "image" | "video" | "file")
            && !self.text.trim().is_empty();
        if !(self.kind == "text" || captioned) || !self.actions.is_empty() {
            return Some("Only text messages and captions can be edited");
        }
        if !crate::outbox::confirmed(&self.status) {
            return Some("Wait until the message is sent before editing it");
        }
        if now.saturating_sub(self.timestamp) >= crate::edits::SEND_WINDOW_SECS {
            return Some("Messages can only be edited within 15 minutes of sending");
        }
        None
    }
    pub fn actionable(&self) -> bool {
        !matches!(
            self.kind.as_str(),
            "protocol"
                | "album"
                | "placeholder"
                | "pin"
                | "unsupported"
                | "call"
                | "voice_call"
                | "video_call"
        )
    }
    pub fn preview(&self) -> String {
        self.preview_with(&|text| text.to_owned())
    }
    /// The preview with its fixed wording ("Photo", "Sticker"…) passed through
    /// `translate`; what people wrote stays as it is.
    pub fn preview_with(&self, translate: &dyn Fn(&str) -> String) -> String {
        if self.kind == "placeholder" || self.kind == "pin" {
            return translate(&self.text);
        }
        let name = self
            .file_name
            .as_deref()
            .filter(|name| !name.trim().is_empty());
        let fallback = match self.kind.as_str() {
            "image" => "Photo",
            "video" => "Video",
            "audio" => "Voice message",
            "file" => "Document",
            "sticker" => "Sticker",
            "placeholder" => "Message unavailable",
            "view_once" => match self.view_once.as_str() {
                "image" => "View once photo",
                "video" => "View once video",
                "audio" => "View once voice message",
                _ => "View once message",
            },
            "template" => "Business message",
            "contact" => "Contact",
            "location" => "Location",
            _ => "Message",
        };
        let body = if let Some(name) = name {
            if self.text.trim().is_empty() {
                name.to_owned()
            } else {
                format!("{name} · {}", self.text)
            }
        } else if !self.text.trim().is_empty() {
            if self.mentions_everyone {
                // `@all` tags everyone; it reads in the app's language.
                self.text
                    .replace("@all", &format!("@{}", translate("everyone_tag")))
            } else {
                self.text.clone()
            }
        } else if !self.title.is_empty() {
            self.title.clone()
        } else {
            translate(fallback)
        };
        body.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(240)
            .collect()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    pub has_older: bool,
    #[serde(default)]
    pub has_newer: bool,
    #[serde(default)]
    pub notice: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub chat: Chat,
    pub message: Message,
    pub excerpt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchResults {
    pub chats: Vec<Chat>,
    pub messages: Vec<SearchHit>,
    #[serde(default)]
    pub next: Option<MessageCursor>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub(crate) device_requests: Vec<crate::ipc::devices::Request>,
    #[serde(skip)]
    pub offline: bool,
    #[serde(default)]
    pub delivery_scope: Option<String>,
    #[serde(default)]
    pub statuses: Vec<StatusUpdate>,
    #[serde(default)]
    pub updates: crate::updates::UpdateState,
    #[serde(default)]
    pub settings: crate::settings::Settings,
    pub connection: Connection,
    pub chats: Vec<Chat>,
    pub messages: Vec<Message>,
    pub selected_chat: Option<String>,
    /// Revisions are process-local; an SSH desktop can outlive the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_instance: Option<String>,
    pub revision: u64,
    #[serde(default)]
    pub calls: Vec<Call>,
    #[serde(default)]
    pub live_call: Option<crate::calling::LiveCall>,
    #[serde(default)]
    pub current_chat: Option<Chat>,
    /// The region of the account's own number (such as `BR`), for numbers typed without a
    /// country code.
    #[serde(default)]
    pub region: Option<String>,
    /// File hashes of the stickers in My stickers.
    #[serde(default)]
    pub favorite_stickers: Vec<String>,
    /// The voice transcription engine: model download and availability.
    #[serde(default)]
    pub transcription: crate::transcription::Engine,
    /// The selected private chat's presence, once WhatsApp has reported it.
    #[serde(default)]
    pub presence: Option<ChatPresence>,
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MediaPage {
    pub items: Vec<Message>,
    pub next: Option<MessageCursor>,
}

/// What a private chat's contact is doing, as WhatsApp shows under their name: online, when
/// they were last seen (when they share it) and whether they are typing or recording.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatPresence {
    pub chat: String,
    pub online: bool,
    /// Unix seconds; absent while online or when they hide it.
    #[serde(default)]
    pub last_seen: Option<i64>,
    /// "typing", "recording" or empty.
    #[serde(default)]
    pub activity: String,
}

/// A WhatsApp Business account's public profile and the start of its catalog.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusinessProfile {
    pub description: String,
    pub categories: Vec<String>,
    pub address: String,
    pub email: String,
    pub websites: Vec<String>,
    /// The IANA time zone its hours are in, such as `America/Sao_Paulo`.
    pub timezone: String,
    /// Opening hours, one entry per day and range; days without one are closed.
    pub hours: Vec<BusinessHours>,
    pub products: Vec<BusinessProduct>,
    /// Its catalog has more products than `products`.
    pub more_products: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusinessHours {
    /// 0 is Sunday.
    pub day: u8,
    /// "open_24h", "specific_hours", "appointment_only" or another WhatsApp value.
    pub mode: String,
    /// Minutes past midnight, for "specific_hours".
    pub open: Option<u32>,
    pub close: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusinessProduct {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Thousandths of the currency's unit.
    pub price_1000: Option<i64>,
    pub currency: String,
    pub url: String,
    /// The catalog's thumbnail address. The desktop asks the service for it by product id.
    pub image: String,
}
