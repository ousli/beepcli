//! `tail` and `follow`: messages as they arrive.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use beepcli_core::models::{Chat, Message};
use beepcli_core::{Change, Client, Feed, FeedItem, FeedOptions, Status, Subscription, Transport, paginate};
use serde_json::{Value, json};

use crate::cli::{FollowArgs, StreamArgs, TailArgs};
use crate::commands::messages::{Transcript, chat_summary, indented, message_body, sort_chronologically};
use crate::context::Context;
use crate::format;
use crate::resolve::{self, OnDuplicate};

pub async fn tail(ctx: &Context, args: TailArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let mut chats = ChatCache::new(client.clone());
    let mut ids = Vec::new();
    for input in &args.chats {
        let chat = resolve::chat(client, input, OnDuplicate::MostRecent).await?;
        ids.push(chat.id.clone());
        chats.insert(chat);
    }
    let subscription = if ids.is_empty() {
        Subscription::All
    } else {
        Subscription::Chats(ids)
    };
    let mut opts = feed_options(subscription, &args.stream);
    opts.account_ids = resolve::account_filter(client, &args.filter.accounts).await?;
    opts.raw = args.raw;

    let feed = Feed::start(client.clone(), opts.clone()).await?;
    if ctx.output.is_human() && !args.raw {
        eprintln!("{}", waiting(&feed, &args.stream));
    }
    let mut view = View {
        ctx,
        chats,
        stream: &args.stream,
        follow: None,
        no_muted: args.no_muted,
        accounts: opts.account_ids,
    };
    view.run(feed).await
}

pub async fn follow(ctx: &Context, args: FollowArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let chat = resolve::chat(client, &args.chat, OnDuplicate::MostRecent).await?;
    // Subscribe before reading the history so that nothing falls in between.
    let mut feed = Feed::start(
        client.clone(),
        feed_options(Subscription::Chats(vec![chat.id.clone()]), &args.stream),
    )
    .await?;
    let mut history = if args.limit == 0 {
        Vec::new()
    } else {
        paginate(args.limit, |cursor| {
            let id = chat.id.as_str();
            async move { client.list_messages(id, &cursor).await }
        })
        .await?
    };
    sort_chronologically(&mut history);
    history.drain(..history.len().saturating_sub(args.limit));
    feed.mark_seen(&history);
    crate::media::resolve_links(client, &mut history).await;

    let mut transcript = Transcript::default();
    if ctx.output.is_human() {
        println!("{} · {}", chat.title, chat.network);
        for m in &history {
            print!("{}", transcript.line(m, args.ids, ""));
        }
        eprintln!("{}", waiting(&feed, &args.stream));
    } else {
        for m in &history {
            ctx.output.print_line(&message_event("history", m, Some(&chat)))?;
        }
    }

    let mut chats = ChatCache::new(client.clone());
    chats.insert(chat);
    let mut view = View {
        ctx,
        chats,
        stream: &args.stream,
        follow: Some((transcript, args.ids)),
        no_muted: false,
        accounts: Vec::new(),
    };
    view.run(feed).await
}

fn feed_options(subscription: Subscription, stream: &StreamArgs) -> FeedOptions {
    let mut opts = FeedOptions::new(subscription);
    opts.transport = if stream.poll {
        Transport::Polling
    } else {
        Transport::Auto
    };
    opts.poll_interval = Duration::from_secs_f64(stream.poll_interval);
    opts
}

fn waiting(feed: &Feed, stream: &StreamArgs) -> String {
    let how = if feed.is_live() {
        String::new()
    } else {
        format!(", polling every {}s", stream.poll_interval)
    };
    format!("Waiting for new messages{how}… (Ctrl-C to stop)")
}

fn status_text(status: &Status, stream: &StreamArgs) -> String {
    match status {
        Status::Polling { reason } => format!(
            "{reason}; polling every {}s instead (missed deletions are not detected).",
            stream.poll_interval
        ),
        Status::Disconnected { reason } => format!("Connection lost ({reason}); reconnecting…"),
        Status::Reconnected { recovered: 0 } => "Reconnected.".into(),
        Status::Reconnected { recovered: 1 } => "Reconnected; 1 message arrived meanwhile.".into(),
        Status::Reconnected { recovered } => format!("Reconnected; {recovered} messages arrived meanwhile."),
    }
}

struct View<'a> {
    ctx: &'a Context,
    chats: ChatCache,
    stream: &'a StreamArgs,
    /// Single-chat transcript (`follow`) instead of one line per message from any chat.
    follow: Option<(Transcript, bool)>,
    no_muted: bool,
    accounts: Vec<String>,
}

