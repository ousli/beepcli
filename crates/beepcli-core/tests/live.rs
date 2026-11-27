//! Live events against a small server that speaks HTTP and the WebSocket on one port,
//! like Beeper Desktop.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use beepcli_core::{Change, Client, Error, Feed, FeedItem, FeedOptions, Status, Subscription, Transport};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as Frame;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

/// What the n-th WebSocket connection does.
#[derive(Clone, Default)]
struct Script {
    /// Answer the upgrade with this HTTP status instead.
    reject: Option<u16>,
    events: Vec<Value>,
    /// Close after sending the events (otherwise stay open).
    close: bool,
}

type Scripts = Arc<dyn Fn(usize) -> Script + Send + Sync>;
type Http = Arc<dyn Fn(&str) -> Value + Send + Sync>;

async fn server(scripts: Scripts, http: Http) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (scripts, http, count) = (scripts.clone(), http.clone(), count.clone());
            tokio::spawn(async move {
                let head = peek_head(&stream).await;
                if head.to_ascii_lowercase().contains("upgrade: websocket") {
                    let n = count.fetch_add(1, Ordering::SeqCst);
                    websocket(stream, scripts(n)).await;
                } else {
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    respond(stream, 200, &http(&path).to_string()).await;
                }
            });
        }
    });
    format!("http://{addr}")
}

