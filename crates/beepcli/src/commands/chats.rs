use anyhow::bail;
use beepcli_core::models::{Chat, Label};
use beepcli_core::{ChatSearch, paginate, paginate_where};

use crate::cli::{AccountFilter, ChatsListArgs, Inbox};
use crate::context::Context;
use crate::format::{self, Table, truncate};
use crate::resolve::{self, OnDuplicate};

const MAX_PAGE: usize = 200;

pub async fn list(ctx: &Context, args: ChatsListArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let account_ids = resolve::account_filter(client, &args.filter.accounts).await?;
    let filtered = args.unread || args.inbox.is_some() || args.kind.is_some() || args.label.is_some() || args.no_muted;
    let page_size = page_size(args.limit);

    let mut chats = if filtered {
        let label_id = match &args.label {
            Some(label) => Some(label_id(&client.labels().await?, label)?),
            None => None,
        };
        let search = ChatSearch {
            unread_only: args.unread,
            inbox: args.inbox.and_then(Inbox::server_filter).map(str::to_owned),
            kind: args.kind.map(|k| k.as_api().to_owned()),
            label_id,
            include_muted: args.no_muted.then_some(false),
            account_ids,
            limit: Some(page_size),
            ..Default::default()
        };
        let inbox = args.inbox;
        paginate_where(
            args.limit,
            |chat: &Chat| inbox.is_none_or(|i| i.keeps(chat)),
            |cursor| {
                let search = &search;
                async move { client.search_chats(search, &cursor).await }
            },
        )
        .await?
    } else {
        paginate(args.limit, |cursor| {
            let account_ids = &account_ids;
            async move { client.list_chats(account_ids, Some(page_size), &cursor).await }
        })
        .await?
    };
    sort_recent(&mut chats);
    chats.truncate(args.limit);
    print_chats(ctx, &mut chats, "No chats.").await
}

pub async fn search(
    ctx: &Context,
    query: String,
    participants: bool,
    filter: AccountFilter,
    limit: usize,
) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let search = ChatSearch {
        query: Some(query),
        scope: participants.then(|| "participants".to_owned()),
        account_ids: resolve::account_filter(client, &filter.accounts).await?,
        limit: Some(page_size(limit)),
        ..Default::default()
    };
    let mut chats = paginate(limit, |cursor| {
        let search = &search;
        async move { client.search_chats(search, &cursor).await }
    })
    .await?;
    chats.truncate(limit);
    print_chats(ctx, &mut chats, "No matching chats.").await
}

pub async fn show(ctx: &Context, chat: &str) -> anyhow::Result<i32> {
    let mut chat = resolve::chat(&ctx.client, chat, OnDuplicate::MostRecent).await?;
    if !ctx.output.is_human() {
        crate::media::resolve_previews(&ctx.client, std::slice::from_mut(&mut chat)).await;
        ctx.output.print(&chat)?;
        return Ok(0);
    }
    print!("{}", render_details(&chat));
    Ok(0)
}

/// Most recently active first; chats without activity go last. Stable for equal times.
pub fn sort_recent(chats: &mut [Chat]) {
    chats.sort_by_cached_key(|c| std::cmp::Reverse(c.last_activity.as_deref().and_then(format::parse_time)));
}

pub fn page_size(limit: usize) -> u32 {
    limit.clamp(1, MAX_PAGE) as u32
}

pub(crate) fn label_id(labels: &[Label], input: &str) -> anyhow::Result<String> {
    if let Some(l) = labels
        .iter()
        .find(|l| l.id == input || l.name.eq_ignore_ascii_case(input))
    {
        return Ok(l.id.clone());
    }
    let names: Vec<&str> = labels.iter().map(|l| l.name.as_str()).collect();
    if names.is_empty() {
        bail!("unknown label `{input}`: no labels exist")
    }
    bail!("unknown label `{input}`; available: {}", names.join(", "))
}

/// Prints chats as JSON/template/jq, or as a table.
pub async fn print_chats(ctx: &Context, chats: &mut [Chat], empty: &str) -> anyhow::Result<i32> {
    if !ctx.output.is_human() {
        crate::media::resolve_previews(&ctx.client, chats).await;
        ctx.output.print(&chats)?;
    } else if chats.is_empty() {
        println!("{empty}");
    } else {
        print!("{}", chats_table(chats));
    }
    Ok(0)
}

pub fn chats_table(chats: &[Chat]) -> String {
    let with_preview = chats.iter().any(|c| c.preview.is_some());
    let mut headers = vec!["ID", "TIME", "NETWORK", "UNREAD", "TITLE"];
    if with_preview {
        headers.push("LAST MESSAGE");
    }
    let mut table = Table::new(&headers);
    for chat in chats {
        let mut row = vec![
            chat.short_id().to_owned(),
            format::short_time_str(chat.last_activity.as_deref()),
            chat.network.clone(),
            unread_cell(chat),
            truncate(&format::one_line(&chat.title), 32),
        ];
        if let Some(preview) = &chat.preview {
            let text = format::message_summary(preview);
            let line = if chat.is_group() || preview.is_from_me() {
                format!("{}: {text}", format::sender_label(preview))
            } else {
                text
            };
            row.push(truncate(&line, 60));
        }
        table.row(row);
    }
    table.render()
}