impl View<'_> {
    async fn run(&mut self, mut feed: Feed) -> anyhow::Result<i32> {
        let mut shown = 0;
        while self.stream.count.is_none_or(|max| shown < max) {
            let item = feed.next().await?;
            if self.show(item).await? {
                shown += 1;
            }
        }
        Ok(0)
    }

    /// Prints an item if it passes the filters; returns whether it did.
    async fn show(&mut self, item: FeedItem) -> anyhow::Result<bool> {
        let output = &self.ctx.output;
        match item {
            FeedItem::Status(status) => {
                eprintln!("{}", status_text(&status, self.stream));
                Ok(false)
            }
            FeedItem::Raw(event) => {
                output.print_line(&event)?;
                Ok(true)
            }
            FeedItem::Message { change, mut message } => {
                if (change == Change::Updated && !self.stream.all_events)
                    || (self.stream.incoming && message.is_from_me())
                {
                    return Ok(false);
                }
                let chat = self.chats.get(&message.chat_id).await;
                // The feed already filters messages by account.
                if !self.wanted(chat.as_ref(), true) {
                    return Ok(false);
                }
                crate::media::resolve_links(&self.ctx.client, [&mut *message]).await;
                if !output.is_human() {
                    output.print_line(&message_event(change_name(change), &message, chat.as_ref()))?;
                } else if let Some((transcript, ids)) = &mut self.follow {
                    print!("{}", transcript.line(&message, *ids, mark(change)));
                } else {
                    print!("{}", tail_line(change, &message, chat.as_ref()));
                }
                Ok(true)
            }
            FeedItem::MessagesDeleted { chat_id, ids } => {
                let chat = self.chats.get(&chat_id).await;
                if !self.wanted(chat.as_ref(), false) {
                    return Ok(false);
                }
                if !output.is_human() {
                    output.print_line(&chat_event("deleted", &chat_id, chat.as_ref(), Some(&ids)))?;
                } else if self.follow.is_some() {
                    println!("{}  ✗ message deleted", now());
                } else {
                    println!("{}", event_line(chat.as_ref(), &chat_id, "✗ message deleted"));
                }
                Ok(true)
            }
            FeedItem::ChatUpserted { chat_id } | FeedItem::ChatDeleted { chat_id } if !self.stream.all_events => {
                self.chats.forget(&chat_id);
                Ok(false)
            }
            FeedItem::ChatUpserted { chat_id } => {
                self.chats.forget(&chat_id);
                let chat = self.chats.get(&chat_id).await;
                self.print_chat_event("chat.updated", &chat_id, chat.as_ref())
            }
            FeedItem::ChatDeleted { chat_id } => {
                let chat = self.chats.get(&chat_id).await;
                self.chats.forget(&chat_id);
                self.print_chat_event("chat.deleted", &chat_id, chat.as_ref())
            }
        }
    }

    fn print_chat_event(&self, event: &str, chat_id: &str, chat: Option<&Chat>) -> anyhow::Result<bool> {
        if !self.wanted(chat, false) {
            return Ok(false);
        }
        if !self.ctx.output.is_human() {
            self.ctx.output.print_line(&chat_event(event, chat_id, chat, None))?;
        } else if self.follow.is_none() {
            let what = if event == "chat.deleted" {
                "chat deleted"
            } else {
                "chat updated"
            };
            println!("{}", event_line(chat, chat_id, what));
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Muted and account filters. `filtered_by_feed`: the account was already checked.
    fn wanted(&self, chat: Option<&Chat>, filtered_by_feed: bool) -> bool {
        match chat {
            Some(chat) => {
                !(self.no_muted && chat.is_muted == Some(true))
                    && (self.accounts.is_empty() || self.accounts.contains(&chat.account_id))
            }
            None => filtered_by_feed || self.accounts.is_empty(),
        }
    }
}

fn change_name(change: Change) -> &'static str {
    match change {
        Change::New => "new",
        Change::Edited => "edited",
        Change::Updated => "updated",
    }
}

fn mark(change: Change) -> &'static str {
    match change {
        Change::New => "",
        Change::Edited => "✎ ",
        Change::Updated => "· ",
    }
}

fn now() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

/// `14:32  Instagram  Alice: hi`, `14:32  WhatsApp   Family › Bob: hi`, `14:33  Signal     me → Alice: ok`.
fn tail_line(change: Change, m: &Message, chat: Option<&Chat>) -> String {
    let time = format::short_time_str(Some(&m.timestamp));
    let who = match chat {
        Some(c) if c.is_group() => format!("{} › {}", format::one_line(&c.title), format::sender_label(m)),
        Some(c) if m.is_from_me() => format!("me → {}", format::one_line(&c.title)),
        Some(c) => format::one_line(&c.title),
        None => format!("{} › {}", m.chat_id, format::sender_label(m)),
    };
    let network = chat.map_or("?", |c| c.network.as_str());
    indented(
        &format!("{time}  {network:<9}  {}{who}: {}", mark(change), message_body(m)),
        time.chars().count() + 2,
    )
}

