//! Commands that organise chats: `archive`, `unarchive`, `remind`, `reminders`.
//!
//! Bulk archiving (filters instead of chat names) lists the selected chats and asks for
//! confirmation unless `--yes` is given; `--dry-run` only lists them, even in read-only mode.

use std::cell::Cell;

use anyhow::bail;
use beepcli_core::models::Chat;
use beepcli_core::{ChatSearch, paginate_where};
use chrono::{DateTime, Datelike, Local, Utc};
use serde_json::json;

use crate::cli::{ArchiveArgs, RemindArgs, RemindersArgs};
use crate::commands::chats::{self, page_size};
use crate::commands::write::{chat_label, confirm, ensure_writable};
use crate::context::Context;
use crate::format::{self, Table, truncate};
use crate::resolve::{self, OnDuplicate};

/// Chats listed in a confirmation prompt; `--dry-run` lists them all.
const PROMPT_ROWS: usize = 30;

pub async fn archive(ctx: &Context, args: ArchiveArgs, archived: bool) -> anyhow::Result<i32> {
    let verb = if archived { "archive" } else { "unarchive" };
    let done = if archived { "Archived" } else { "Unarchived" };
    if !args.dry_run {
        ensure_writable(ctx, &format!("{verb} chats"))?;
    }
    let bulk = args.chats.is_empty();
    if bulk && !args.has_filters() && !args.all {
        bail!("which chats? give CHAT names, filters (--older-than, --read, --muted, -a…) or --all");
    }
    let selection = if bulk {
        select(ctx, &args, archived).await?
    } else {
        named(ctx, &args.chats, archived).await?
    };
    let chats = &selection.chats;
    let human = ctx.output.is_human();

    if chats.is_empty() || args.dry_run {
        if !human {
            ctx.output.print(chats)?;
        } else if chats.is_empty() {
            println!("No chats to {verb}.{}", selection.notes(archived));
        } else {
            println!("Would {verb} {}:{}", plural(chats.len()), selection.notes(archived));
            print!("{}", chats::chats_table(chats));
        }
        return Ok(0);
    }
    if bulk {
        let mut summary = format!(
            "{} {}:{}\n",
            capitalize(verb),
            plural(chats.len()),
            selection.notes(archived)
        );
        summary += chats::chats_table(&chats[..chats.len().min(PROMPT_ROWS)]).trim_end();
        if chats.len() > PROMPT_ROWS {
            summary += &format!("\n… and {} more (--dry-run lists them all)", chats.len() - PROMPT_ROWS);
        }
        confirm(
            &summary,
            &format!("{} {}?", capitalize(verb), plural(chats.len())),
            args.confirm.yes,
        )?;
    }

    let mut results = Vec::new();
    let mut failed = 0;
    for chat in chats {
        let result = ctx.client.archive(&chat.id, archived).await;
        if let Err(err) = &result {
            failed += 1;
            eprintln!("✗ {}: {err}", chat_label(chat));
        } else if human {
            println!("✓ {done}: {}", chat_label(chat));
        }
        results.push(json!({
            "chatID": chat.id,
            "title": chat.title,
            "network": chat.network,
            "archived": if result.is_ok() { archived } else { !archived },
            "error": result.err().map(|e| e.to_string()),
        }));
    }
    if !human {
        ctx.output.print(&results)?;
    } else if chats.len() > 1 {
        println!("{done} {} of {}.", chats.len() - failed, plural(chats.len()));
    }
    if failed > 0 {
        bail!("{failed} of {} failed", plural(chats.len()));
    }
    Ok(0)
}

#[derive(Default)]
struct Selection {
    chats: Vec<Chat>,
    already: usize,
    pinned: usize,
    limited: bool,
}

