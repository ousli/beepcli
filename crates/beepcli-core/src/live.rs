//! Live events from the experimental WebSocket (`/v1/ws`).
//!
//! [`LiveConnection`] speaks the raw protocol. [`Feed`] builds on it for clients: it drops the
//! duplicate events Beeper Desktop sends for one message, tells new messages from edits,
//! reconnects with back-off and catches up over HTTP, and falls back to polling when the
//! WebSocket is not available.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{self, Message as Frame, client::IntoClientRequest, http::HeaderValue};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::client::{Client, Cursor, MessageSearch};
use crate::error::{Error, Result};
use crate::models::Message;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A ping is sent after this much silence; a second silent period closes the connection.
const KEEPALIVE: Duration = Duration::from_secs(30);
const SUBSCRIPTION_REQUEST: &str = "beepcli";

/// Chats to receive events for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subscription {
    All,
    Chats(Vec<String>),
}

impl Subscription {
    fn chat_ids(&self) -> Vec<String> {
        match self {
            Self::All => vec!["*".into()],
            Self::Chats(ids) => ids.clone(),
        }
    }
}

/// A domain event (`message.upserted`, `message.deleted`, `chat.upserted`, `chat.deleted`).
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// Event name, e.g. `message.upserted`.
    pub kind: String,
    pub chat_id: String,
    /// Changed entity IDs. For messages these are either Matrix event IDs or local IDs.
    pub ids: Vec<String>,
    /// Full objects, usually present for `message.upserted`.
    pub entries: Vec<Value>,
    /// The event as received.
    pub raw: Value,
}

impl Event {
    fn parse(raw: Value) -> Option<Self> {
        let kind = raw.get("type")?.as_str()?.to_owned();
        if !kind.contains('.') || kind.starts_with("subscriptions.") {
            return None;
        }
        let strings = |key: &str| -> Vec<String> {
            raw.get(key)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default()
        };
        Some(Self {
            chat_id: raw.get("chatID").and_then(Value::as_str).unwrap_or_default().to_owned(),
            ids: strings("ids"),
            entries: raw
                .get("entries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            kind,
            raw,
        })
    }
}

/// An open `/v1/ws` connection with its subscription set.
pub struct LiveConnection {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    awaiting_pong: bool,
}

impl Client {
    /// Connects to `/v1/ws`, waits for `ready` and subscribes.
    pub async fn connect_live(&self, subscription: &Subscription) -> Result<LiveConnection> {
        let token = self.token().ok_or(Error::MissingToken)?;
        let mut request = self
            .ws_url()?
            .as_str()
            .into_client_request()
            .map_err(|e| Error::WebSocket(e.to_string()))?;
        let bearer = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Error::Unauthorized {
            message: "the token contains invalid characters".into(),
        })?;
        request.headers_mut().insert("Authorization", bearer);

        let (ws, _) = tokio::time::timeout(HANDSHAKE_TIMEOUT, tokio_tungstenite::connect_async(request))
            .await
            .map_err(|_| Error::WebSocket("timed out while connecting".into()))?
            .map_err(|e| self.handshake_error(e))?;
        let mut conn = LiveConnection {
            ws,
            awaiting_pong: false,
        };
        conn.expect("ready", None).await?;
        conn.subscribe(subscription).await?;
        Ok(conn)
    }

    fn handshake_error(&self, e: tungstenite::Error) -> Error {
        match e {
            tungstenite::Error::Io(io) => Error::Unreachable {
                base_url: self.base_url().to_owned(),
                cause: Box::new(io),
            },
            tungstenite::Error::Http(resp) => {
                let body = resp.body().as_deref().map(String::from_utf8_lossy).unwrap_or_default();
                let message = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("message")?.as_str().map(str::to_owned))
                    .unwrap_or_else(|| resp.status().to_string());
                match resp.status().as_u16() {
                    401 | 403 => Error::Unauthorized { message },
                    _ => Error::LiveUnsupported {
                        message: format!("/v1/ws answered {message}"),
                    },
                }
            }
            other => Error::WebSocket(other.to_string()),
        }
    }
}

impl LiveConnection {
    /// Replaces the subscription and waits for the confirmation.
    pub async fn subscribe(&mut self, subscription: &Subscription) -> Result<()> {
        let request = json!({
            "type": "subscriptions.set",
            "requestID": SUBSCRIPTION_REQUEST,
            "chatIDs": subscription.chat_ids(),
        });
        self.ws
            .send(Frame::text(request.to_string()))
            .await
            .map_err(|e| Error::WebSocket(e.to_string()))?;
        self.expect("subscriptions.updated", Some(SUBSCRIPTION_REQUEST)).await
    }

