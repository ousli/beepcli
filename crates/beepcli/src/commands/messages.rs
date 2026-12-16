use std::collections::{BTreeMap, HashMap, HashSet};

use beepcli_core::models::{Chat, Message};
use beepcli_core::{Cursor, MessageSearch, paginate};
use chrono::Utc;
use serde_json::Value;

use crate::cli::MessagesSearchArgs;
use crate::context::Context;
use crate::format::{self, Table, truncate};
use crate::media;
use crate::resolve::{self, OnDuplicate};

/// The API caps message search pages at 20.
const SEARCH_PAGE: usize = 20;

pub async fn list(ctx: &Context, chat: &str, limit: usize, ids: bool) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let chat = resolve::chat(client, chat, OnDuplicate::MostRecent).await?;
    let mut messages = paginate(limit, |cursor| {
        let id = chat.id.as_str();
        async move { client.list_messages(id, &cursor).await }
    })
    .await?;
    sort_chronologically(&mut messages);
    let skip = messages.len().saturating_sub(limit);
    messages.drain(..skip);
    media::resolve_links(client, &mut messages).await;

    if !ctx.output.is_human() {
        ctx.output.print(&messages)?;
    } else {
        print!("{}", render_conversation(&chat, &messages, ids));
    }
    Ok(0)
}

pub async fn search(ctx: &Context, args: MessagesSearchArgs) -> anyhow::Result<i32> {
    if args.local {
        return crate::commands::index::search_messages(ctx, &args).await;
    }
    let client = &ctx.client;
    let mut chat_ids = Vec::new();
    for input in &args.chats {
        chat_ids.push(resolve::chat(client, input, OnDuplicate::MostRecent).await?.id);
    }
    let now = Utc::now();
    let date = |arg: &Option<String>| -> anyhow::Result<Option<String>> {
        arg.as_deref()
            .map(|d| format::parse_date_arg(d, now).map(format::to_api_time))
            .transpose()
    };
    let search = MessageSearch {
        query: args.query.clone().filter(|q| !q.trim().is_empty()),
        chat_ids,
        account_ids: resolve::account_filter(client, &args.filter.accounts).await?,
        chat_type: args.kind.map(|k| k.as_api().to_owned()),
        media_types: args.media.iter().map(|m| m.as_api().to_owned()).collect(),
        sender: args.sender.clone(),
        date_after: date(&args.after)?,
        date_before: date(&args.before)?,
        exclude_low_priority: args.low_priority.then_some(false),
        include_muted: None,
        limit: Some(args.limit.clamp(1, SEARCH_PAGE) as u32),
    };

    let mut messages = Vec::new();
    let mut seen = HashSet::new();
    let mut chats: HashMap<String, Chat> = HashMap::new();
    let mut cursor = Cursor::default();
    loop {
        let page = client.search_messages(&search, &cursor).await?;
        let before = messages.len();
        messages.extend(page.page.items.into_iter().filter(|m| seen.insert(m.id.clone())));
        chats.extend(page.chats);
        if messages.len() >= args.limit || !page.page.has_more || messages.len() == before {
            break;
        }
        match page.page.oldest_cursor {
            Some(next) if cursor.cursor.as_deref() != Some(next.as_str()) => cursor = Cursor::before(next),
            _ => break,
        }
    }
    messages.truncate(args.limit);
    media::resolve_links(client, &mut messages).await;
    print_search(ctx, &messages, &chats)?;
    Ok(0)
}

/// Prints search results: a table, or JSON messages each with a `chat` summary.
pub fn print_search(ctx: &Context, messages: &[Message], chats: &HashMap<String, Chat>) -> anyhow::Result<()> {
    if !ctx.output.is_human() {
        ctx.output.print(&with_chats(messages, chats)?)?;
    } else if messages.is_empty() {
        println!("No matching messages.");
    } else {
        print!("{}", search_table(messages, chats));
    }
    Ok(())
}