fn unread_cell(chat: &Chat) -> String {
    let mut cell = match chat.unread_count {
        0 if chat.is_marked_unread == Some(true) => "•".to_owned(),
        0 => String::new(),
        n => n.to_string(),
    };
    if chat.unread_mentions_count.unwrap_or(0) > 0 {
        cell.push('@');
    }
    cell
}

fn render_details(chat: &Chat) -> String {
    let mut table = Table::new(&["Title", &chat.title]);
    table.row(vec!["ID".into(), chat.id.clone()]);
    if let Some(local) = &chat.local_chat_id {
        table.row(vec!["Local ID".into(), local.clone()]);
    }
    table.row(vec![
        "Network".into(),
        format!("{} ({})", chat.network, chat.account_id),
    ]);
    table.row(vec!["Type".into(), chat.kind.clone()]);
    if let Some(t) = chat.last_activity.as_deref().and_then(format::parse_time) {
        let now = chrono::Local::now();
        table.row(vec![
            "Last activity".into(),
            format!("{} ({} ago)", t.format("%Y-%m-%d %H:%M"), format::ago(t, now)),
        ]);
    }
    let mut unread = chat.unread_count.to_string();
    if let Some(m) = chat.unread_mentions_count.filter(|m| *m > 0) {
        unread.push_str(&format!(" ({m} mentions)"));
    }
    table.row(vec!["Unread".into(), unread]);
    let flags: Vec<&str> = [
        (chat.is_pinned, "pinned"),
        (chat.is_muted, "muted"),
        (chat.is_archived, "archived"),
        (chat.is_low_priority, "low priority"),
        (chat.is_marked_unread, "marked unread"),
    ]
    .into_iter()
    .filter(|(on, _)| *on == Some(true))
    .map(|(_, name)| name)
    .collect();
    if !flags.is_empty() {
        table.row(vec!["Flags".into(), flags.join(", ")]);
    }
    if let (Some(reminder), Some(at)) = (&chat.reminder, chat.remind_at()) {
        let mut when = format::parse_time(at)
            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| at.to_owned());
        if reminder.dismiss_on_incoming_message == Some(true) {
            when.push_str(" (cancelled if someone writes first)");
        }
        table.row(vec!["Reminder".into(), when]);
    }
    if let Some(labels) = chat.labels.as_ref().filter(|l| !l.is_empty()) {
        let names: Vec<&str> = labels.iter().map(|l| l.name.as_str()).collect();
        table.row(vec!["Labels".into(), names.join(", ")]);
    }
    let mut out = table.render();

    let p = &chat.participants;
    let total = p.total.max(p.items.len() as u64);
    out.push_str(&format!("\nParticipants ({total})\n"));
    for user in &p.items {
        let mut line = format!("  {}", user.display_name());
        if let Some(phone) = user
            .phone_number
            .as_deref()
            .filter(|ph| Some(*ph) != user.full_name.as_deref())
            && user.display_name() != phone
        {
            line.push_str(&format!("  {phone}"));
        }
        if user.is_self == Some(true) {
            line.push_str("  (you)");
        }
        out.push_str(&line);
        out.push('\n');
    }
    if p.has_more {
        out.push_str(&format!(
            "  … and {} more\n",
            total.saturating_sub(p.items.len() as u64)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> serde_json::Value {
        let path = format!("{}/../beepcli-core/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn chats_are_sorted_most_recent_first() {
        let chats: Vec<Chat> = serde_json::from_value(fixture("list_chats.json")["items"].clone()).unwrap();
        let chat = |id: &str, at: Option<&str>| {
            let mut c = chats[0].clone();
            c.id = id.into();
            c.last_activity = at.map(Into::into);
            c
        };
        let mut list = vec![
            chat("old", Some("2026-05-01T10:00:00.000Z")),
            chat("none", None),
            chat("offset", Some("2026-11-27T09:00:00+01:00")),
            chat("new", Some("2026-11-27T08:30:00.000Z")),
        ];
        sort_recent(&mut list);
        let ids: Vec<&str> = list.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["new", "offset", "old", "none"]);
    }

    #[test]
    fn table_shows_preview_and_unread() {
        let mut chats: Vec<Chat> = serde_json::from_value(fixture("list_chats.json")["items"].clone()).unwrap();
        chats[0].unread_count = 3;
        chats[0].unread_mentions_count = Some(1);
        let out = chats_table(&chats);
        let mut lines = out.lines();
        assert!(lines.next().unwrap().starts_with("ID"));
        let row = lines.next().unwrap();
        assert!(row.starts_with("5639  "), "{row}");
        assert!(row.contains("WhatsApp  3@"), "{row}");
        assert!(row.contains("The OAuth fix is deployed."), "{row}");
    }

    #[test]
    fn details_list_participants() {
        let chat: Chat = serde_json::from_value(fixture("chat.json")).unwrap();
        let out = render_details(&chat);
        assert!(out.contains("Local ID       5639"), "{out}");
        assert!(out.contains("Participants (2)"));
        assert!(out.contains("  Kishan Bagaria  +15550101002\n"), "{out}");
        assert!(out.contains("(you)"));
    }

    #[test]
    fn labels_by_name_or_id() {
        let labels = vec![Label {
            id: "l1".into(),
            name: "Work".into(),
        }];
        assert_eq!(label_id(&labels, "work").unwrap(), "l1");
        assert_eq!(label_id(&labels, "l1").unwrap(), "l1");
        assert!(
            label_id(&labels, "home")
                .unwrap_err()
                .to_string()
                .contains("available: Work")
        );
    }
}
