use beepcli_core::{ChatSearch, paginate_where};

use crate::cli::InboxArgs;
use crate::commands::chats::{chats_table, page_size, print_chats, sort_recent};
use crate::context::Context;
use crate::format::{self, Table, truncate};
use crate::media;
use crate::resolve;

pub async fn inbox(ctx: &Context, args: InboxArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let search = ChatSearch {
        unread_only: true,
        inbox: args.inbox.server_filter().map(str::to_owned),
        include_muted: args.no_muted.then_some(false),
        account_ids: resolve::account_filter(client, &args.filter.accounts).await?,
        limit: Some(page_size(args.limit)),
        ..Default::default()
    };
    let inbox = args.inbox;
    let mut chats = paginate_where(
        args.limit,
        |chat| inbox.keeps(chat),
        |cursor| {
            let search = &search;
            async move { client.search_chats(search, &cursor).await }
        },
    )
    .await?;
    sort_recent(&mut chats);
    chats.truncate(args.limit);
    print_chats(ctx, &mut chats, "No unread chats.").await
}

pub async fn unified(ctx: &Context, query: &str) -> anyhow::Result<i32> {
    let mut found = ctx.client.search(query).await?;
    media::resolve_links(&ctx.client, &mut found.results.messages.page.items).await;
    if !ctx.output.is_human() {
        let r = &mut found.results;
        media::resolve_previews(&ctx.client, &mut r.chats).await;
        media::resolve_previews(&ctx.client, &mut r.in_groups).await;
        ctx.output.print(&found)?;
        return Ok(0);
    }
    let r = &found.results;
    let mut empty = true;
    for (title, chats) in [("Chats", &r.chats), ("Groups", &r.in_groups)] {
        if !chats.is_empty() {
            empty = false;
            println!("{title}\n{}", chats_table(chats));
        }
    }
    let messages = &r.messages.page.items;
    if !messages.is_empty() {
        empty = false;
        let mut table = Table::new(&["TIME", "CHAT", "SENDER", "MESSAGE"]);
        for m in messages {
            let chat = r
                .messages
                .chats
                .get(&m.chat_id)
                .map(|c| c.title.as_str())
                .unwrap_or(&m.chat_id);
            table.row(vec![
                format::short_time_str(Some(&m.timestamp)),
                truncate(&format::one_line(chat), 32),
                truncate(format::sender_label(m), 20),
                format::summary_with_links(m, 70),
            ]);
        }
        println!("Messages\n{}", table.render().trim_end());
        if r.messages.page.has_more {
            println!("… more with `beepcli messages search {}`", shell_quote(query));
        }
    }
    if empty {
        println!("Nothing found.");
    }
    Ok(0)
}

pub async fn labels(ctx: &Context) -> anyhow::Result<i32> {
    let labels = ctx.client.labels().await?;
    if !ctx.output.is_human() {
        ctx.output.print(&labels)?;
    } else if labels.is_empty() {
        println!("No labels.");
    } else {
        let mut table = Table::new(&["ID", "NAME"]);
        for l in &labels {
            table.row(vec![l.id.clone(), l.name.clone()]);
        }
        table.print();
    }
    Ok(0)
}

fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_alphanumeric() || "-_.@".contains(c)) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_queries_for_the_hint() {
        assert_eq!(shell_quote("oauth"), "oauth");
        assert_eq!(shell_quote("it's fine"), r"'it'\''s fine'");
    }
}