/// Sorts by `sortKey` (numeric when possible), then timestamp.
pub fn sort_chronologically(messages: &mut [Message]) {
    messages.sort_by(|a, b| {
        let key = |m: &Message| (m.sort_key.parse::<u128>().ok(), m.timestamp.clone());
        match (key(a), key(b)) {
            ((Some(x), _), (Some(y), _)) => x.cmp(&y),
            ((_, x), (_, y)) => x.cmp(&y),
        }
    });
}

/// Search results as JSON, each message with a `chat` summary (id, title, network, type).
pub fn with_chats(messages: &[Message], chats: &HashMap<String, Chat>) -> anyhow::Result<Vec<Value>> {
    messages
        .iter()
        .map(|m| {
            let mut v = serde_json::to_value(m)?;
            if let (Some(obj), Some(chat)) = (v.as_object_mut(), chats.get(&m.chat_id)) {
                obj.insert("chat".into(), chat_summary(chat));
            }
            Ok(v)
        })
        .collect()
}

/// The chat fields added to messages in JSON output.
pub fn chat_summary(chat: &Chat) -> Value {
    serde_json::json!({
        "id": chat.id,
        "localChatID": chat.local_chat_id,
        "title": chat.title,
        "network": chat.network,
        "type": chat.kind,
    })
}

pub fn search_table(messages: &[Message], chats: &HashMap<String, Chat>) -> String {
    let mut table = Table::new(&["TIME", "CHAT", "SENDER", "MESSAGE"]);
    for m in messages {
        let chat = chats
            .get(&m.chat_id)
            .map(|c| format!("{} ({})", format::one_line(&c.title), c.network))
            .unwrap_or_else(|| m.chat_id.clone());
        table.row(vec![
            format::short_time_str(Some(&m.timestamp)),
            truncate(&chat, 32),
            truncate(format::sender_label(m), 20),
            format::summary_with_links(m, 70),
        ]);
    }
    table.render()
}

/// Chat transcript with a header per day; multi-line messages stay indented.
pub fn render_conversation(chat: &Chat, messages: &[Message], ids: bool) -> String {
    let mut out = format!("{} · {}\n", chat.title, chat.network);
    if messages.is_empty() {
        out.push_str("No messages.\n");
        return out;
    }
    let mut transcript = Transcript::default();
    for m in messages {
        out.push_str(&transcript.line(m, ids, ""));
    }
    out
}

/// Renders messages one by one, adding a header whenever the day changes.
#[derive(Default)]
pub struct Transcript {
    day: Option<chrono::NaiveDate>,
}

impl Transcript {
    /// `HH:MM  sender: text`, preceded by a day header if needed. `mark` goes before the sender.
    pub fn line(&mut self, m: &Message, ids: bool, mark: &str) -> String {
        let mut out = String::new();
        let time = format::parse_time(&m.timestamp);
        let this_day = time.map(|t| t.date_naive());
        if this_day != self.day {
            self.day = this_day;
            let label = time.map(|t| t.format("%A %-d %B %Y").to_string()).unwrap_or_default();
            out.push_str(&format!("\n── {label} ──\n"));
        }
        let mut prefix = time
            .map(|t| t.format("%H:%M").to_string())
            .unwrap_or_else(|| "--:--".into());
        if ids {
            prefix.push_str(&format!(" [{}]", m.id));
        }
        let body = message_body(m);
        out.push_str(&indented(
            &format!("{prefix}  {mark}{}: {body}", format::sender_label(m)),
            prefix.chars().count() + 2,
        ));
        out
    }
}

/// Indents every line after the first by `width` spaces and ends with a newline.
pub fn indented(text: &str, width: usize) -> String {
    let mut lines = text.lines();
    let mut out = lines.next().unwrap_or("").to_owned();
    for line in lines {
        out.push('\n');
        out.push_str(&" ".repeat(width));
        out.push_str(line);
    }
    out.push('\n');
    out
}