    /// Waits for a control message, skipping anything else.
    async fn expect(&mut self, kind: &str, request_id: Option<&str>) -> Result<()> {
        let wait = async {
            loop {
                let Some(msg) = self.read_json().await? else {
                    return Err(Error::WebSocket(format!(
                        "connection closed while waiting for `{kind}`"
                    )));
                };
                let field = |key: &str| msg.get(key).and_then(Value::as_str);
                match field("type") {
                    Some(t) if t == kind && (request_id.is_none() || field("requestID") == request_id) => {
                        return Ok(());
                    }
                    Some("error") => {
                        return Err(Error::WebSocket(format!(
                            "{}: {}",
                            field("code").unwrap_or("ERROR"),
                            field("message").unwrap_or("unknown error")
                        )));
                    }
                    _ => {}
                }
            }
        };
        tokio::time::timeout(HANDSHAKE_TIMEOUT, wait)
            .await
            .map_err(|_| Error::WebSocket(format!("timed out waiting for `{kind}`")))?
    }

    /// Next JSON text frame, or `None` once the connection is closed.
    async fn read_json(&mut self) -> Result<Option<Value>> {
        loop {
            match self.ws.next().await {
                None | Some(Ok(Frame::Close(_))) => return Ok(None),
                Some(Err(e)) => return Err(Error::WebSocket(e.to_string())),
                Some(Ok(Frame::Text(text))) => {
                    if let Ok(value) = serde_json::from_str(&text) {
                        return Ok(Some(value));
                    }
                }
                Some(Ok(_)) => {}
            }
        }
    }

    /// Next domain event, or `None` once the connection is closed. Sends a ping after
    /// [`KEEPALIVE`] of silence and fails when that ping goes unanswered.
    pub async fn next_event(&mut self) -> Result<Option<Event>> {
        loop {
            let frame = match tokio::time::timeout(KEEPALIVE, self.ws.next()).await {
                Err(_) if self.awaiting_pong => {
                    return Err(Error::WebSocket("Beeper Desktop stopped responding".into()));
                }
                Err(_) => {
                    self.awaiting_pong = true;
                    self.ws
                        .send(Frame::Ping(Default::default()))
                        .await
                        .map_err(|e| Error::WebSocket(e.to_string()))?;
                    continue;
                }
                Ok(frame) => frame,
            };
            self.awaiting_pong = false;
            match frame {
                None | Some(Ok(Frame::Close(_))) => return Ok(None),
                Some(Err(e)) => return Err(Error::WebSocket(e.to_string())),
                Some(Ok(Frame::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if value.get("type").and_then(Value::as_str) == Some("error") {
                        return Err(Error::WebSocket(value.to_string()));
                    }
                    if let Some(event) = Event::parse(value) {
                        return Ok(Some(event));
                    }
                }
                Some(Ok(_)) => {}
            }
        }
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

/// How a [`Feed`] receives events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// WebSocket, or polling if the WebSocket is not available.
    Auto,
    WebSocket,
    Polling,
}

#[derive(Debug, Clone)]
pub struct FeedOptions {
    pub subscription: Subscription,
    /// Only report messages from these accounts (all when empty).
    pub account_ids: Vec<String>,
    pub transport: Transport,
    pub poll_interval: Duration,
    /// Messages first seen with an older timestamp are reported as [`Change::Updated`]
    /// (for example a reaction to an old message), not as new.
    pub since: DateTime<Utc>,
    /// Report every WebSocket event as [`FeedItem::Raw`], without deduplication or catch-up.
    pub raw: bool,
}

impl FeedOptions {
    pub fn new(subscription: Subscription) -> Self {
        Self {
            subscription,
            account_ids: Vec::new(),
            transport: Transport::Auto,
            poll_interval: Duration::from_secs(3),
            since: Utc::now(),
            raw: false,
        }
    }
}

/// What happened to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    New,
    /// Text, attachments or deletion state changed.
    Edited,
    /// Something else changed, such as reactions.
    Updated,
}

/// Connection state changes, meant for the user (stderr).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Polling instead of the WebSocket.
    Polling {
        reason: String,
    },
    Disconnected {
        reason: String,
    },
    /// Back online; `recovered` messages were caught up over HTTP.
    Reconnected {
        recovered: usize,
    },
}