async fn peek_head(stream: &TcpStream) -> String {
    let mut buf = vec![0; 8192];
    loop {
        let n = stream.peek(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        if text.contains("\r\n\r\n") {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn respond(mut stream: TcpStream, status: u16, body: &str) {
    let _ = drain_head(&mut stream).await;
    let resp = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await.unwrap();
}

async fn drain_head(stream: &mut TcpStream) -> std::io::Result<()> {
    use tokio::io::AsyncReadExt;
    let head = peek_head(stream).await;
    let len = head.find("\r\n\r\n").unwrap() + 4;
    let mut buf = vec![0; len];
    stream.read_exact(&mut buf).await.map(|_| ())
}

async fn websocket(stream: TcpStream, script: Script) {
    if let Some(status) = script.reject {
        respond(stream, status, r#"{"message":"nope","code":"X"}"#).await;
        return;
    }
    #[allow(clippy::result_large_err)] // signature imposed by tungstenite
    let check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok());
        if auth == Some("Bearer t") {
            Ok(resp)
        } else {
            let mut err = ErrorResponse::new(Some(r#"{"message":"bad token"}"#.into()));
            *err.status_mut() = 401.try_into().unwrap();
            Err(err)
        }
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, check).await else {
        return;
    };
    let send = |v: Value| Frame::text(v.to_string());
    ws.send(send(json!({"type": "ready", "version": 1, "chatIDs": []})))
        .await
        .unwrap();
    let Some(Ok(Frame::Text(text))) = ws.next().await else {
        return;
    };
    let set: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(set["type"], "subscriptions.set");
    ws.send(send(
        json!({"type": "subscriptions.updated", "requestID": set["requestID"], "chatIDs": set["chatIDs"]}),
    ))
    .await
    .unwrap();
    for event in script.events {
        ws.send(send(event)).await.unwrap();
    }
    if script.close {
        let _ = ws.close(None).await;
    } else {
        while let Some(Ok(_)) = ws.next().await {}
    }
}

fn message(id: &str, text: &str) -> Value {
    json!({"id": id, "chatID": "!c:x", "accountID": "a", "senderID": "@s",
           "timestamp": chrono::Utc::now().to_rfc3339(), "sortKey": id, "type": "TEXT", "text": text})
}

fn upserted(matrix_id: &str, entry: Value) -> Value {
    json!({"type": "message.upserted", "chatID": "!c:x", "ids": [matrix_id], "entries": [entry], "seq": 1, "ts": "2026-11-27T09:37:51.944Z"})
}

fn no_http() -> Http {
    Arc::new(|path| panic!("unexpected HTTP request {path}"))
}

async fn next(feed: &mut Feed) -> FeedItem {
    tokio::time::timeout(Duration::from_secs(10), feed.next())
        .await
        .expect("feed stalled")
        .unwrap()
}

fn new_text(item: &FeedItem) -> (Change, String) {
    match item {
        FeedItem::Message { change, message } => (*change, message.text.clone().unwrap_or_default()),
        other => panic!("expected a message, got {other:?}"),
    }
}

#[tokio::test]
async fn feed_dedupes_and_classifies() {
    let events = vec![
        upserted("$a", message("1", "hi")),
        upserted("1", message("1", "hi")),
        upserted("$a", {
            let mut m = message("1", "hi");
            m["seen"] = json!({"@s": "now"});
            m
        }),
        upserted("$a", {
            let mut m = message("1", "hello");
            m["editedTimestamp"] = json!("2026-11-27T10:00:00Z");
            m
        }),
        json!({"type": "chat.upserted", "chatID": "!c:x", "ids": ["!c:x"], "seq": 4}),
        json!({"type": "message.deleted", "chatID": "!c:x", "ids": ["$a"]}),
        upserted("$b", message("2", "other account")).tap(|v| v["entries"][0]["accountID"] = json!("b")),
        upserted("$c", message("3", "bye")),
    ];
    let base = server(
        Arc::new(move |_| Script {
            events: events.clone(),
            ..Default::default()
        }),
        no_http(),
    )
    .await;
    let client = Client::new(&base, Some("t".into())).unwrap();
    let mut opts = FeedOptions::new(Subscription::All);
    opts.account_ids = vec!["a".into()];
    let mut feed = Feed::start(client, opts).await.unwrap();
    assert!(feed.is_live());

    assert_eq!(new_text(&next(&mut feed).await), (Change::New, "hi".into()));
    assert_eq!(new_text(&next(&mut feed).await), (Change::Edited, "hello".into()));
    assert!(matches!(next(&mut feed).await, FeedItem::ChatUpserted { chat_id } if chat_id == "!c:x"));
    assert!(matches!(next(&mut feed).await, FeedItem::MessagesDeleted { ids, .. } if ids == ["$a"]));
    assert_eq!(new_text(&next(&mut feed).await), (Change::New, "bye".into()));
}

#[tokio::test]
async fn reconnects_and_catches_up() {
    let scripts: Scripts = Arc::new(|n| match n {
        0 => Script {
            events: vec![upserted("$a", message("1", "before"))],
            close: true,
            ..Default::default()
        },
        _ => Script::default(),
    });
    let http: Http = Arc::new(|path| {
        assert!(path.starts_with("/v1/messages/search?"), "{path}");
        assert!(path.contains("dateAfter="), "{path}");
        json!({"items": [message("2", "missed"), message("1", "before")], "chats": {}, "hasMore": false})
    });
    let base = server(scripts, http).await;
    let client = Client::new(&base, Some("t".into())).unwrap();
    let mut feed = Feed::start(client, FeedOptions::new(Subscription::All)).await.unwrap();

    assert_eq!(new_text(&next(&mut feed).await), (Change::New, "before".into()));
    assert!(matches!(
        next(&mut feed).await,
        FeedItem::Status(Status::Disconnected { .. })
    ));
    assert!(matches!(
        next(&mut feed).await,
        FeedItem::Status(Status::Reconnected { recovered: 1 })
    ));
    assert_eq!(new_text(&next(&mut feed).await), (Change::New, "missed".into()));
}

#[tokio::test]
async fn falls_back_to_polling() {
    let polls = Arc::new(AtomicUsize::new(0));
    let counter = polls.clone();
    let http: Http = Arc::new(move |_| {
        let items = match counter.fetch_add(1, Ordering::SeqCst) {
            0 => vec![message("1", "one")],
            _ => vec![message("2", "two"), message("1", "one")],
        };
        json!({"items": items, "chats": {}, "hasMore": false})
    });
    let base = server(
        Arc::new(|_| Script {
            reject: Some(404),
            ..Default::default()
        }),
        http,
    )
    .await;
    let client = Client::new(&base, Some("t".into())).unwrap();
    let mut opts = FeedOptions::new(Subscription::Chats(vec!["!c:x".into()]));
    opts.poll_interval = Duration::from_millis(20);
    let mut feed = Feed::start(client.clone(), opts.clone()).await.unwrap();
    assert!(!feed.is_live());

    assert!(matches!(
        next(&mut feed).await,
        FeedItem::Status(Status::Polling { .. })
    ));
    assert_eq!(new_text(&next(&mut feed).await), (Change::New, "one".into()));
    assert_eq!(new_text(&next(&mut feed).await), (Change::New, "two".into()));

    opts.transport = Transport::WebSocket;
    let err = Feed::start(client, opts).await.err().unwrap();
    assert!(matches!(err, Error::LiveUnsupported { .. }), "{err:?}");
}

#[tokio::test]
async fn bad_token_and_raw_events() {
    let raw = json!({"type": "chat.deleted", "chatID": "!c:x", "ids": ["!c:x"], "seq": 9});
    let event = raw.clone();
    let base = server(
        Arc::new(move |_| Script {
            events: vec![event.clone()],
            ..Default::default()
        }),
        no_http(),
    )
    .await;

    let bad = Client::new(&base, Some("wrong".into())).unwrap();
    let err = Feed::start(bad, FeedOptions::new(Subscription::All))
        .await
        .err()
        .unwrap();
    assert!(
        matches!(err, Error::Unauthorized { ref message } if message == "bad token"),
        "{err:?}"
    );

    let client = Client::new(&base, Some("t".into())).unwrap();
    let mut opts = FeedOptions::new(Subscription::All);
    opts.raw = true;
    let mut feed = Feed::start(client, opts).await.unwrap();
    assert!(matches!(next(&mut feed).await, FeedItem::Raw(v) if v == raw));
}

trait Tap: Sized {
    fn tap(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
        self
    }
}
impl Tap for Value {}