/// Text of a message, after `[image] LINK` for each file.
pub fn message_body(m: &Message) -> String {
    let deleted = m.is_deleted == Some(true);
    let text = m.text.as_deref().map(str::trim).filter(|t| !deleted && !t.is_empty());
    let mut body = if deleted || m.attachments.is_empty() {
        text.map_or_else(|| format::message_summary(m), str::to_owned)
    } else {
        let mut parts: Vec<String> = m
            .attachments
            .iter()
            .map(|a| match a.source() {
                Some(link) => format!("{} {link}", format::attachment_label(a)),
                None => format::attachment_label(a),
            })
            .collect();
        parts.extend(text.map(str::to_owned));
        parts.join(" ")
    };
    if m.edited_timestamp.is_some() && m.is_deleted != Some(true) {
        body.push_str(" (edited)");
    }
    if !m.reactions.is_empty() {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for r in &m.reactions {
            *counts.entry(r.reaction_key.as_str()).or_default() += 1;
        }
        let list: Vec<String> = counts
            .into_iter()
            .map(|(k, n)| if n > 1 { format!("{k} {n}") } else { k.to_owned() })
            .collect();
        body.push_str(&format!("  [{}]", list.join(", ")));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(id: &str, sort: &str, ts: &str, extra: Value) -> Message {
        let mut v = json!({"id": id, "chatID": "!c:x", "accountID": "a", "senderID": "@bob:x",
                           "senderName": "Bob", "timestamp": ts, "sortKey": sort});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn chat() -> Chat {
        serde_json::from_value(
            json!({"id": "!c:x", "accountID": "a", "network": "Signal", "title": "Bob",
                                      "type": "single", "unreadCount": 0}),
        )
        .unwrap()
    }

    #[test]
    fn sorts_by_numeric_sort_key() {
        let mut ms = vec![
            msg("b", "100", "2026-01-01T10:00:00Z", json!({})),
            msg("a", "99", "2026-01-01T09:00:00Z", json!({})),
        ];
        sort_chronologically(&mut ms);
        assert_eq!(ms[0].id, "a");
    }

    #[test]
    fn conversation_groups_by_day_and_indents() {
        let ms = vec![
            msg("1", "1", "2026-01-01T10:00:00Z", json!({"text": "hello\nworld"})),
            msg(
                "2",
                "2",
                "2026-01-03T10:00:00Z",
                json!({"text": "hi", "isSender": true,
                "reactions": [{"id": "r1", "reactionKey": "👍", "participantID": "p"},
                              {"id": "r2", "reactionKey": "👍", "participantID": "q"}]}),
            ),
            msg(
                "3",
                "3",
                "2026-01-03T10:05:00Z",
                json!({"attachments": [{"type": "img", "srcURL": "file:///m/a.jpg"},
                                        {"type": "audio", "isVoiceNote": true, "id": "mxc://x/v"}],
                        "text": "look\nhere"}),
            ),
        ];
        let out = render_conversation(&chat(), &ms, true);
        assert_eq!(out.matches("── ").count(), 2, "{out}");
        assert!(out.contains(" [1]  Bob: hello\n"), "{out}");
        assert!(
            out.contains("\n             world\n") || out.contains("  world\n"),
            "{out}"
        );
        assert!(out.contains("me: hi  [👍 2]"), "{out}");
        assert!(
            out.contains("Bob: [image] file:///m/a.jpg [voice note] mxc://x/v look\n"),
            "{out}"
        );
    }

    #[test]
    fn search_json_includes_chat_summary() {
        let ms = vec![msg("1", "1", "2026-01-01T10:00:00Z", json!({"text": "x"}))];
        let chats = HashMap::from([("!c:x".to_owned(), chat())]);
        let out = with_chats(&ms, &chats).unwrap();
        assert_eq!(out[0]["chat"]["title"], "Bob");
        assert_eq!(out[0]["chat"]["network"], "Signal");
        assert_eq!(out[0]["text"], "x");
    }
}