#[derive(Debug, Clone)]
pub enum FeedItem {
    Message { change: Change, message: Box<Message> },
    MessagesDeleted { chat_id: String, ids: Vec<String> },
    ChatUpserted { chat_id: String },
    ChatDeleted { chat_id: String },
    Raw(Value),
    Status(Status),
}

enum State {
    Live(Box<LiveConnection>),
    Reconnecting {
        lost_at: DateTime<Utc>,
        delay: Duration,
    },
    Polling {
        from: DateTime<Utc>,
        next: Instant,
        failing: bool,
    },
}

const FIRST_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(15);
/// Catch-up searches start this much earlier, to cover clock skew and late deliveries.
const OVERLAP: TimeDelta = TimeDelta::seconds(30);
const MAX_CATCH_UP: usize = 500;
/// Messages this much older than `since` are reported as updates when first seen.
const NEW_MESSAGE_GRACE: TimeDelta = TimeDelta::minutes(10);

/// A deduplicated, self-healing stream of [`FeedItem`]s.
pub struct Feed {
    client: Client,
    opts: FeedOptions,
    state: State,
    seen: Seen,
    pending: VecDeque<FeedItem>,
}

impl Feed {
    /// Connects according to `opts.transport`. With [`Transport::Auto`], falls back to polling
    /// (reported as the first item) when the WebSocket is unavailable. Fails if Beeper Desktop
    /// is unreachable or the token is rejected.
    pub async fn start(client: Client, opts: FeedOptions) -> Result<Self> {
        let mut pending = VecDeque::new();
        let state = match opts.transport {
            Transport::Polling => Self::polling(opts.since, opts.poll_interval),
            Transport::WebSocket => State::Live(Box::new(client.connect_live(&opts.subscription).await?)),
            Transport::Auto => match client.connect_live(&opts.subscription).await {
                Ok(conn) => State::Live(Box::new(conn)),
                Err(e @ (Error::LiveUnsupported { .. } | Error::WebSocket(_))) => {
                    pending.push_back(FeedItem::Status(Status::Polling { reason: e.to_string() }));
                    Self::polling(opts.since, opts.poll_interval)
                }
                Err(e) => return Err(e),
            },
        };
        if opts.raw && matches!(state, State::Polling { .. }) {
            return Err(Error::LiveUnsupported {
                message: "raw events need the WebSocket".into(),
            });
        }
        Ok(Self {
            client,
            opts,
            state,
            seen: Seen::default(),
            pending,
        })
    }

    fn polling(from: DateTime<Utc>, interval: Duration) -> State {
        State::Polling {
            from,
            next: Instant::now() + interval,
            failing: false,
        }
    }

    /// Whether events come from the WebSocket (as opposed to polling).
    pub fn is_live(&self) -> bool {
        !matches!(self.state, State::Polling { .. })
    }

