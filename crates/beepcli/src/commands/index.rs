//! `beepcli index …` and `--local` searches: a SQLite copy of chats and messages.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use beepcli_core::models::Chat;
use beepcli_core::{ChatSearch, Client, Cursor, Error, Feed, FeedItem, FeedOptions, Subscription, Transport, paginate};
use chrono::Utc;
use futures_util::{StreamExt, stream};
use serde_json::json;

use crate::cli::{IndexSyncArgs, MessagesSearchArgs};
use crate::commands::chats::{chats_table, sort_recent};
use crate::commands::messages::{print_search, search_table, with_chats};
use crate::context::Context;
use crate::format::{self, truncate};
use crate::index::{self, ChatState, Index, Query, Sender};
use crate::resolve::{self, OnDuplicate, fold};
use crate::{config, output::Output};

const CHAT_PAGE: u32 = 200;

pub fn index_path() -> anyhow::Result<PathBuf> {
    config::data_dir(|name| std::env::var(name).ok())
        .map(|dir| dir.join("index.sqlite"))
        .ok_or_else(|| anyhow!("cannot find a data directory for the index; set BEEPCLI_DATA_DIR"))
}

pub async fn sync(ctx: &Context, args: IndexSyncArgs) -> anyhow::Result<i32> {
    let mut index = Index::open(&index_path()?, ctx.client.base_url())?;
    let chats = chats_to_sync(&ctx.client, &args).await?;
    let report = run_sync(&ctx.client, &mut index, chats, &args, show_progress(&ctx.output)).await?;
    print_report(ctx, &index, &report)?;
    Ok(if report.failed.is_empty() { 0 } else { 1 })
}

pub async fn watch(ctx: &Context, args: IndexSyncArgs, poll: bool, poll_interval: f64) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let mut index = Index::open(&index_path()?, client.base_url())?;
    let chats = chats_to_sync(client, &args).await?;
    let subscription = if args.chats.is_empty() {
        Subscription::All
    } else {
        Subscription::Chats(chats.iter().map(|c| c.id.clone()).collect())
    };
    let mut opts = FeedOptions::new(subscription);
    opts.account_ids = resolve::account_filter(client, &args.filter.accounts).await?;
    opts.transport = if poll { Transport::Polling } else { Transport::Auto };
    opts.poll_interval = Duration::from_secs_f64(poll_interval);
    // Started before the sync so that nothing arriving meanwhile is missed.
    let mut feed = Feed::start(client.clone(), opts.clone()).await?;

    let report = run_sync(client, &mut index, chats, &args, show_progress(&ctx.output)).await?;
    print_report(ctx, &index, &report)?;
    let terminal = std::io::stderr().is_terminal();
    eprintln!("Keeping the index up to date… (Ctrl-C to stop)");

    let mut updates = 0usize;
    loop {
        let item = feed.next().await?;
        let changed = match item {
            FeedItem::Status(status) => {
                if terminal {
                    eprint!("\r\x1b[2K");
                }
                eprintln!("{}", status_text(&status, poll_interval));
                false
            }
            FeedItem::Raw(_) => false,
            item => apply(client, &mut index, item, &opts.account_ids).await?,
        };
        if changed {
            updates += 1;
            if terminal {
                eprint!("\r\x1b[2K{updates} update{} since the sync", plural(updates));
                let _ = std::io::stderr().flush();
            }
        }
    }
}

/// Applies a live change to the index; returns whether something changed.
async fn apply(client: &Client, index: &mut Index, item: FeedItem, accounts: &[String]) -> anyhow::Result<bool> {
    match item {
        FeedItem::Message { message, .. } => {
            if !accounts.is_empty() && !accounts.contains(&message.account_id) {
                return Ok(false);
            }
            if !index.has_chat(&message.chat_id)? {
                fetch_chat(client, index, &message.chat_id).await?;
            }
            index.store_messages(std::slice::from_ref(&message))?;
            index.note_newest(&message)?;
            Ok(true)
        }
        FeedItem::MessagesDeleted { chat_id, ids } => Ok(index.delete_messages(&chat_id, &ids)? > 0),
        FeedItem::ChatUpserted { chat_id } => fetch_chat(client, index, &chat_id).await,
        FeedItem::ChatDeleted { chat_id } => {
            index.delete_chat(&chat_id)?;
            Ok(true)
        }
        FeedItem::Status(_) | FeedItem::Raw(_) => Ok(false),
    }
}

