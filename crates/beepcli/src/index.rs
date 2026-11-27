//! Local SQLite copy of chats and messages, searchable offline with FTS5.
//!
//! The index is a cache: it can be deleted at any time and rebuilt with `beepcli index sync`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use beepcli_core::models::{Chat, Message};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter, types::Value as Sql};

const SCHEMA_VERSION: &str = "1";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS chats (
    id TEXT PRIMARY KEY,
    local_id TEXT,
    account_id TEXT NOT NULL,
    network TEXT NOT NULL,
    title TEXT NOT NULL,
    type TEXT NOT NULL,
    last_activity TEXT,
    is_low_priority INTEGER NOT NULL DEFAULT 0,
    json TEXT NOT NULL,
    -- Sync state: `lastActivity` when the chat was last caught up, newest stored message,
    -- where to resume fetching older messages, and whether the whole history is stored.
    synced_activity TEXT,
    newest_sort_key TEXT,
    oldest_cursor TEXT,
    complete INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS messages (
    pk INTEGER PRIMARY KEY,
    chat_id TEXT NOT NULL,
    id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    sender_id TEXT NOT NULL,
    sender_name TEXT,
    is_sender INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    sort_key TEXT NOT NULL,
    -- Space-delimited media kinds: ` image `, ` video `, ` file `, ` link `.
    media TEXT NOT NULL,
    text TEXT,
    hidden INTEGER NOT NULL,
    json TEXT NOT NULL,
    UNIQUE (chat_id, id)
);
CREATE INDEX IF NOT EXISTS messages_by_time ON messages (ts);
CREATE INDEX IF NOT EXISTS messages_by_chat ON messages (chat_id, ts);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    text, content = 'messages', content_rowid = 'pk', tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts (rowid, text) VALUES (new.pk, new.text);
END;
CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts (messages_fts, rowid, text) VALUES ('delete', old.pk, old.text);
END;
CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE OF text ON messages BEGIN
    INSERT INTO messages_fts (messages_fts, rowid, text) VALUES ('delete', old.pk, old.text);
    INSERT INTO messages_fts (rowid, text) VALUES (new.pk, new.text);
END;
";

pub struct Index {
    conn: Connection,
    path: Option<PathBuf>,
}

/// Where a chat's sync stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatState {
    pub synced_activity: Option<String>,
    pub newest_sort_key: Option<String>,
    pub oldest_cursor: Option<String>,
    pub complete: bool,
    pub messages: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender<'a> {
    Me,
    Others,
    /// A user ID, or part of a sender name.
    Named(&'a str),
}

#[derive(Debug, Default)]
pub struct Query<'a> {
    pub text: Option<&'a str>,
    pub chat_ids: Vec<String>,
    pub account_ids: Vec<String>,
    pub sender: Option<Sender<'a>>,
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    /// `any`, `image`, `video`, `file` or `link`; a message matches if it has any of them.
    pub media: Vec<&'a str>,
    /// `single` or `group`.
    pub chat_type: Option<&'a str>,
    pub include_low_priority: bool,
    pub limit: usize,
}

#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub chats: usize,
    pub synced_chats: usize,
    pub complete_chats: usize,
    pub messages: usize,
    pub oldest_message: Option<String>,
    pub newest_message: Option<String>,
    pub last_sync: Option<String>,
}