    /// Marks messages as already known, e.g. history printed before following a chat.
    pub fn mark_seen<'a>(&mut self, messages: impl IntoIterator<Item = &'a Message>) {
        for m in messages {
            self.seen.classify(m, self.opts.since);
        }
    }

    /// Waits for the next item. Errors are fatal (rejected token…); connection losses are
    /// reported as [`Status`] items and retried.
    pub async fn next(&mut self) -> Result<FeedItem> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Ok(item);
            }
            match &mut self.state {
                State::Live(conn) => match conn.next_event().await {
                    Ok(Some(event)) => self.handle(event),
                    Ok(None) => self.lost("connection closed by Beeper Desktop".into()),
                    Err(e) => self.lost(e.to_string()),
                },
                State::Reconnecting { lost_at, delay } => {
                    let (lost_at, wait) = (*lost_at, *delay);
                    tokio::time::sleep(wait).await;
                    match self.client.connect_live(&self.opts.subscription).await {
                        Ok(conn) => {
                            self.state = State::Live(Box::new(conn));
                            let recovered = if self.opts.raw {
                                Ok(Vec::new())
                            } else {
                                self.catch_up(lost_at).await
                            };
                            match recovered {
                                Ok(items) => {
                                    self.pending
                                        .push_back(FeedItem::Status(Status::Reconnected { recovered: items.len() }));
                                    self.pending.extend(items);
                                }
                                Err(e) => self.lost(e.to_string()),
                            }
                        }
                        Err(e @ (Error::Unauthorized { .. } | Error::MissingToken)) => return Err(e),
                        Err(e @ Error::LiveUnsupported { .. }) if !self.opts.raw => {
                            self.pending
                                .push_back(FeedItem::Status(Status::Polling { reason: e.to_string() }));
                            self.state = State::Polling {
                                from: lost_at,
                                next: Instant::now(),
                                failing: true,
                            };
                        }
                        Err(_) => {
                            self.state = State::Reconnecting {
                                lost_at,
                                delay: (wait * 2).min(MAX_RETRY),
                            }
                        }
                    }
                }
                State::Polling { from, next, failing } => {
                    tokio::time::sleep_until(*next).await;
                    let (since, was_failing) = (*from, *failing);
                    let started = Utc::now();
                    let result = self.catch_up(since).await;
                    let State::Polling { from, next, failing } = &mut self.state else {
                        unreachable!("state only changes here")
                    };
                    *next = Instant::now() + self.opts.poll_interval;
                    match result {
                        Ok(items) => {
                            *from = started;
                            *failing = false;
                            if was_failing {
                                self.pending
                                    .push_back(FeedItem::Status(Status::Reconnected { recovered: items.len() }));
                            }
                            self.pending.extend(items);
                        }
                        Err(e @ Error::Unauthorized { .. }) => return Err(e),
                        Err(e) => {
                            *failing = true;
                            if !was_failing {
                                self.pending
                                    .push_back(FeedItem::Status(Status::Disconnected { reason: e.to_string() }));
                            }
                        }
                    }
                }
            }
        }
    }

    fn lost(&mut self, reason: String) {
        self.pending
            .push_back(FeedItem::Status(Status::Disconnected { reason }));
        self.state = State::Reconnecting {
            lost_at: Utc::now(),
            delay: FIRST_RETRY,
        };
    }

    fn handle(&mut self, event: Event) {
        if self.opts.raw {
            self.pending.push_back(FeedItem::Raw(event.raw));
            return;
        }
        match event.kind.as_str() {
            "message.upserted" => {
                for entry in event.entries {
                    if let Ok(message) = serde_json::from_value::<Message>(entry) {
                        self.offer(message);
                    }
                }
            }
            "message.deleted" => self.pending.push_back(FeedItem::MessagesDeleted {
                chat_id: event.chat_id,
                ids: event.ids,
            }),
            "chat.upserted" => self
                .pending
                .push_back(FeedItem::ChatUpserted { chat_id: event.chat_id }),
            "chat.deleted" => self.pending.push_back(FeedItem::ChatDeleted { chat_id: event.chat_id }),
            _ => {}
        }
    }

    fn offer(&mut self, message: Message) {
        if let Some(item) = self.classify(message) {
            self.pending.push_back(item);
        }
    }

    fn classify(&mut self, message: Message) -> Option<FeedItem> {
        if !self.opts.account_ids.is_empty() && !self.opts.account_ids.contains(&message.account_id) {
            return None;
        }
        let change = self.seen.classify(&message, self.opts.since)?;
        Some(FeedItem::Message {
            change,
            message: Box::new(message),
        })
    }

    /// Messages since `from` (minus [`OVERLAP`]) that were not seen yet, oldest first.
    async fn catch_up(&mut self, from: DateTime<Utc>) -> Result<Vec<FeedItem>> {
        let search = MessageSearch {
            chat_ids: match &self.opts.subscription {
                Subscription::All => Vec::new(),
                Subscription::Chats(ids) => ids.clone(),
            },
            account_ids: self.opts.account_ids.clone(),
            date_after: Some((from - OVERLAP).to_rfc3339_opts(SecondsFormat::Millis, true)),
            exclude_low_priority: Some(false),
            include_muted: Some(true),
            limit: Some(20),
            ..Default::default()
        };
        let mut found: Vec<Message> = Vec::new();
        let mut cursor = Cursor::default();
        loop {
            let page = self.client.search_messages(&search, &cursor).await?.page;
            let before = found.len();
            found.extend(page.items);
            if !page.has_more || found.len() == before || found.len() >= MAX_CATCH_UP {
                break;
            }
            match page.oldest_cursor {
                Some(next) if cursor.cursor.as_deref() != Some(next.as_str()) => cursor = Cursor::before(next),
                _ => break,
            }
        }
        found.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
        Ok(found.into_iter().filter_map(|m| self.classify(m)).collect())
    }
}

/// Fingerprints of recently seen messages, by local message ID.
#[derive(Default)]
struct Seen {
    map: HashMap<String, (u64, u64)>,
    order: VecDeque<String>,
}

impl Seen {
    const CAPACITY: usize = 10_000;

