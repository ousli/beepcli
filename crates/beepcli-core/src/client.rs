use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::{Error, ErrorBody, Result};
use crate::models::{Account, Chat, HasId, Info, Label, Message, MessageSearchPage, Page, TokenInfo, UnifiedSearch};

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
        })
    }

    /// Returns a copy of this client that authenticates with `token`.
    pub fn with_token(&self, token: Option<String>) -> Self {
        Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            token: token.filter(|t| !t.is_empty()),
        }
    }

    /// Base URL without trailing slash, e.g. `http://localhost:23373`.
    pub fn base_url(&self) -> &str {
        self.base_url.as_str().trim_end_matches('/')
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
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

    async fn get<T: DeserializeOwned>(&self, segments: &[&str], query: Query, auth: bool) -> Result<T> {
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
        let mut req = self.http.request(method, url);
        if auth {
            let token = self.token.as_deref().ok_or(Error::MissingToken)?;
            req = req.bearer_auth(token);
        }

        let resp = req.send().await.map_err(|e| self.transport_error(e))?;
        let status = resp.status();
        let body = resp.bytes().await.map_err(|e| self.transport_error(e))?;

        if status.is_success() {
            return serde_json::from_slice(&body).map_err(|source| Error::Decode {
                path: label.to_owned(),
                source,
            });
        }

        let err: ErrorBody = serde_json::from_slice(&body).unwrap_or_default();
        let message = if err.message.is_empty() {
            status.canonical_reason().unwrap_or("unknown error").to_owned()
        } else {
            err.message
        };
        Err(match status {
            StatusCode::UNAUTHORIZED => Error::Unauthorized { message },
            StatusCode::NOT_FOUND => Error::NotFound { message },
            _ => Error::Api {
                status: status.as_u16(),
                code: err.code,
                message,
            },
        })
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