impl Index {
    /// Opens (or creates) the index at `path`, built from the API at `base_url`.
    pub fn open(path: &Path, base_url: &str) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let mut index = Self {
            conn,
            path: Some(path.to_owned()),
        };
        index.init(base_url)?;
        Ok(index)
    }

    /// Opens an existing index, failing with a hint when there is none yet.
    pub fn open_existing(path: &Path, base_url: &str) -> anyhow::Result<Self> {
        if !path.exists() {
            bail!("no local index yet: run `beepcli index sync` first");
        }
        Self::open(path, base_url)
    }

    #[cfg(test)]
    pub fn in_memory(base_url: &str) -> Self {
        let mut index = Self {
            conn: Connection::open_in_memory().unwrap(),
            path: None,
        };
        index.init(base_url).unwrap();
        index
    }

    fn init(&mut self, base_url: &str) -> anyhow::Result<()> {
        let version = self.meta("schema_version").ok().flatten();
        if let Some(v) = version.as_deref()
            && v != SCHEMA_VERSION
        {
            bail!(
                "the local index {} was created by another version of beepcli; run `beepcli index clear`, then `beepcli index sync`",
                self.describe()
            );
        }
        self.conn
            .execute_batch(SCHEMA)
            .context("cannot create the index tables")?;
        self.set_meta("schema_version", SCHEMA_VERSION)?;
        match self.meta("base_url")? {
            None => self.set_meta("base_url", base_url)?,
            Some(stored) if stored != base_url => bail!(
                "the local index {} was built from {stored}, not {base_url}; run `beepcli index clear` to start over",
                self.describe()
            ),
            Some(_) => {}
        }
        Ok(())
    }

    fn describe(&self) -> String {
        self.path
            .as_ref()
            .map(|p| format!("({})", p.display()))
            .unwrap_or_default()
    }

    pub fn meta(&self, key: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Stores chat details, keeping the sync state.
    pub fn upsert_chats(&mut self, chats: &[Chat]) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        for chat in chats {
            upsert_chat(&tx, chat)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn chat_states(&self) -> anyhow::Result<HashMap<String, ChatState>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.synced_activity, c.newest_sort_key, c.oldest_cursor, c.complete,
                    (SELECT COUNT(*) FROM messages m WHERE m.chat_id = c.id)
             FROM chats c",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                ChatState {
                    synced_activity: r.get(1)?,
                    newest_sort_key: r.get(2)?,
                    oldest_cursor: r.get(3)?,
                    complete: r.get(4)?,
                    messages: r.get::<_, i64>(5)? as usize,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    #[cfg(test)]
    pub fn chat_state(&self, chat_id: &str) -> anyhow::Result<Option<ChatState>> {
        Ok(self
            .conn
            .query_row(
                "SELECT synced_activity, newest_sort_key, oldest_cursor, complete,
                        (SELECT COUNT(*) FROM messages m WHERE m.chat_id = c.id)
                 FROM chats c WHERE id = ?1",
                [chat_id],
                |r| {
                    Ok(ChatState {
                        synced_activity: r.get(0)?,
                        newest_sort_key: r.get(1)?,
                        oldest_cursor: r.get(2)?,
                        complete: r.get(3)?,
                        messages: r.get::<_, i64>(4)? as usize,
                    })
                },
            )
            .optional()?)
    }

    pub fn has_chat(&self, chat_id: &str) -> anyhow::Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM chats WHERE id = ?1", [chat_id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn set_state(&self, chat_id: &str, state: &ChatState) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE chats SET synced_activity = ?2, newest_sort_key = ?3, oldest_cursor = ?4, complete = ?5 WHERE id = ?1",
            params![
                chat_id,
                state.synced_activity,
                state.newest_sort_key,
                state.oldest_cursor,
                state.complete
            ],
        )?;
        Ok(())
    }

    /// Inserts or updates messages; returns how many were new.
    pub fn store_messages(&mut self, messages: &[Message]) -> anyhow::Result<usize> {
        let tx = self.conn.transaction()?;
        let mut new = 0;
        {
            let mut exists = tx.prepare_cached("SELECT 1 FROM messages WHERE chat_id = ?1 AND id = ?2")?;
            let mut upsert = tx.prepare_cached(
                "INSERT INTO messages (chat_id, id, account_id, sender_id, sender_name, is_sender, ts, sort_key, media, text, hidden, json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT (chat_id, id) DO UPDATE SET
                    sender_name = excluded.sender_name, ts = excluded.ts, sort_key = excluded.sort_key,
                    media = excluded.media, text = excluded.text, hidden = excluded.hidden, json = excluded.json",
            )?;
            for m in messages {
                if !exists.exists(params![m.chat_id, m.id])? {
                    new += 1;
                }
                let hidden = m.is_deleted == Some(true) || m.is_hidden == Some(true);
                upsert.execute(params![
                    m.chat_id,
                    m.id,
                    m.account_id,
                    m.sender_id,
                    m.sender_name,
                    m.is_from_me(),
                    timestamp_ms(&m.timestamp),
                    m.sort_key,
                    media_kinds(m),
                    if hidden { None } else { m.text.as_deref() },
                    hidden,
                    serde_json::to_string(m)?,
                ])?;
            }
        }
        tx.commit()?;
        Ok(new)
    }

    pub fn delete_messages(&self, chat_id: &str, ids: &[String]) -> anyhow::Result<usize> {
        let mut stmt = self
            .conn
            .prepare_cached("DELETE FROM messages WHERE chat_id = ?1 AND id = ?2")?;
        let mut deleted = 0;
        for id in ids {
            deleted += stmt.execute(params![chat_id, id])?;
        }
        Ok(deleted)
    }

    pub fn delete_chat(&mut self, chat_id: &str) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM messages WHERE chat_id = ?1", [chat_id])?;
        tx.execute("DELETE FROM chats WHERE id = ?1", [chat_id])?;
        tx.commit()?;
        Ok(())
    }

    /// Records a live message as the newest stored one when it is.
    pub fn note_newest(&self, message: &Message) -> anyhow::Result<()> {
        let current: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT newest_sort_key FROM chats WHERE id = ?1",
                [&message.chat_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(current) = current
            && current.is_some_and(|c| is_newer(&message.sort_key, &c))
        {
            self.conn.execute(
                "UPDATE chats SET newest_sort_key = ?2 WHERE id = ?1",
                params![message.chat_id, message.sort_key],
            )?;
        }
        Ok(())
    }

    /// All indexed chats, most recent activity first.
    pub fn chats(&self) -> anyhow::Result<Vec<Chat>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM chats ORDER BY last_activity DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|json| Ok(serde_json::from_str(&json?)?)).collect()
    }

    /// Account IDs and network names seen in the index.
    pub fn accounts(&self) -> anyhow::Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT account_id, network FROM chats ORDER BY network")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Matching messages, newest first, with the chats they belong to.
    pub fn search(&self, q: &Query) -> anyhow::Result<(Vec<Message>, HashMap<String, Chat>)> {
        let mut sql = String::from("SELECT m.json, c.json FROM messages m LEFT JOIN chats c ON c.id = m.chat_id");
        let mut args: Vec<Sql> = Vec::new();
        let mut conds = vec!["m.hidden = 0".to_owned()];
        if let Some(fts) = q.text.and_then(fts_query) {
            sql.push_str(" JOIN messages_fts f ON f.rowid = m.pk");
            conds.push("messages_fts MATCH ?".into());
            args.push(Sql::Text(fts));
        }
        let mut any_of = |column: &str, values: &[String], conds: &mut Vec<String>| {
            if !values.is_empty() {
                conds.push(format!("{column} IN ({})", vec!["?"; values.len()].join(", ")));
                args.extend(values.iter().cloned().map(Sql::Text));
            }
        };
        any_of("m.chat_id", &q.chat_ids, &mut conds);
        any_of("m.account_id", &q.account_ids, &mut conds);
        match q.sender {
            Some(Sender::Me) => conds.push("m.is_sender = 1".into()),
            Some(Sender::Others) => conds.push("m.is_sender = 0".into()),
            Some(Sender::Named(name)) => {
                conds.push(r"(m.sender_id = ? OR m.sender_name LIKE ? ESCAPE '\')".into());
                args.push(Sql::Text(name.to_owned()));
                args.push(Sql::Text(format!("%{}%", escape_like(name))));
            }
            None => {}
        }
        if let Some(t) = q.after {
            conds.push("m.ts >= ?".into());
            args.push(Sql::Integer(t.timestamp_millis()));
        }
        if let Some(t) = q.before {
            conds.push("m.ts < ?".into());
            args.push(Sql::Integer(t.timestamp_millis()));
        }
        if !q.media.is_empty() {
            let alternatives: Vec<String> = q
                .media
                .iter()
                .map(|kind| match *kind {
                    "any" => "m.media != ''".to_owned(),
                    other => format!("instr(m.media, ' {other} ') > 0"),
                })
                .collect();
            conds.push(format!("({})", alternatives.join(" OR ")));
        }
        if let Some(kind) = q.chat_type {
            conds.push("c.type = ?".into());
            args.push(Sql::Text(kind.to_owned()));
        }
        if !q.include_low_priority {
            conds.push("COALESCE(c.is_low_priority, 0) = 0".into());
        }
        sql.push_str(" WHERE ");
        sql.push_str(&conds.join(" AND "));
        sql.push_str(" ORDER BY m.ts DESC, m.pk DESC LIMIT ?");
        args.push(Sql::Integer(q.limit as i64));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        let mut messages = Vec::new();
        let mut chats = HashMap::new();
        for row in rows {
            let (message, chat) = row?;
            let message: Message = serde_json::from_str(&message)?;
            if let Some(chat) = chat {
                chats
                    .entry(message.chat_id.clone())
                    .or_insert(serde_json::from_str::<Chat>(&chat)?);
            }
            messages.push(message);
        }
        Ok((messages, chats))
    }

    pub fn stats(&self) -> anyhow::Result<Stats> {
        let (chats, synced_chats, complete_chats) = self.conn.query_row(
            "SELECT COUNT(*), COUNT(synced_activity), COALESCE(SUM(complete), 0) FROM chats",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
        )?;
        let (messages, oldest, newest) =
            self.conn
                .query_row("SELECT COUNT(*), MIN(ts), MAX(ts) FROM messages", [], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    ))
                })?;
        let time = |ms: Option<i64>| {
            ms.and_then(DateTime::from_timestamp_millis)
                .map(crate::format::to_api_time)
        };
        Ok(Stats {
            chats: chats as usize,
            synced_chats: synced_chats as usize,
            complete_chats: complete_chats as usize,
            messages: messages as usize,
            oldest_message: time(oldest),
            newest_message: time(newest),
            last_sync: self.meta("last_sync")?,
        })
    }
}