async fn fetch_chat(client: &Client, index: &mut Index, chat_id: &str) -> anyhow::Result<bool> {
    match client.chat(chat_id, None).await {
        Ok(chat) => {
            index.upsert_chats(&[chat])?;
            Ok(true)
        }
        Err(e) if is_fatal(&e) => Err(e.into()),
        Err(e) => {
            eprintln!("\nwarning: cannot fetch chat {chat_id}: {e}");
            Ok(false)
        }
    }
}

fn status_text(status: &beepcli_core::Status, poll_interval: f64) -> String {
    use beepcli_core::Status;
    match status {
        Status::Polling { reason } => format!("{reason}; polling every {poll_interval}s instead."),
        Status::Disconnected { reason } => format!("Connection lost ({reason}); reconnecting…"),
        Status::Reconnected { recovered } => format!("Reconnected; {recovered} message(s) caught up."),
    }
}

pub fn status(ctx: &Context) -> anyhow::Result<i32> {
    let path = index_path()?;
    if !path.exists() {
        if ctx.output.is_human() {
            println!(
                "No local index yet ({}). Create it with `beepcli index sync`.",
                path.display()
            );
        } else {
            ctx.output.print(&json!({ "path": path, "exists": false }))?;
        }
        return Ok(0);
    }
    let index = Index::open(&path, ctx.client.base_url())?;
    let stats = index.stats()?;
    let size = file_size(&path);
    if !ctx.output.is_human() {
        let mut value = serde_json::to_value(&stats)?;
        value["path"] = json!(path);
        value["exists"] = json!(true);
        value["sizeBytes"] = json!(size);
        ctx.output.print(&value)?;
        return Ok(0);
    }
    let time = |t: &Option<String>| {
        t.as_deref()
            .map(|t| format::short_time_str(Some(t)))
            .unwrap_or("-".into())
    };
    println!("Path:      {}", path.display());
    println!("Size:      {}", human_size(size));
    println!(
        "Chats:     {} ({} synced, {} with their whole history)",
        stats.chats, stats.synced_chats, stats.complete_chats
    );
    println!(
        "Messages:  {} (from {} to {})",
        stats.messages,
        time(&stats.oldest_message),
        time(&stats.newest_message)
    );
    println!("Last sync: {}", time(&stats.last_sync));
    Ok(0)
}

pub fn clear(ctx: &Context) -> anyhow::Result<i32> {
    let path = index_path()?;
    let mut removed = false;
    for suffix in ["", "-wal", "-shm"] {
        let file = PathBuf::from(format!("{}{suffix}", path.display()));
        match std::fs::remove_file(&file) {
            Ok(()) => removed |= suffix.is_empty(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow!(e).context(format!("cannot delete {}", file.display()))),
        }
    }
    if ctx.output.is_human() {
        if removed {
            println!("Deleted the local index ({}).", path.display());
        } else {
            println!("There is no local index ({}).", path.display());
        }
    } else {
        ctx.output.print(&json!({ "path": path, "deleted": removed }))?;
    }
    Ok(0)
}