impl Selection {
    /// ` (2 chats already archived, 1 chat pinned kept)`, or empty.
    fn notes(&self, archived: bool) -> String {
        let mut notes = Vec::new();
        if self.already > 0 {
            let state = if archived { "already archived" } else { "not archived" };
            notes.push(format!("{} {state}", plural(self.already)));
        }
        if self.pinned > 0 {
            notes.push(format!("{} pinned kept", plural(self.pinned)));
        }
        if self.limited {
            notes.push(format!("limited to {} (-n)", self.chats.len()));
        }
        if notes.is_empty() {
            String::new()
        } else {
            format!(" ({})", notes.join(", "))
        }
    }
}

/// Chats given by name, minus those already in the wanted state.
async fn named(ctx: &Context, inputs: &[String], archived: bool) -> anyhow::Result<Selection> {
    let mut selection = Selection::default();
    let mut seen = Vec::new();
    for input in inputs {
        let chat = resolve::chat(&ctx.client, input, OnDuplicate::Fail).await?;
        if seen.contains(&chat.id) {
            continue;
        }
        seen.push(chat.id.clone());
        if is_archived(&chat) == archived {
            selection.already += 1;
        } else {
            selection.chats.push(chat);
        }
    }
    Ok(selection)
}

/// Chats matching the filters. Pinned chats are never archived in bulk.
async fn select(ctx: &Context, args: &ArchiveArgs, archived: bool) -> anyhow::Result<Selection> {
    let client = &ctx.client;
    let label_id = match &args.label {
        Some(label) => Some(chats::label_id(&client.labels().await?, label)?),
        None => None,
    };
    let before = match &args.older_than {
        Some(age) => Some(format::to_api_time(format::parse_date_arg(age, Utc::now())?)),
        None => None,
    };
    let inbox = if !archived {
        Some("archive")
    } else if args.low_priority {
        Some("low-priority")
    } else {
        None
    };
    let search = ChatSearch {
        inbox: inbox.map(str::to_owned),
        kind: args.kind.map(|k| k.as_api().to_owned()),
        label_id,
        account_ids: resolve::account_filter(client, &args.filter.accounts).await?,
        last_activity_before: before,
        limit: Some(page_size(args.limit)),
        ..Default::default()
    };
    let pinned = Cell::new(0);
    let keep = |chat: &Chat| {
        let matches = is_archived(chat) != archived
            && !(args.read && chat.has_unread())
            && (!args.muted || chat.is_muted == Some(true))
            && (!args.low_priority || chat.is_low_priority == Some(true));
        if matches && archived && chat.is_pinned == Some(true) {
            pinned.set(pinned.get() + 1);
            return false;
        }
        matches
    };
    let mut chats = paginate_where(args.limit + 1, keep, |cursor| {
        let search = &search;
        async move { client.search_chats(search, &cursor).await }
    })
    .await?;
    chats::sort_recent(&mut chats);
    let limited = chats.len() > args.limit;
    chats.truncate(args.limit);
    Ok(Selection {
        chats,
        already: 0,
        pinned: pinned.get(),
        limited,
    })
}

fn is_archived(chat: &Chat) -> bool {
    chat.is_archived == Some(true)
}

pub async fn remind(ctx: &Context, args: RemindArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    ensure_writable(
        ctx,
        if args.clear {
            "clear a reminder"
        } else {
            "set a reminder"
        },
    )?;
    let now = Local::now();
    let when = if args.clear {
        None
    } else {
        Some(format::parse_when(&args.when.join(" "), now)?)
    };
    let chat = resolve::chat(client, &args.chat, OnDuplicate::Fail).await?;
    let previous = chat.remind_at().and_then(format::parse_time);

    let Some(when) = when else {
        if chat.reminder.is_some() {
            client.clear_reminder(&chat.id).await?;
        }
        if !ctx.output.is_human() {
            ctx.output.print(&json!({"chatID": chat.id, "reminder": null}))?;
        } else if let Some(previous) = previous {
            println!(
                "✓ Reminder cleared for {}: was {}",
                chat_label(&chat),
                when_label(previous, now)
            );
        } else {
            println!("No reminder on {}.", chat_label(&chat));
        }
        return Ok(0);
    };

    let remind_at = format::to_api_time(when.with_timezone(&Utc));
    client.set_reminder(&chat.id, &remind_at, args.cancel_on_reply).await?;
    if !ctx.output.is_human() {
        ctx.output.print(&json!({
            "chatID": chat.id,
            "reminder": {"remindAt": remind_at, "dismissOnIncomingMessage": args.cancel_on_reply},
        }))?;
        return Ok(0);
    }
    let mut line = format!("⏰ Reminder set for {}: {}", chat_label(&chat), when_label(when, now));
    if args.cancel_on_reply {
        line += ", cancelled if someone writes first";
    }
    if let Some(previous) = previous {
        line += &format!(" — replaces {}", when_label(previous, now));
    }
    println!("{line}");
    Ok(0)
}

