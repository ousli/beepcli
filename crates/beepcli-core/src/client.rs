use std::time::Duration;

use reqwest::{Method, RequestBuilder, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use url::Url;

use crate::error::{Error, ErrorBody, Result};
use crate::models::{
    Account, Chat, DownloadedAsset, HasId, Info, Label, Message, MessageSearchPage, Page, SendMessage, SentMessage,
    TokenInfo, UnifiedSearch, Upload,
};

pub const DEFAULT_BASE_URL: &str = "http://localhost:23373";

/// Query string pairs. Arrays are encoded by repeating the key, as the official SDKs do.
pub type Query = Vec<(&'static str, String)>;

/// Pagination direction: `Before` fetches older items, `After` newer ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Before,
    After,
}

impl Direction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Cursor {
    pub cursor: Option<String>,
    pub direction: Option<Direction>,
}

impl Cursor {
    pub fn before(cursor: impl Into<String>) -> Self {
        Self {
            cursor: Some(cursor.into()),
            direction: Some(Direction::Before),
        }
    }

    fn push(&self, q: &mut Query) {
        push_opt(q, "cursor", self.cursor.as_ref());
        if let Some(direction) = self.direction {
            q.push(("direction", direction.as_str().to_owned()));
        }
    }
}

/// Filters for `GET /v1/chats/search`. Every field is optional.
#[derive(Debug, Clone, Default)]
pub struct ChatSearch {
    pub query: Option<String>,
    /// `primary`, `low-priority` or `archive`.
    pub inbox: Option<String>,
    pub label_id: Option<String>,
    pub unread_only: bool,
    /// `single`, `group` or `any`.
    pub kind: Option<String>,
    /// `titles` or `participants`.
    pub scope: Option<String>,
    pub account_ids: Vec<String>,
    pub include_muted: Option<bool>,
    pub last_activity_after: Option<String>,
    pub last_activity_before: Option<String>,
    pub limit: Option<u32>,
}

impl ChatSearch {
    fn query(&self, cursor: &Cursor) -> Query {
        let mut q = Query::new();
        push_opt(&mut q, "query", self.query.as_ref());
        push_opt(&mut q, "inbox", self.inbox.as_ref());
        push_opt(&mut q, "labelID", self.label_id.as_ref());
        if self.unread_only {
            q.push(("unreadOnly", "true".into()));
        }
        push_opt(&mut q, "type", self.kind.as_ref());
        push_opt(&mut q, "scope", self.scope.as_ref());
        push_all(&mut q, "accountIDs", &self.account_ids);
        push_opt(&mut q, "includeMuted", self.include_muted.as_ref());
        push_opt(&mut q, "lastActivityAfter", self.last_activity_after.as_ref());
        push_opt(&mut q, "lastActivityBefore", self.last_activity_before.as_ref());
        push_opt(&mut q, "limit", self.limit.as_ref());
        cursor.push(&mut q);
        q
    }
}

/// Filters for `GET /v1/messages/search`. Every field is optional.
#[derive(Debug, Clone, Default)]
pub struct MessageSearch {
    pub query: Option<String>,
    pub chat_ids: Vec<String>,
    pub account_ids: Vec<String>,
    /// `group` or `single`.
    pub chat_type: Option<String>,
    /// `any`, `video`, `image`, `link` or `file`.
    pub media_types: Vec<String>,
    /// `me`, `others` or a user ID.
    pub sender: Option<String>,
    pub date_after: Option<String>,
    pub date_before: Option<String>,
    pub exclude_low_priority: Option<bool>,
    pub include_muted: Option<bool>,
    /// Page size, at most 20.
    pub limit: Option<u32>,
}

impl MessageSearch {
    fn query(&self, cursor: &Cursor) -> Query {
        let mut q = Query::new();
        push_opt(&mut q, "query", self.query.as_ref());
        push_all(&mut q, "chatIDs", &self.chat_ids);
        push_all(&mut q, "accountIDs", &self.account_ids);
        push_opt(&mut q, "chatType", self.chat_type.as_ref());
        push_all(&mut q, "mediaTypes", &self.media_types);
        push_opt(&mut q, "sender", self.sender.as_ref());
        push_opt(&mut q, "dateAfter", self.date_after.as_ref());
        push_opt(&mut q, "dateBefore", self.date_before.as_ref());
        push_opt(&mut q, "excludeLowPriority", self.exclude_low_priority.as_ref());
        push_opt(&mut q, "includeMuted", self.include_muted.as_ref());
        push_opt(&mut q, "limit", self.limit.as_ref());
        cursor.push(&mut q);
        q
    }
}

/// Fetches pages with `fetch`, following `oldestCursor` backwards, until at least `limit` items
/// are collected or there are no more pages. Items already seen (same ID) are skipped.
/// The result may hold more than `limit` items.
pub async fn paginate<T, F, Fut>(limit: usize, fetch: F) -> Result<Vec<T>>
where
    T: HasId,
    F: FnMut(Cursor) -> Fut,
    Fut: std::future::Future<Output = Result<Page<T>>>,
{
    paginate_where(limit, |_| true, fetch).await
}

/// Like [`paginate`], but only keeps (and counts) items matching `keep`.
pub async fn paginate_where<T, K, F, Fut>(limit: usize, keep: K, mut fetch: F) -> Result<Vec<T>>
where
    T: HasId,
    K: Fn(&T) -> bool,
    F: FnMut(Cursor) -> Fut,
    Fut: std::future::Future<Output = Result<Page<T>>>,
{
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cursor = Cursor::default();
    loop {
        let page = fetch(cursor.clone()).await?;
        let mut new = 0;
        for item in page.items {
            if seen.insert(item.id().to_owned()) {
                new += 1;
                if keep(&item) {
                    items.push(item);
                }
            }
        }
        if items.len() >= limit || !page.has_more || new == 0 {
            break;
        }
        match page.oldest_cursor {
            Some(next) if cursor.cursor.as_deref() != Some(next.as_str()) => cursor = Cursor::before(next),
            _ => break,
        }
    }
    Ok(items)
}

fn push_opt(q: &mut Query, key: &'static str, value: Option<&impl ToString>) {
    if let Some(v) = value {
        q.push((key, v.to_string()));
    }
}

fn push_all(q: &mut Query, key: &'static str, values: &[String]) {
    q.extend(values.iter().map(|v| (key, v.clone())));
}

/// Client for a Beeper Desktop (or Beeper Server) instance.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base_url: Url,
    token: Option<String>,
    read_only: bool,
}