/// `messages search --local`.
pub async fn search_messages(ctx: &Context, args: &MessagesSearchArgs) -> anyhow::Result<i32> {
    let index = Index::open_existing(&index_path()?, ctx.client.base_url())?;
    let chats = if args.chats.is_empty() {
        Vec::new()
    } else {
        index.chats()?
    };
    let chat_ids = args
        .chats
        .iter()
        .map(|input| resolve_local(&chats, input).map(|c| c.id.clone()))
        .collect::<anyhow::Result<_>>()?;
    let now = Utc::now();
    let date = |arg: &Option<String>| arg.as_deref().map(|d| format::parse_date_arg(d, now)).transpose();
    let query = Query {
        text: args.query.as_deref(),
        chat_ids,
        account_ids: local_account_ids(&index, &args.filter.accounts)?,
        sender: args.sender.as_deref().map(|s| match s {
            "me" => Sender::Me,
            "others" => Sender::Others,
            other => Sender::Named(other),
        }),
        after: date(&args.after)?,
        before: date(&args.before)?,
        media: args.media.iter().map(|m| m.as_api()).collect(),
        chat_type: args.kind.map(|k| k.as_api()),
        include_low_priority: args.low_priority,
        limit: args.limit,
    };
    let (mut messages, chats) = index.search(&query)?;
    drop(index);
    crate::media::resolve_links(&ctx.client, &mut messages).await;
    print_search(ctx, &messages, &chats)?;
    Ok(0)
}

/// `search --local`: chats whose title matches, and messages containing the words.
pub async fn unified(ctx: &Context, query: &str) -> anyhow::Result<i32> {
    const LIMIT: usize = 20;
    let index = Index::open_existing(&index_path()?, ctx.client.base_url())?;
    let wanted = fold(query.trim());
    let chats: Vec<Chat> = index
        .chats()?
        .into_iter()
        .filter(|c| !wanted.is_empty() && fold(&c.title).contains(&wanted))
        .take(LIMIT)
        .collect();
    let (mut messages, message_chats) = if index::fts_query(query).is_some() {
        index.search(&Query {
            text: Some(query),
            include_low_priority: true,
            limit: LIMIT,
            ..Default::default()
        })?
    } else {
        Default::default()
    };
    drop(index);
    crate::media::resolve_links(&ctx.client, &mut messages).await;
    if !ctx.output.is_human() {
        ctx.output
            .print(&json!({ "chats": chats, "messages": with_chats(&messages, &message_chats)? }))?;
        return Ok(0);
    }
    if !chats.is_empty() {
        println!("Chats\n{}", chats_table(&chats));
    }
    if !messages.is_empty() {
        println!("Messages\n{}", search_table(&messages, &message_chats).trim_end());
    }
    if chats.is_empty() && messages.is_empty() {
        println!("Nothing found in the local index.");
    }
    Ok(0)
}

/// Finds a chat in the index by ID, local ID, exact title, or part of a title.
fn resolve_local<'a>(chats: &'a [Chat], input: &str) -> anyhow::Result<&'a Chat> {
    let input = input.trim();
    if let Some(chat) = chats
        .iter()
        .find(|c| c.id == input || c.local_chat_id.as_deref() == Some(input))
    {
        return Ok(chat);
    }
    let wanted = fold(input);
    let exact: Vec<&Chat> = chats.iter().filter(|c| fold(&c.title) == wanted).collect();
    if let Some(first) = exact.first() {
        if exact.len() > 1 {
            eprintln!(
                "note: {} chats are named `{}`; using the most recent ({}, {}). Pass an ID to choose another.",
                exact.len(),
                first.title,
                first.short_id(),
                first.network
            );
        }
        return Ok(first);
    }
    let partial: Vec<&Chat> = chats.iter().filter(|c| fold(&c.title).contains(&wanted)).collect();
    match partial.as_slice() {
        [] => bail!("no chat in the local index matches `{input}`"),
        [one] => Ok(one),
        many => {
            let lines: Vec<String> = many
                .iter()
                .take(10)
                .map(|c| format!("  {} · {} · {}", c.short_id(), c.network, c.title))
                .collect();
            bail!(
                "`{input}` matches {} chats; use a longer title or an ID:\n{}",
                many.len(),
                lines.join("\n")
            )
        }
    }
}