fn upsert_chat(tx: &Transaction, chat: &Chat) -> anyhow::Result<()> {
    let mut stored = chat.clone();
    stored.preview = None;
    tx.prepare_cached(
        "INSERT INTO chats (id, local_id, account_id, network, title, type, last_activity, is_low_priority, json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (id) DO UPDATE SET
            local_id = excluded.local_id, account_id = excluded.account_id, network = excluded.network,
            title = excluded.title, type = excluded.type, last_activity = excluded.last_activity,
            is_low_priority = excluded.is_low_priority, json = excluded.json",
    )?
    .execute(params![
        chat.id,
        chat.local_chat_id,
        chat.account_id,
        chat.network,
        chat.title,
        chat.kind,
        chat.last_activity,
        chat.is_low_priority == Some(true),
        serde_json::to_string(&stored)?,
    ])?;
    Ok(())
}

/// Turns what the user typed into a safe FTS5 query: every word must appear, as a word prefix.
/// `None` when there is nothing to search for.
pub fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

fn escape_like(s: &str) -> String {
    s.replace('\\', r"\\").replace('%', r"\%").replace('_', r"\_")
}

fn timestamp_ms(s: &str) -> i64 {
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.timestamp_millis())
        .unwrap_or_default()
}

fn media_kinds(m: &Message) -> String {
    let mut kinds: Vec<&str> = m
        .attachments
        .iter()
        .map(|a| match a.kind.as_str() {
            "img" => "image",
            "video" => "video",
            _ => "file",
        })
        .collect();
    if m.text
        .as_deref()
        .is_some_and(|t| t.contains("http://") || t.contains("https://"))
    {
        kinds.push("link");
    }
    kinds.sort_unstable();
    kinds.dedup();
    if kinds.is_empty() {
        String::new()
    } else {
        format!(" {} ", kinds.join(" "))
    }
}