fn event_line(chat: Option<&Chat>, chat_id: &str, what: &str) -> String {
    match chat {
        Some(c) => format!("{}  {:<9}  {}: {what}", now(), c.network, format::one_line(&c.title)),
        None => format!("{}  {:<9}  {chat_id}: {what}", now(), "?"),
    }
}

fn message_event(event: &str, m: &Message, chat: Option<&Chat>) -> Value {
    let mut value = serde_json::to_value(m).unwrap_or_default();
    if let Some(obj) = value.as_object_mut() {
        obj.insert("event".into(), event.into());
        if let Some(chat) = chat {
            obj.insert("chat".into(), chat_summary(chat));
        }
    }
    value
}

fn chat_event(event: &str, chat_id: &str, chat: Option<&Chat>, ids: Option<&[String]>) -> Value {
    let mut value = json!({"event": event, "chatID": chat_id});
    if let Some(ids) = ids {
        value["ids"] = json!(ids);
    }
    if let Some(chat) = chat {
        value["chat"] = chat_summary(chat);
    }
    value
}

/// Chats by ID, refreshed every few minutes (titles and mute state rarely change).
struct ChatCache {
    client: Client,
    chats: HashMap<String, (Instant, Option<Chat>)>,
}

impl ChatCache {
    const TTL: Duration = Duration::from_secs(300);

    fn new(client: Client) -> Self {
        Self {
            client,
            chats: HashMap::new(),
        }
    }

    fn insert(&mut self, chat: Chat) {
        self.chats.insert(chat.id.clone(), (Instant::now(), Some(chat)));
    }

    fn forget(&mut self, chat_id: &str) {
        self.chats.remove(chat_id);
    }

    /// `None` if the chat cannot be fetched; the message is still shown, with its chat ID.
    async fn get(&mut self, chat_id: &str) -> Option<Chat> {
        if let Some((at, chat)) = self.chats.get(chat_id)
            && at.elapsed() < Self::TTL
        {
            return chat.clone();
        }
        let chat = self.client.chat(chat_id, Some(0)).await.ok();
        self.chats.insert(chat_id.to_owned(), (Instant::now(), chat.clone()));
        chat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(kind: &str, title: &str) -> Chat {
        serde_json::from_value(
            json!({"id": "!c:x", "accountID": "a", "network": "WhatsApp", "title": title,
            "type": kind, "participants": {"items": [], "hasMore": false, "total": 0}, "unreadCount": 0}),
        )
        .unwrap()
    }

    fn message(text: &str, from_me: bool) -> Message {
        serde_json::from_value(json!({"id": "1", "chatID": "!c:x", "accountID": "a", "senderID": "@b",
            "senderName": "Bob", "timestamp": chrono::Utc::now().to_rfc3339(), "sortKey": "1",
            "type": "TEXT", "text": text, "isSender": from_me}))
        .unwrap()
    }

    #[test]
    fn tail_lines() {
        let time = format::short_time_str(Some(&chrono::Utc::now().to_rfc3339()));
        let single = chat("single", "Bob");
        assert_eq!(
            tail_line(Change::New, &message("hi", false), Some(&single)),
            format!("{time}  WhatsApp   Bob: hi\n")
        );
        assert_eq!(
            tail_line(Change::New, &message("ok", true), Some(&single)),
            format!("{time}  WhatsApp   me → Bob: ok\n")
        );
        assert_eq!(
            tail_line(Change::Edited, &message("a\nb", false), Some(&chat("group", "Family"))),
            format!(
                "{time}  WhatsApp   ✎ Family › Bob: a\n{}b\n",
                " ".repeat(time.chars().count() + 2)
            )
        );
        assert_eq!(
            tail_line(Change::New, &message("hi", false), None),
            format!("{time}  ?          !c:x › Bob: hi\n")
        );
    }

    #[test]
    fn json_events() {
        let c = chat("single", "Bob");
        let v = message_event("new", &message("hi", false), Some(&c));
        assert_eq!((v["event"].as_str(), v["text"].as_str()), (Some("new"), Some("hi")));
        assert_eq!(v["chat"]["title"], "Bob");
        let v = chat_event("deleted", "!c:x", None, Some(&["m1".to_owned()]));
        assert_eq!(v, json!({"event": "deleted", "chatID": "!c:x", "ids": ["m1"]}));
    }
}