fn local_account_ids(index: &Index, inputs: &[String]) -> anyhow::Result<Vec<String>> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let accounts = index.accounts()?;
    let mut ids = Vec::new();
    for input in inputs {
        let matched: Vec<&String> = accounts
            .iter()
            .filter(|(id, network)| id == input || network.eq_ignore_ascii_case(input))
            .map(|(id, _)| id)
            .collect();
        if matched.is_empty() {
            let known: Vec<String> = accounts.iter().map(|(id, n)| format!("{n} ({id})")).collect();
            bail!("no account `{input}` in the local index; known: {}", known.join(", "));
        }
        for id in matched {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    Ok(ids)
}

async fn chats_to_sync(client: &Client, args: &IndexSyncArgs) -> anyhow::Result<Vec<Chat>> {
    if !args.chats.is_empty() {
        let mut chats = Vec::new();
        for input in &args.chats {
            chats.push(resolve::chat(client, input, OnDuplicate::MostRecent).await?);
        }
        return Ok(chats);
    }
    // Without an inbox filter, the search returns every chat, archived and low-priority included.
    let search = ChatSearch {
        account_ids: resolve::account_filter(client, &args.filter.accounts).await?,
        limit: Some(CHAT_PAGE),
        ..Default::default()
    };
    let mut chats = paginate(usize::MAX, |cursor| {
        let search = &search;
        async move { client.search_chats(search, &cursor).await }
    })
    .await?;
    sort_recent(&mut chats);
    Ok(chats)
}

#[derive(Debug, Default)]
struct Report {
    chats: usize,
    new_messages: usize,
    failed: Vec<(String, String)>,
    elapsed: Duration,
}

async fn run_sync(
    client: &Client,
    index: &mut Index,
    chats: Vec<Chat>,
    args: &IndexSyncArgs,
    progress: bool,
) -> anyhow::Result<Report> {
    let started = Instant::now();
    index.upsert_chats(&chats)?;
    let mut states = index.chat_states()?;
    let depth = if args.full { usize::MAX } else { args.depth };
    let work: Vec<(Chat, ChatState)> = chats
        .into_iter()
        .filter_map(|chat| {
            let state = states.remove(&chat.id).unwrap_or_default();
            needs_sync(&chat, &state, depth).then_some((chat, state))
        })
        .collect();
    let total = work.len();
    let index = Mutex::new(index);
    let mut report = Report::default();
    {
        let index = &index;
        let mut results = stream::iter(work)
            .map(|(chat, state)| async move {
                let result = sync_chat(client, index, &chat, state, depth).await;
                (chat, result)
            })
            .buffer_unordered(args.jobs.into());
        let mut done = 0;
        while let Some((chat, result)) = results.next().await {
            done += 1;
            match result {
                Ok(new) => {
                    report.chats += 1;
                    report.new_messages += new;
                }
                Err(e) if e.downcast_ref::<Error>().is_some_and(is_fatal) => {
                    if progress {
                        eprint!("\r\x1b[2K");
                    }
                    return Err(e.context("sync interrupted (what was fetched is kept; run it again to resume)"));
                }
                Err(e) => report.failed.push((chat.title.clone(), format!("{e:#}"))),
            }
            if progress {
                eprint!(
                    "\r\x1b[2K[{done}/{total}] {} new message{} · {}",
                    report.new_messages,
                    plural(report.new_messages),
                    truncate(&format::one_line(&chat.title), 40)
                );
                let _ = std::io::stderr().flush();
            }
        }
        if progress && total > 0 {
            eprint!("\r\x1b[2K");
        }
    }
    let index = index.into_inner().unwrap_or_else(|e| e.into_inner());
    index.set_meta("last_sync", &format::to_api_time(Utc::now()))?;
    report.elapsed = started.elapsed();
    Ok(report)
}

/// Whether the chat has new activity, or fewer stored messages than wanted.
fn needs_sync(chat: &Chat, state: &ChatState, depth: usize) -> bool {
    let activity = chat.last_activity.as_deref().unwrap_or_default();
    state.synced_activity.as_deref() != Some(activity)
        || (!state.complete && state.oldest_cursor.is_some() && state.messages < depth)
}

/// Fetches the messages newer than the newest stored one, then older ones until `depth`.
/// The state is saved after each step, so an interrupted sync resumes without gaps.
async fn sync_chat(
    client: &Client,
    index: &Mutex<&mut Index>,
    chat: &Chat,
    mut state: ChatState,
    depth: usize,
) -> anyhow::Result<usize> {
    let lock = || index.lock().unwrap_or_else(|e| e.into_inner());
    let activity = chat.last_activity.clone().unwrap_or_default();
    let mut new = 0;

    if state.synced_activity.as_deref() != Some(activity.as_str()) {
        let marker = state.newest_sort_key.clone();
        let mut newest = marker.clone();
        let mut cursor = Cursor::default();
        loop {
            let page = client.list_messages(&chat.id, &cursor).await?;
            new += lock().store_messages(&page.items)?;
            for m in &page.items {
                if newest.as_deref().is_none_or(|n| index::is_newer(&m.sort_key, n)) {
                    newest = Some(m.sort_key.clone());
                }
            }
            let Some(marker) = &marker else {
                // First messages of this chat: older ones are fetched below.
                state.oldest_cursor = page.oldest_cursor.clone();
                state.complete = !page.has_more || page.items.is_empty() || page.oldest_cursor.is_none();
                break;
            };
            if page.items.iter().any(|m| !index::is_newer(&m.sort_key, marker)) {
                break;
            }
            match page.oldest_cursor {
                Some(next) if page.has_more && !page.items.is_empty() => cursor = Cursor::before(next),
                _ => {
                    // Went back to the start of the chat without meeting the stored messages.
                    state.oldest_cursor = None;
                    state.complete = true;
                    break;
                }
            }
        }
        state.newest_sort_key = newest;
        state.synced_activity = Some(activity);
        lock().set_state(&chat.id, &state)?;
    }

    while !state.complete && state.messages + new < depth {
        let Some(oldest) = state.oldest_cursor.clone() else {
            break;
        };
        let page = client.list_messages(&chat.id, &Cursor::before(oldest)).await?;
        new += lock().store_messages(&page.items)?;
        state.oldest_cursor = page.oldest_cursor.clone();
        state.complete = !page.has_more || page.items.is_empty() || page.oldest_cursor.is_none();
        lock().set_state(&chat.id, &state)?;
    }
    Ok(new)
}

/// Errors that would fail every other chat too.
fn is_fatal(e: &Error) -> bool {
    matches!(
        e,
        Error::Unreachable { .. } | Error::MissingToken | Error::Unauthorized { .. } | Error::Http(_)
    )
}

fn show_progress(output: &Output) -> bool {
    output.is_human() && std::io::stderr().is_terminal()
}

fn print_report(ctx: &Context, index: &Index, report: &Report) -> anyhow::Result<()> {
    for (chat, error) in &report.failed {
        eprintln!("warning: could not sync `{chat}`: {error}");
    }
    let stats = index.stats()?;
    if !ctx.output.is_human() {
        let failed: Vec<_> = report
            .failed
            .iter()
            .map(|(chat, error)| json!({ "chat": chat, "error": error }))
            .collect();
        ctx.output.print(&json!({
            "syncedChats": report.chats,
            "newMessages": report.new_messages,
            "failed": failed,
            "seconds": report.elapsed.as_secs_f64(),
            "index": stats,
        }))?;
        return Ok(());
    }
    if report.chats == 0 && report.failed.is_empty() {
        println!(
            "Already up to date ({} chats, {} messages).",
            stats.chats, stats.messages
        );
    } else {
        println!(
            "Synced {} chat{} in {}: {} new message{} ({} chats, {} messages in the index).",
            report.chats,
            plural(report.chats),
            human_duration(report.elapsed),
            report.new_messages,
            plural(report.new_messages),
            stats.chats,
            stats.messages
        );
    }
    Ok(())
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn human_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{:.1}s", d.as_secs_f64())
    }
}

