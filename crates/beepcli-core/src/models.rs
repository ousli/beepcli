//! Response models. Unknown fields are kept in `extra` so JSON output stays lossless
//! even when Beeper Desktop adds fields.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `GET /v1/info`: server discovery, available without a token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Info {
    pub app: AppInfo,
    pub platform: PlatformInfo,
    pub server: ServerInfo,
    #[serde(default)]
    pub endpoints: Endpoints,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub bundle_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformInfo {
    pub os: String,
    pub arch: String,
    #[serde(default)]
    pub release: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub status: String,
    pub base_url: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub remote_access: bool,
    #[serde(default)]
    pub mcp_enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Endpoints {
    #[serde(default)]
    pub oauth: Option<Value>,
    #[serde(default)]
    pub spec: Option<String>,
    #[serde(default)]
    pub mcp: Option<String>,
    #[serde(default)]
    pub ws_events: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `GET /oauth/userinfo`: metadata about the token in use.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenInfo {
    pub sub: String,
    pub scope: String,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub aud: Option<String>,
    #[serde(default)]
    pub exp: Option<f64>,
    #[serde(default)]
    pub iat: Option<f64>,
    #[serde(default)]
    pub token_use: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl TokenInfo {
    pub fn scopes(&self) -> impl Iterator<Item = &str> {
        self.scope.split_whitespace()
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes().any(|s| s == scope)
    }
}

/// A chat account connected in Beeper (WhatsApp, Telegram, iMessage…).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    #[serde(rename = "accountID")]
    pub account_id: String,
    #[serde(rename = "loginID", default, skip_serializing_if = "Option::is_none")]
    pub login_id: Option<String>,
    pub bridge: AccountBridge,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    pub user: User,
    pub status: String,
    #[serde(rename = "statusText", default, skip_serializing_if = "Option::is_none")]
    pub status_text: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Account {
    pub fn is_connected(&self) -> bool {
        self.status == "connected"
    }

    /// Human-friendly network name, falling back to the bridge type.
    pub fn network_name(&self) -> &str {
        self.network.as_deref().unwrap_or(&self.bridge.kind)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountBridge {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_name: Option<String>,
    #[serde(rename = "imgURL", default, skip_serializing_if = "Option::is_none")]
    pub img_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_self: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl User {
    /// Best human-readable name: full name, username, phone, email, then ID.
    pub fn display_name(&self) -> &str {
        [&self.full_name, &self.username, &self.phone_number, &self.email]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .find(|s| !s.is_empty())
            .unwrap_or(&self.id)
    }
}

/// Items with a stable ID, used to drop duplicates across pages.
pub trait HasId {
    fn id(&self) -> &str;
}

impl HasId for Chat {
    fn id(&self) -> &str {
        &self.id
    }
}

impl HasId for Message {
    fn id(&self) -> &str {
        &self.id
    }
}

/// One page of a cursor-paginated list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub oldest_cursor: Option<String>,
    #[serde(default)]
    pub newest_cursor: Option<String>,
}

/// `GET /v1/messages/search`: messages plus the chats they belong to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageSearchPage {
    #[serde(flatten)]
    pub page: Page<Message>,
    #[serde(default)]
    pub chats: std::collections::HashMap<String, Chat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    #[serde(rename = "localChatID", default, skip_serializing_if = "Option::is_none")]
    pub local_chat_id: Option<String>,
    #[serde(rename = "accountID")]
    pub account_id: String,
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub title: String,
    /// `single` or `group`.
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub participants: Participants,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity: Option<String>,
    #[serde(default)]
    pub unread_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread_mentions_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_muted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_low_priority: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_marked_unread: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<Label>>,
    /// Kept as `null` in JSON output when there is none, as Beeper returns it.
    #[serde(default)]
    pub reminder: Option<Reminder>,
    /// Last message, only returned by `GET /v1/chats`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Box<Message>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Chat {
    /// Short ID for display and command arguments: the local chat ID when available.
    pub fn short_id(&self) -> &str {
        self.local_chat_id.as_deref().unwrap_or(&self.id)
    }

    pub fn is_group(&self) -> bool {
        self.kind == "group"
    }

    /// In the primary inbox: neither archived nor low priority.
    pub fn is_primary(&self) -> bool {
        self.is_archived != Some(true) && self.is_low_priority != Some(true)
    }

    /// Time of the chat's reminder, if one is set.
    pub fn remind_at(&self) -> Option<&str> {
        self.reminder.as_ref().and_then(|r| r.remind_at.as_deref())
    }

    pub fn has_unread(&self) -> bool {
        self.unread_count > 0 || self.is_marked_unread == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    /// RFC 3339 time when the reminder triggers. Beeper sometimes returns an empty `{}` reminder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_at: Option<String>,
    /// Cancelled if someone writes in the chat before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismiss_on_incoming_message: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Participants {
    #[serde(default)]
    pub items: Vec<User>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Label {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    #[serde(rename = "chatID")]
    pub chat_id: String,
    #[serde(rename = "accountID")]
    pub account_id: String,
    #[serde(rename = "senderID")]
    pub sender_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    pub timestamp: String,
    pub sort_key: String,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_sender: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_deleted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_unread: Option<bool>,
    #[serde(rename = "linkedMessageID", default, skip_serializing_if = "Option::is_none")]
    pub linked_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Message {
    pub fn is_from_me(&self) -> bool {
        self.is_sender == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    /// `img`, `video`, `audio` or `unknown`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Usually the `mxc://` URL of the file, for [`crate::Client::download_asset`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Where to fetch the file: a `file://` URL once Beeper Desktop has it locally, otherwise an
    /// `mxc://` or `localmxc://` URL (or a public URL).
    #[serde(rename = "srcURL", default, skip_serializing_if = "Option::is_none")]
    pub src_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_size: Option<f64>,
    /// Seconds, for audio and video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixel dimensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<MediaSize>,
    /// Poster frame of a video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster_img: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_sticker: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_gif: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_voice_note: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Attachment {
    /// URL to give Beeper Desktop to download or serve the file: `srcURL`, else `id`.
    pub fn source(&self) -> Option<&str> {
        self.src_url.as_deref().or(self.id.as_deref()).filter(|u| !u.is_empty())
    }

    pub fn is_image(&self) -> bool {
        self.kind == "img" || self.is_sticker == Some(true) || self.is_gif == Some(true)
    }

    pub fn is_audio(&self) -> bool {
        self.kind == "audio" || self.is_voice_note == Some(true)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MediaSize {
    pub width: f64,
    pub height: f64,
}

/// Response of `POST /v1/assets/download`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DownloadedAsset {
    #[serde(rename = "srcURL", default)]
    pub src_url: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reaction {
    pub id: String,
    #[serde(rename = "reactionKey")]
    pub reaction_key: String,
    #[serde(rename = "participantID")]
    pub participant_id: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `GET /v1/search`: top chats, groups and messages for a query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedSearch {
    pub results: UnifiedSearchResults,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedSearchResults {
    #[serde(default)]
    pub chats: Vec<Chat>,
    #[serde(default)]
    pub in_groups: Vec<Chat>,
    pub messages: MessageSearchPage,
}

/// Body of `POST /v1/chats/{chatID}/messages`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SendMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(rename = "replyToMessageID", skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment: Option<AttachmentInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachmentInput {
    #[serde(rename = "uploadID")]
    pub upload_id: String,
}

/// Response of `POST /v1/chats/{chatID}/messages`: the message is still being sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SentMessage {
    /// Chat the message was sent to (a member chat when sending to a merged chat).
    #[serde(rename = "chatID")]
    pub chat_id: String,
    /// Resolves to the final message with [`crate::Client::message`].
    #[serde(rename = "pendingMessageID")]
    pub pending_message_id: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Response of `POST /v1/assets/upload`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Upload {
    #[serde(rename = "uploadID", default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