    /// `None` when nothing that matters changed since the last time.
    fn classify(&mut self, m: &Message, since: DateTime<Utc>) -> Option<Change> {
        let print = fingerprint(m);
        match self.map.insert(m.id.clone(), print) {
            None => {
                self.order.push_back(m.id.clone());
                if self.order.len() > Self::CAPACITY
                    && let Some(old) = self.order.pop_front()
                {
                    self.map.remove(&old);
                }
                let recent = DateTime::parse_from_rfc3339(&m.timestamp)
                    .map(|t| t >= since - NEW_MESSAGE_GRACE)
                    .unwrap_or(true);
                Some(if recent { Change::New } else { Change::Updated })
            }
            Some(old) if old == print => None,
            Some((content, _)) if content != print.0 => Some(Change::Edited),
            Some(_) => Some(Change::Updated),
        }
    }
}

/// (content, everything else that is shown). Read receipts and send status are ignored.
fn fingerprint(m: &Message) -> (u64, u64) {
    let hash = |value: &dyn Fn(&mut DefaultHasher)| {
        let mut h = DefaultHasher::new();
        value(&mut h);
        h.finish()
    };
    let content = hash(&|h| {
        m.text.hash(h);
        m.edited_timestamp.hash(h);
        m.is_deleted.hash(h);
        // Where the files are changes when Beeper downloads them: not an edit.
        let files: Vec<_> = m
            .attachments
            .iter()
            .map(|a| {
                let mut a = a.clone();
                a.src_url = None;
                a.poster_img = None;
                a
            })
            .collect();
        serde_json::to_string(&files).unwrap_or_default().hash(h);
    });
    let rest = hash(&|h| {
        serde_json::to_string(&m.reactions).unwrap_or_default().hash(h);
        for a in &m.attachments {
            a.src_url.hash(h);
            a.poster_img.hash(h);
        }
    });
    (content, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, text: &str, at: &str) -> Message {
        serde_json::from_value(json!({
            "id": id, "chatID": "!c:x", "accountID": "a", "senderID": "@s", "timestamp": at,
            "sortKey": "1", "type": "TEXT", "text": text,
            "seen": {"@s": at}, "sendStatus": {"status": "PENDING"},
        }))
        .unwrap()
    }

    #[test]
    fn classification() {
        let since: DateTime<Utc> = "2026-11-27T10:00:00Z".parse().unwrap();
        let mut seen = Seen::default();
        let m = message("1", "hi", "2026-11-27T10:01:00Z");
        assert_eq!(seen.classify(&m, since), Some(Change::New));
        assert_eq!(seen.classify(&m, since), None);

        let mut receipt = m.clone();
        receipt.extra.insert("sendStatus".into(), json!({"status": "SUCCESS"}));
        assert_eq!(
            seen.classify(&receipt, since),
            None,
            "send status and receipts are ignored"
        );

        let mut edited = m.clone();
        edited.text = Some("hello".into());
        assert_eq!(seen.classify(&edited, since), Some(Change::Edited));

        let reacted: Message = serde_json::from_value(json!({
            "id": "1", "chatID": "!c:x", "accountID": "a", "senderID": "@s",
            "timestamp": "2026-11-27T10:01:00Z", "sortKey": "1", "text": "hello",
            "reactions": [{"id": "r", "reactionKey": "👍", "participantID": "@t"}],
        }))
        .unwrap();
        assert_eq!(seen.classify(&reacted, since), Some(Change::Updated));

        let old = message("2", "old", "2026-11-26T09:00:00Z");
        assert_eq!(seen.classify(&old, since), Some(Change::Updated), "first seen but old");
        let late = message("3", "late", "2026-11-27T09:55:00Z");
        assert_eq!(
            seen.classify(&late, since),
            Some(Change::New),
            "within the grace period"
        );
    }

    #[test]
    fn events_are_parsed() {
        let raw = json!({"type": "message.deleted", "chatID": "!c:x", "ids": ["m1"], "seq": 3, "ts": "2026-11-27T09:38:07.545Z"});
        let event = Event::parse(raw.clone()).unwrap();
        assert_eq!(
            (event.kind.as_str(), event.chat_id.as_str()),
            ("message.deleted", "!c:x")
        );
        assert_eq!(event.ids, ["m1"]);
        assert!(event.entries.is_empty());
        assert_eq!(event.raw, raw);
        assert!(Event::parse(json!({"type": "subscriptions.updated", "chatIDs": ["*"]})).is_none());
        assert!(Event::parse(json!({"type": "ready", "version": 1})).is_none());
    }
}