fn file_size(path: &std::path::Path) -> u64 {
    ["", "-wal"]
        .iter()
        .filter_map(|s| std::fs::metadata(format!("{}{s}", path.display())).ok())
        .map(|m| m.len())
        .sum()
}

fn human_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::AccountFilter;
    use beepcli_core::models::Message;
    use serde_json::Value;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn message(chat: &str, n: u64) -> Value {
        json!({"id": format!("m{n}"), "chatID": chat, "accountID": "signal", "senderID": "@ana", "senderName": "Ana",
               "timestamp": format!("2026-11-01T10:{:02}:{:02}.000Z", n / 60, n % 60),
               "sortKey": n.to_string(), "text": format!("message {n}")})
    }

    /// Messages `newest` down to `oldest`, as the API returns them.
    fn page(newest: u64, oldest: u64, has_more: bool) -> Value {
        let items: Vec<Value> = (oldest..=newest).rev().map(|n| message("chat-a", n)).collect();
        json!({"items": items, "hasMore": has_more, "oldestCursor": format!("c{oldest}")})
    }

    fn chat(id: &str, title: &str, activity: &str) -> Value {
        json!({"id": id, "localChatID": id.trim_start_matches("chat-"), "accountID": "signal", "network": "Signal",
               "title": title, "type": "single", "lastActivity": activity, "unreadCount": 0,
               "participants": {"items": [], "hasMore": false, "total": 0}})
    }

    async fn mount_messages(server: &MockServer, cursor: Option<&str>, body: Value) {
        let mock = Mock::given(method("GET")).and(path("/v1/chats/chat-a/messages"));
        let mock = match cursor {
            Some(c) => mock.and(query_param("cursor", c)),
            None => mock.and(query_param_is_missing("cursor")),
        };
        mock.respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn mount_chats(server: &MockServer, activity: &str) {
        Mock::given(method("GET"))
            .and(path("/v1/chats/search"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"items": [chat("chat-a", "Ana", activity)], "hasMore": false})),
            )
            .mount(server)
            .await;
    }

    fn args(depth: usize, full: bool) -> IndexSyncArgs {
        IndexSyncArgs {
            chats: Vec::new(),
            filter: AccountFilter { accounts: Vec::new() },
            depth,
            full,
            jobs: 2,
        }
    }

    async fn sync_once(client: &Client, index: &mut Index, args: &IndexSyncArgs) -> Report {
        let chats = chats_to_sync(client, args).await.unwrap();
        run_sync(client, index, chats, args, false).await.unwrap()
    }

    #[tokio::test]
    async fn syncs_incrementally_and_resumes_the_history() {
        let server = MockServer::start().await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        let mut index = Index::in_memory(client.base_url());
        mount_chats(&server, "2026-11-01T10:00:50.000Z").await;
        mount_messages(&server, None, page(50, 31, true)).await;
        mount_messages(&server, Some("c31"), page(30, 11, true)).await;
        mount_messages(&server, Some("c11"), page(10, 1, false)).await;

        // First sync: the newest page, then older ones until the depth is reached.
        let report = sync_once(&client, &mut index, &args(25, false)).await;
        assert_eq!((report.chats, report.new_messages), (1, 40));
        let state = index.chat_state("chat-a").unwrap().unwrap();
        assert_eq!(state.newest_sort_key.as_deref(), Some("50"));
        assert_eq!(state.oldest_cursor.as_deref(), Some("c11"));
        assert!(!state.complete);

        // Nothing new and deep enough: no request for messages.
        let report = sync_once(&client, &mut index, &args(25, false)).await;
        assert_eq!(report.chats, 0);

        // --full resumes where the history stopped.
        let report = sync_once(&client, &mut index, &args(100, true)).await;
        assert_eq!(report.new_messages, 10);
        assert!(index.chat_state("chat-a").unwrap().unwrap().complete);

        // New activity: only the messages after the newest stored one are added.
        server.reset().await;
        mount_chats(&server, "2026-11-01T10:00:55.000Z").await;
        mount_messages(&server, None, page(55, 36, true)).await;
        let report = sync_once(&client, &mut index, &args(25, false)).await;
        assert_eq!(report.new_messages, 5);
        let state = index.chat_state("chat-a").unwrap().unwrap();
        assert_eq!((state.newest_sort_key.as_deref(), state.messages), (Some("55"), 55));
        let found = index
            .search(&Query {
                text: Some("message 53"),
                limit: 5,
                ..Default::default()
            })
            .unwrap()
            .0;
        assert_eq!(found[0].id, "m53");
    }

    #[tokio::test]
    async fn reports_unreachable_beeper_as_an_error() {
        let client = Client::new("http://127.0.0.1:9", Some("t".into())).unwrap();
        let mut index = Index::in_memory(client.base_url());
        let chats: Vec<Chat> = vec![serde_json::from_value(chat("chat-a", "Ana", "x")).unwrap()];
        let err = run_sync(&client, &mut index, chats, &args(10, false), false)
            .await
            .err()
            .unwrap();
        assert!(format!("{err:#}").contains("run it again to resume"), "{err:#}");
    }

    #[tokio::test]
    async fn applies_live_changes() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/chats/chat-b"))
            .respond_with(ResponseTemplate::new(200).set_body_json(chat("chat-b", "Bob", "x")))
            .mount(&server)
            .await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        let mut index = Index::in_memory(client.base_url());
        let mut m: Message = serde_json::from_value(message("chat-b", 7)).unwrap();
        m.account_id = "signal".into();
        let item = FeedItem::Message {
            change: beepcli_core::Change::New,
            message: Box::new(m),
        };
        assert!(apply(&client, &mut index, item, &[]).await.unwrap());
        assert_eq!(index.chats().unwrap()[0].title, "Bob");
        assert_eq!(index.stats().unwrap().messages, 1);

        let deleted = FeedItem::MessagesDeleted {
            chat_id: "chat-b".into(),
            ids: vec!["m7".into()],
        };
        assert!(apply(&client, &mut index, deleted, &[]).await.unwrap());
        assert_eq!(index.stats().unwrap().messages, 0);
        let gone = FeedItem::ChatDeleted {
            chat_id: "chat-b".into(),
        };
        apply(&client, &mut index, gone, &[]).await.unwrap();
        assert_eq!(index.stats().unwrap().chats, 0);
    }

    #[test]
    fn resolves_chats_from_the_index() {
        let chats: Vec<Chat> = [
            chat("chat-1", "Climbing club", "2026-11-02T00:00:00Z"),
            chat("chat-2", "Ana", "2026-11-03T00:00:00Z"),
            chat("chat-3", "Ana", "2026-11-01T00:00:00Z"),
            chat("chat-4", "Climbing trip", "2026-11-01T00:00:00Z"),
        ]
        .into_iter()
        .map(|v| serde_json::from_value(v).unwrap())
        .collect();
        assert_eq!(resolve_local(&chats, "chat-3").unwrap().id, "chat-3");
        assert_eq!(resolve_local(&chats, "4").unwrap().id, "chat-4");
        assert_eq!(resolve_local(&chats, "ana").unwrap().id, "chat-2");
        assert_eq!(resolve_local(&chats, "club").unwrap().id, "chat-1");
        let err = resolve_local(&chats, "climb").err().unwrap().to_string();
        assert!(err.contains("matches 2 chats"), "{err}");
        assert!(resolve_local(&chats, "nobody").is_err());
    }
}