pub async fn reminders(ctx: &Context, args: RemindersArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let search = ChatSearch {
        account_ids: resolve::account_filter(client, &args.filter.accounts).await?,
        limit: Some(page_size(usize::MAX)),
        ..Default::default()
    };
    // No server-side filter exists: every chat is scanned.
    let mut chats = paginate_where(
        args.limit,
        |chat: &Chat| chat.remind_at().is_some(),
        |cursor| {
            let search = &search;
            async move { client.search_chats(search, &cursor).await }
        },
    )
    .await?;
    chats.sort_by_cached_key(remind_at);
    chats.truncate(args.limit);

    if !ctx.output.is_human() {
        ctx.output.print(&chats)?;
        return Ok(0);
    }
    if chats.is_empty() {
        println!("No reminders.");
        return Ok(0);
    }
    let now = Local::now();
    let mut table = Table::new(&["ID", "WHEN", "NETWORK", "TITLE"]);
    for chat in &chats {
        let mut when = remind_at(chat).map(|t| when_label(t, now)).unwrap_or_default();
        if chat.reminder.as_ref().and_then(|r| r.dismiss_on_incoming_message) == Some(true) {
            when += " · until reply";
        }
        table.row(vec![
            chat.short_id().to_owned(),
            when,
            chat.network.clone(),
            truncate(&format::one_line(&chat.title), 40),
        ]);
    }
    table.print();
    Ok(0)
}

fn remind_at(chat: &Chat) -> Option<DateTime<Local>> {
    chat.remind_at().and_then(format::parse_time)
}

/// `Fri 28 Nov 09:00 (in 21h)`, or `… (2h ago)` once passed.
fn when_label(t: DateTime<Local>, now: DateTime<Local>) -> String {
    let date = if t.year() == now.year() {
        t.format("%a %-d %b %H:%M")
    } else {
        t.format("%a %-d %b %Y %H:%M")
    };
    if t > now {
        format!("{date} (in {})", format::ago(now, t))
    } else {
        format!("{date} ({} ago)", format::ago(t, now))
    }
}

fn plural(n: usize) -> String {
    if n == 1 {
        "1 chat".to_owned()
    } else {
        format!("{n} chats")
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn labels() {
        let now = Local.with_ymd_and_hms(2026, 11, 27, 12, 0, 0).unwrap();
        let t = Local.with_ymd_and_hms(2026, 11, 28, 9, 0, 0).unwrap();
        assert_eq!(when_label(t, now), "Sat 28 Nov 09:00 (in 21h)");
        assert_eq!(when_label(now, t), "Fri 27 Nov 12:00 (21h ago)");
        let next_year = Local.with_ymd_and_hms(2027, 1, 4, 9, 0, 0).unwrap();
        assert_eq!(when_label(next_year, now), "Mon 4 Jan 2027 09:00 (in 5w)");
        assert_eq!((plural(1), plural(3)), ("1 chat".into(), "3 chats".into()));
        assert_eq!(capitalize("archive"), "Archive");
        let selection = Selection {
            already: 1,
            pinned: 2,
            ..Default::default()
        };
        assert_eq!(selection.notes(true), " (1 chat already archived, 2 chats pinned kept)");
        assert_eq!(Selection::default().notes(false), "");
    }
}