impl Client {
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self> {
        let base_url = normalize_base_url(base_url)?;
        let http = reqwest::Client::builder()
            .user_agent(concat!("beepcli/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(Error::Http)?;
        Ok(Self {
            http,
            base_url,
            token: token.filter(|t| !t.is_empty()),
            read_only: false,
        })
    }

    /// Returns a copy of this client that authenticates with `token`.
    pub fn with_token(&self, token: Option<String>) -> Self {
        Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            token: token.filter(|t| !t.is_empty()),
            read_only: self.read_only,
        }
    }

    /// Returns a copy of this client that refuses every request that changes something
    /// ([`Error::ReadOnly`]), before sending it.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Base URL without trailing slash, e.g. `http://localhost:23373`.
    pub fn base_url(&self) -> &str {
        self.base_url.as_str().trim_end_matches('/')
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Unauthenticated request to an OAuth endpoint.
    pub(crate) async fn oauth_request<T: DeserializeOwned>(&self, req: RequestBuilder, label: &str) -> Result<T> {
        self.execute(req, false, label).await
    }

    pub(crate) fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// `ws://…/v1/ws` for an `http://` base URL.
    pub(crate) fn ws_url(&self) -> Result<Url> {
        let mut url = self.url(&["v1", "ws"])?;
        let scheme = match url.scheme() {
            "http" => "ws",
            _ => {
                return Err(Error::LiveUnsupported {
                    message: format!(
                        "only http:// base URLs are supported for live events, not {}",
                        self.base_url()
                    ),
                });
            }
        };
        url.set_scheme(scheme)
            .map_err(|_| Error::InvalidBaseUrl(self.base_url().to_owned()))?;
        Ok(url)
    }

    /// `GET /v1/info`. Does not require a token.
    pub async fn info(&self) -> Result<Info> {
        self.get(&["v1", "info"], Query::new(), false).await
    }

    /// `GET /oauth/userinfo`: validates the token and returns its scopes.
    pub async fn token_info(&self) -> Result<TokenInfo> {
        self.get(&["oauth", "userinfo"], Query::new(), true).await
    }

    /// `GET /v1/accounts`.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        self.get(&["v1", "accounts"], Query::new(), true).await
    }

    /// `GET /v1/chats`: all chats by last activity, newest first, with a last-message preview.
    pub async fn list_chats(&self, account_ids: &[String], limit: Option<u32>, cursor: &Cursor) -> Result<Page<Chat>> {
        let mut q = Query::new();
        push_all(&mut q, "accountIDs", account_ids);
        push_opt(&mut q, "limit", limit.as_ref());
        cursor.push(&mut q);
        self.get(&["v1", "chats"], q, true).await
    }

    /// `GET /v1/chats/search`.
    pub async fn search_chats(&self, search: &ChatSearch, cursor: &Cursor) -> Result<Page<Chat>> {
        self.get(&["v1", "chats", "search"], search.query(cursor), true).await
    }

    /// `GET /v1/chats/{chatID}`. Accepts a full chat ID or a local chat ID.
    pub async fn chat(&self, chat_id: &str, max_participants: Option<i32>) -> Result<Chat> {
        let mut q = Query::new();
        push_opt(&mut q, "maxParticipantCount", max_participants.as_ref());
        self.get(&["v1", "chats", chat_id], q, true).await
    }

    /// `GET /v1/chats/{chatID}/messages`: newest page first, then older pages with [`Cursor::before`].
    pub async fn list_messages(&self, chat_id: &str, cursor: &Cursor) -> Result<Page<Message>> {
        let mut q = Query::new();
        cursor.push(&mut q);
        self.get(&["v1", "chats", chat_id, "messages"], q, true).await
    }

    /// `GET /v1/messages/search`.
    pub async fn search_messages(&self, search: &MessageSearch, cursor: &Cursor) -> Result<MessageSearchPage> {
        self.get(&["v1", "messages", "search"], search.query(cursor), true)
            .await
    }

    /// `GET /v1/search`: top chats, groups and messages.
    pub async fn search(&self, query: &str) -> Result<UnifiedSearch> {
        self.get(&["v1", "search"], vec![("query", query.to_owned())], true)
            .await
    }

    /// `GET /v1/labels`.
    pub async fn labels(&self) -> Result<Vec<Label>> {
        self.get(&["v1", "labels"], Query::new(), true).await
    }

    /// Authenticated `GET` on any API path (e.g. `/v1/chats`), returning raw JSON.
    pub async fn get_raw(&self, path: &str, query: &[(String, String)]) -> Result<serde_json::Value> {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let mut url = self.url(&segments)?;
        url.query_pairs_mut().extend_pairs(query);
        self.send(Method::GET, url, true, &format!("/{}", segments.join("/")))
            .await
    }

    /// `GET /v1/chats/{chatID}/messages/{messageID}`. Also accepts a pending message ID.
    pub async fn message(&self, chat_id: &str, message_id: &str) -> Result<Message> {
        self.get(&["v1", "chats", chat_id, "messages", message_id], Query::new(), true)
            .await
    }

    /// `POST /v1/chats/{chatID}/messages`. Text is Markdown; the network confirms the send later.
    pub async fn send_message(&self, chat_id: &str, message: &SendMessage) -> Result<SentMessage> {
        self.write(
            Method::POST,
            &["v1", "chats", chat_id, "messages"],
            Query::new(),
            Some(message),
            "send a message",
        )
        .await
    }

    /// `PUT /v1/chats/{chatID}/messages/{messageID}`. Messages with attachments cannot be edited.
    pub async fn edit_message(&self, chat_id: &str, message_id: &str, text: &str) -> Result<Message> {
        let body = json!({ "text": text });
        self.write(
            Method::PUT,
            &["v1", "chats", chat_id, "messages", message_id],
            Query::new(),
            Some(&body),
            "edit a message",
        )
        .await
    }

    /// `DELETE /v1/chats/{chatID}/messages/{messageID}`. `for_everyone: false` deletes it only for me,
    /// when the network supports it.
    pub async fn delete_message(&self, chat_id: &str, message_id: &str, for_everyone: bool) -> Result<()> {
        let q = vec![("forEveryone", for_everyone.to_string())];
        self.write::<(), ()>(
            Method::DELETE,
            &["v1", "chats", chat_id, "messages", message_id],
            q,
            None,
            "delete a message",
        )
        .await
    }

    /// `POST /v1/chats/{chatID}/messages/{messageID}/reactions`. `key`: an emoji or a shortcode.
    pub async fn add_reaction(&self, chat_id: &str, message_id: &str, key: &str) -> Result<serde_json::Value> {
        let body = json!({ "reactionKey": key });
        let segments = ["v1", "chats", chat_id, "messages", message_id, "reactions"];
        self.write(Method::POST, &segments, Query::new(), Some(&body), "react to a message")
            .await
    }

    /// `DELETE /v1/chats/{chatID}/messages/{messageID}/reactions/{reactionKey}`: removes my reaction.
    pub async fn remove_reaction(&self, chat_id: &str, message_id: &str, key: &str) -> Result<serde_json::Value> {
        let segments = ["v1", "chats", chat_id, "messages", message_id, "reactions", key];
        self.write::<(), _>(Method::DELETE, &segments, Query::new(), None, "remove a reaction")
            .await
    }

    /// `POST /v1/chats/{chatID}/read`, up to `message_id` (default: the latest message).
    pub async fn mark_read(&self, chat_id: &str, message_id: Option<&str>) -> Result<Chat> {
        let body = message_id.map_or_else(|| json!({}), |id| json!({ "messageID": id }));
        self.write(
            Method::POST,
            &["v1", "chats", chat_id, "read"],
            Query::new(),
            Some(&body),
            "mark a chat as read",
        )
        .await
    }

    /// `POST /v1/chats/{chatID}/unread`, from `message_id` (default: the latest message).
    pub async fn mark_unread(&self, chat_id: &str, message_id: Option<&str>) -> Result<Chat> {
        let body = message_id.map_or_else(|| json!({}), |id| json!({ "messageID": id }));
        self.write(
            Method::POST,
            &["v1", "chats", chat_id, "unread"],
            Query::new(),
            Some(&body),
            "mark a chat as unread",
        )
        .await
    }

    /// `POST /v1/chats/{chatID}/archive`: archives the chat, or moves it back with `archived: false`.
    pub async fn archive(&self, chat_id: &str, archived: bool) -> Result<()> {
        let body = json!({ "archived": archived });
        let action = if archived { "archive a chat" } else { "unarchive a chat" };
        self.write(
            Method::POST,
            &["v1", "chats", chat_id, "archive"],
            Query::new(),
            Some(&body),
            action,
        )
        .await
    }

    /// `POST /v1/chats/{chatID}/reminders`. `remind_at` is an RFC 3339 time; with `cancel_on_reply`
    /// the reminder is dismissed if someone writes in the chat first.
    pub async fn set_reminder(&self, chat_id: &str, remind_at: &str, cancel_on_reply: bool) -> Result<()> {
        let body = json!({ "reminder": { "remindAt": remind_at, "dismissOnIncomingMessage": cancel_on_reply } });
        self.write(
            Method::POST,
            &["v1", "chats", chat_id, "reminders"],
            Query::new(),
            Some(&body),
            "set a reminder",
        )
        .await
    }

    /// `DELETE /v1/chats/{chatID}/reminders`.
    pub async fn clear_reminder(&self, chat_id: &str) -> Result<()> {
        self.write::<(), ()>(
            Method::DELETE,
            &["v1", "chats", chat_id, "reminders"],
            Query::new(),
            None,
            "clear a reminder",
        )
        .await
    }

    /// `POST /v1/assets/upload`: uploads a file to attach to a message (max 500 MB).
    pub async fn upload(&self, file_name: &str, data: Vec<u8>) -> Result<Upload> {
        self.check_writable("upload a file")?;
        let part = reqwest::multipart::Part::bytes(data).file_name(file_name.to_owned());
        let form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("fileName", file_name.to_owned());
        let req = self
            .http
            .post(self.url(&["v1", "assets", "upload"])?)
            .multipart(form)
            .timeout(Duration::from_secs(600));
        let upload: Upload = self.execute(req, true, "/v1/assets").await?;
        match (&upload.error, &upload.upload_id) {
            (Some(error), _) => Err(Error::Upload(error.clone())),
            (None, None) => Err(Error::Upload("no upload ID returned".into())),
            (None, Some(_)) => Ok(upload),
        }
    }

    /// `POST /v1/assets/download`: has Beeper Desktop download a file (`mxc://` or `localmxc://`
    /// URL) and returns its local `file://` URL. Allowed in read-only mode: no chat changes.
    pub async fn download_asset(&self, url: &str) -> Result<String> {
        let req = self
            .http
            .post(self.url(&["v1", "assets", "download"])?)
            .json(&json!({ "url": url }))
            .timeout(Duration::from_secs(300));
        let asset: DownloadedAsset = self.execute(req, true, "/v1/assets").await?;
        match (asset.error, asset.src_url) {
            // "Failed to download asset: Transfer failed for mxc://…: …: Media is no longer available…"
            (Some(error), _) => Err(Error::Download(
                error.rsplit(": ").next().unwrap_or_default().trim().to_owned(),
            )),
            (None, Some(src)) if !src.is_empty() => Ok(src),
            (None, _) => Err(Error::Download("no file URL returned".into())),
        }
    }

    /// `GET /v1/assets/serve`: the content of a file (`mxc://`, `localmxc://` or `file://` URL),
    /// refused if larger than `max_bytes`.
    pub async fn asset(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let mut endpoint = self.url(&["v1", "assets", "serve"])?;
        endpoint.query_pairs_mut().append_pair("url", url);
        let token = self.token.as_deref().ok_or(Error::MissingToken)?;
        let req = self
            .http
            .get(endpoint)
            .bearer_auth(token)
            .timeout(Duration::from_secs(300));
        let mut resp = req.send().await.map_err(|e| self.transport_error(e))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.bytes().await.map_err(|e| self.transport_error(e))?;
            return Err(self.status_error(status, &body));
        }
        let too_large = || Error::Download(format!("file larger than {} MB", max_bytes / 1_000_000));
        if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
            return Err(too_large());
        }
        let mut data = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| self.transport_error(e))? {
            if data.len() + chunk.len() > max_bytes {
                return Err(too_large());
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }

    fn check_writable(&self, action: &str) -> Result<()> {
        if self.read_only {
            return Err(Error::ReadOnly {
                action: action.to_owned(),
            });
        }
        Ok(())
    }

    async fn write<B: Serialize, T: DeserializeOwned>(
        &self,
        method: Method,
        segments: &[&str],
        query: Query,
        body: Option<&B>,
        action: &str,
    ) -> Result<T> {
        self.check_writable(action)?;
        let mut url = self.url(segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(&query);
        }
        let mut req = self.http.request(method, url);
        if let Some(body) = body {
            req = req.json(body);
        }
        let label = format!("/{}", segments[..segments.len().min(2)].join("/"));
        self.execute(req, true, &label).await
    }

    pub(crate) async fn get<T: DeserializeOwned>(&self, segments: &[&str], query: Query, auth: bool) -> Result<T> {
        let mut url = self.url(segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(&query);
        }
        let label = format!("/{}", segments[..segments.len().min(2)].join("/"));
        self.send(Method::GET, url, auth, &label).await
    }

    /// Builds `base_url/seg1/seg2…`, percent-encoding each segment (chat IDs contain `!`, `:`, `#`…).
    fn url(&self, segments: &[&str]) -> Result<Url> {
        let mut url = self.base_url.clone();
        url.path_segments_mut()
            .map_err(|_| Error::InvalidBaseUrl(self.base_url().to_owned()))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    async fn send<T: DeserializeOwned>(&self, method: Method, url: Url, auth: bool, label: &str) -> Result<T> {
        self.execute(self.http.request(method, url), auth, label).await
    }

    async fn execute<T: DeserializeOwned>(&self, mut req: RequestBuilder, auth: bool, label: &str) -> Result<T> {
        if auth {
            let token = self.token.as_deref().ok_or(Error::MissingToken)?;
            req = req.bearer_auth(token);
        }

        let resp = req.send().await.map_err(|e| self.transport_error(e))?;
        let status = resp.status();
        let body = resp.bytes().await.map_err(|e| self.transport_error(e))?;

        if status.is_success() {
            // `204 No Content` (e.g. deletions) decodes as `null`.
            let body: &[u8] = if body.is_empty() { b"null" } else { &body };
            return serde_json::from_slice(body).map_err(|source| Error::Decode {
                path: label.to_owned(),
                source,
            });
        }
        Err(self.status_error(status, &body))
    }

    fn status_error(&self, status: StatusCode, body: &[u8]) -> Error {
        let err: ErrorBody = serde_json::from_slice(body).unwrap_or_default();
        let (code, message) = err.into_parts();
        let message = message.unwrap_or_else(|| status.canonical_reason().unwrap_or("unknown error").to_owned());
        match status {
            StatusCode::UNAUTHORIZED => Error::Unauthorized { message },
            StatusCode::NOT_FOUND => Error::NotFound { message },
            _ => Error::Api {
                status: status.as_u16(),
                code,
                message,
            },
        }
    }

    fn transport_error(&self, e: reqwest::Error) -> Error {
        if e.is_connect() || e.is_timeout() {
            Error::Unreachable {
                base_url: self.base_url().to_owned(),
                cause: Box::new(e),
            }
        } else {
            Error::Http(e)
        }
    }
}

fn normalize_base_url(raw: &str) -> Result<Url> {
    let mut url = Url::parse(raw.trim()).map_err(|_| Error::InvalidBaseUrl(raw.to_owned()))?;
    if !matches!(url.scheme(), "http" | "https") || url.cannot_be_a_base() {
        return Err(Error::InvalidBaseUrl(raw.to_owned()));
    }
    url.set_query(None);
    url.set_fragment(None);
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_keeps_path_prefix() {
        let client = Client::new("http://example.test:8080/beeper", None).unwrap();
        assert_eq!(client.base_url(), "http://example.test:8080/beeper");
        assert_eq!(
            client.url(&["v1", "info"]).unwrap().as_str(),
            "http://example.test:8080/beeper/v1/info"
        );
    }

    #[test]
    fn path_segments_are_encoded() {
        let client = Client::new("http://localhost:23373", None).unwrap();
        let url = client
            .url(&["v1", "chats", "!abc/def?x#y:beeper.com", "messages"])
            .unwrap();
        assert_eq!(
            url.as_str(),
            "http://localhost:23373/v1/chats/!abc%2Fdef%3Fx%23y:beeper.com/messages"
        );
    }

    #[test]
    fn rejects_non_http_base_url() {
        assert!(matches!(
            Client::new("ws://localhost:23373", None),
            Err(Error::InvalidBaseUrl(_))
        ));
        assert!(matches!(Client::new("localhost", None), Err(Error::InvalidBaseUrl(_))));
    }

    #[test]
    fn search_query_repeats_array_keys() {
        let search = ChatSearch {
            account_ids: vec!["a".into(), "b".into()],
            unread_only: true,
            limit: Some(10),
            ..Default::default()
        };
        assert_eq!(
            search.query(&Cursor::before("c1")),
            vec![
                ("unreadOnly", "true".to_owned()),
                ("accountIDs", "a".to_owned()),
                ("accountIDs", "b".to_owned()),
                ("limit", "10".to_owned()),
                ("cursor", "c1".to_owned()),
                ("direction", "before".to_owned()),
            ]
        );
    }
}