/// Compares sort keys numerically when possible.
pub fn is_newer(a: &str, b: &str) -> bool {
    match (a.parse::<i128>(), b.parse::<i128>()) {
        (Ok(x), Ok(y)) => x > y,
        _ => a > b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub fn chat(id: &str, title: &str, kind: &str) -> Chat {
        serde_json::from_value(json!({
            "id": id, "localChatID": id.trim_start_matches('!'), "accountID": "signal", "network": "Signal",
            "title": title, "type": kind, "lastActivity": "2026-11-20T10:00:00.000Z", "unreadCount": 0,
            "participants": {"items": [], "hasMore": false, "total": 0}
        }))
        .unwrap()
    }

    pub fn message(chat: &str, id: &str, sort_key: u64, from_me: bool, text: &str) -> Message {
        serde_json::from_value(json!({
            "id": id, "chatID": chat, "accountID": "signal", "senderID": if from_me { "@me" } else { "@ana" },
            "senderName": if from_me { "Me" } else { "Ana Lopez" }, "isSender": from_me,
            "timestamp": format!("2026-11-{:02}T10:00:00.000Z", sort_key), "sortKey": sort_key.to_string(), "text": text
        }))
        .unwrap()
    }

    fn sample() -> Index {
        let mut index = Index::in_memory("http://localhost:23373");
        index
            .upsert_chats(&[chat("!a", "Ana", "single"), chat("!g", "Climbing", "group")])
            .unwrap();
        index
            .store_messages(&[
                message("!a", "1", 1, false, "On se voit à l'été prochain ?"),
                message("!a", "2", 2, true, "Oui, voici le lien https://example.org"),
                message("!g", "3", 3, false, "Session d'escalade samedi"),
            ])
            .unwrap();
        index
    }

    fn texts(index: &Index, q: &Query) -> Vec<String> {
        let (messages, _) = index.search(q).unwrap();
        messages.into_iter().map(|m| m.text.unwrap_or_default()).collect()
    }

    fn query(text: &str) -> Query<'_> {
        Query {
            text: Some(text),
            limit: 20,
            ..Default::default()
        }
    }

    #[test]
    fn builds_safe_prefix_queries() {
        assert_eq!(fts_query("hello wor").as_deref(), Some(r#""hello"* "wor"*"#));
        assert_eq!(
            fts_query(r#"say "hi" OR NOT"#).as_deref(),
            Some(r#""say"* """hi"""* "OR"* "NOT"*"#)
        );
        assert_eq!(fts_query("  - * "), None);
    }

    #[test]
    fn searches_words_by_prefix_ignoring_accents_and_case() {
        let index = sample();
        assert_eq!(texts(&index, &query("ETE proch")), ["On se voit à l'été prochain ?"]);
        assert_eq!(texts(&index, &query("escal")), ["Session d'escalade samedi"]);
        assert!(texts(&index, &query("absent")).is_empty());
        // Newest first without a query.
        let all = Query {
            limit: 20,
            ..Default::default()
        };
        assert_eq!(texts(&index, &all).len(), 3);
        assert!(texts(&index, &all)[0].starts_with("Session"));
    }

    #[test]
    fn filters_by_chat_sender_date_media_and_type() {
        let index = sample();
        let mut q = query("");
        q.text = None;
        q.chat_ids = vec!["!a".into()];
        assert_eq!(texts(&index, &q).len(), 2);
        q.sender = Some(Sender::Me);
        assert_eq!(texts(&index, &q), ["Oui, voici le lien https://example.org"]);
        q.sender = Some(Sender::Named("ana lo"));
        assert_eq!(texts(&index, &q), ["On se voit à l'été prochain ?"]);
        q.sender = None;
        q.media = vec!["link"];
        assert_eq!(texts(&index, &q).len(), 1);
        q.media.clear();
        q.chat_ids.clear();
        q.after = Some("2026-11-02T00:00:00Z".parse().unwrap());
        assert_eq!(texts(&index, &q).len(), 2);
        q.chat_type = Some("group");
        assert_eq!(texts(&index, &q), ["Session d'escalade samedi"]);
    }

    #[test]
    fn updates_edits_and_deletions_in_the_full_text_index() {
        let mut index = sample();
        let mut edited = message("!g", "3", 3, false, "Session de bloc dimanche");
        assert_eq!(index.store_messages(std::slice::from_ref(&edited)).unwrap(), 0);
        assert!(texts(&index, &query("escalade")).is_empty());
        assert_eq!(texts(&index, &query("bloc")).len(), 1);

        edited.is_deleted = Some(true);
        index.store_messages(&[edited]).unwrap();
        assert!(texts(&index, &query("bloc")).is_empty());

        index.delete_messages("!a", &["1".into()]).unwrap();
        assert!(texts(&index, &query("ete")).is_empty());
        index.delete_chat("!a").unwrap();
        assert_eq!(index.stats().unwrap().messages, 1);
        assert_eq!(index.stats().unwrap().chats, 1);
    }

    #[test]
    fn keeps_the_sync_state_when_chat_details_change() {
        let mut index = sample();
        let state = ChatState {
            synced_activity: Some("x".into()),
            newest_sort_key: Some("2".into()),
            oldest_cursor: Some("c".into()),
            complete: false,
            messages: 0,
        };
        index.set_state("!a", &state).unwrap();
        index.upsert_chats(&[chat("!a", "Ana L.", "single")]).unwrap();
        let stored = index.chat_state("!a").unwrap().unwrap();
        assert_eq!(stored.newest_sort_key.as_deref(), Some("2"));
        assert_eq!(stored.messages, 2);

        index.note_newest(&message("!a", "9", 10, false, "x")).unwrap();
        assert_eq!(
            index.chat_state("!a").unwrap().unwrap().newest_sort_key.as_deref(),
            Some("10")
        );
        index.note_newest(&message("!a", "0", 1, false, "x")).unwrap();
        assert_eq!(
            index.chat_state("!a").unwrap().unwrap().newest_sort_key.as_deref(),
            Some("10")
        );
    }

    #[test]
    fn refuses_an_index_built_from_another_api() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        drop(Index::open(&path, "http://localhost:23373").unwrap());
        assert!(Index::open(&path, "http://localhost:23373").is_ok());
        let err = Index::open(&path, "http://other:1").err().unwrap().to_string();
        assert!(err.contains("index clear"), "{err}");
    }

    #[test]
    fn compares_sort_keys_numerically() {
        assert!(is_newer("10", "9"));
        assert!(!is_newer("9", "10"));
        assert!(is_newer("-7", "-81"));
        assert!(is_newer("3", "-1"));
    }
}
