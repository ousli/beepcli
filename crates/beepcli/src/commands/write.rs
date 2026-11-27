//! Commands that send or change something: `send`, `edit`, `delete`, `react`, `mark-read`, `mark-unread`.
//! The confirmation prompt is shared with [`super::organize`].
//!
//! Sending, editing and deleting ask for confirmation on the terminal unless `--yes` is given.
//! In read-only mode the client refuses every write before any request.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::Path;

use anyhow::{Context as _, bail};
use beepcli_core::Error;
use beepcli_core::models::{AttachmentInput, Chat, Message, SendMessage};
use serde_json::json;

use crate::cli::{DeleteArgs, EditArgs, MarkArgs, ReactArgs, SendArgs};
use crate::context::Context;
use crate::format;
use crate::resolve::{self, Last, OnDuplicate};

/// Lines of a message shown in a confirmation prompt.
const PREVIEW_LINES: usize = 12;

pub async fn send(ctx: &Context, args: SendArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    ensure_writable(ctx, "send a message")?;
    let text = text_arg(&args.text, read_stdin)?;
    if text.is_none() && args.file.is_none() {
        bail!("nothing to send: give a TEXT (`-` reads it from standard input) or --file");
    }
    let file = match &args.file {
        Some(path) => Some(read_file(path)?),
        None => None,
    };
    let chat = resolve::chat(client, &args.chat, OnDuplicate::Fail).await?;
    let reply_to = match &args.reply_to {
        Some(input) => Some(resolve::message(client, &chat, input, Last::Theirs).await?),
        None => None,
    };

    let mut summary = format!("Send to {}", chat_label(&chat));
    if let Some(m) = &reply_to {
        summary += &format!("\n  ↳ replying to {}", message_label(m));
    }
    if let Some((name, data)) = &file {
        summary += &format!("\n  file: {name} ({})", human_size(data.len()));
    }
    if let Some(text) = &text {
        summary += &format!("\n{}", quote(text));
    }
    confirm(&summary, "Send?", args.confirm.yes)?;

    let attachment = match file {
        Some((name, data)) => {
            let upload = client.upload(&name, data).await?;
            Some(AttachmentInput {
                upload_id: upload.upload_id.unwrap_or_default(),
            })
        }
        None => None,
    };
    let message = SendMessage {
        text,
        reply_to_message_id: reply_to.map(|m| m.id),
        attachment,
    };
    let sent = client.send_message(&chat.id, &message).await?;
    if ctx.output.is_human() {
        println!("✓ Sent to {}", chat_label(&chat));
    } else {
        ctx.output.print(&sent)?;
    }
    Ok(0)
}

pub async fn edit(ctx: &Context, args: EditArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    ensure_writable(ctx, "edit a message")?;
    let Some(text) = text_arg(&args.text, read_stdin)? else {
        bail!("the new text is empty");
    };
    let chat = resolve::chat(client, &args.chat, OnDuplicate::Fail).await?;
    let message = resolve::message(client, &chat, &args.message, Last::Mine).await?;
    if message.is_sender == Some(false) {
        bail!(
            "message {} was sent by {}: only my messages can be edited",
            message.id,
            format::sender_label(&message)
        );
    }
    let summary = format!(
        "Edit my message in {}\n{}\n{}",
        chat_label(&chat),
        prefixed(&format::message_summary(&message), "  - "),
        prefixed(&text, "  + ")
    );
    confirm(&summary, "Edit?", args.confirm.yes)?;

    let edited = client.edit_message(&chat.id, &message.id, &text).await?;
    if ctx.output.is_human() {
        println!("✓ Edited in {}", chat_label(&chat));
    } else {
        ctx.output.print(&edited)?;
    }
    Ok(0)
}

pub async fn delete(ctx: &Context, args: DeleteArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    ensure_writable(ctx, "delete a message")?;
    let chat = resolve::chat(client, &args.chat, OnDuplicate::Fail).await?;
    let message = resolve::message(client, &chat, &args.message, Last::Mine).await?;
    let scope = if args.for_me { "for me" } else { "for everyone" };
    let summary = format!("Delete {scope} in {}: {}", chat_label(&chat), message_label(&message));
    confirm(&summary, "Delete?", args.confirm.yes)?;

    client.delete_message(&chat.id, &message.id, !args.for_me).await?;
    if ctx.output.is_human() {
        println!("✓ Deleted {scope} in {}", chat_label(&chat));
    } else {
        ctx.output.print(
            &json!({"deleted": true, "chatID": chat.id, "messageID": message.id, "forEveryone": !args.for_me}),
        )?;
    }
    Ok(0)
}

pub async fn react(ctx: &Context, args: ReactArgs) -> anyhow::Result<i32> {
    let client = &ctx.client;
    ensure_writable(ctx, "react to a message")?;
    let reaction = args.reaction.trim();
    if reaction.is_empty() {
        bail!("the reaction is empty");
    }
    let chat = resolve::chat(client, &args.chat, OnDuplicate::Fail).await?;
    let message = resolve::message(client, &chat, &args.message, Last::Theirs).await?;
    let result = if args.remove {
        client.remove_reaction(&chat.id, &message.id, reaction).await?
    } else {
        client.add_reaction(&chat.id, &message.id, reaction).await?
    };
    if ctx.output.is_human() {
        let verb = if args.remove { "Removed" } else { "Reacted" };
        let to = if args.remove { "from" } else { "to" };
        println!("✓ {verb} {reaction} {to} {}", message_label(&message));
    } else {
        ctx.output.print(&result)?;
    }
    Ok(0)
}

pub async fn mark(ctx: &Context, args: MarkArgs, read: bool) -> anyhow::Result<i32> {
    let client = &ctx.client;
    let what = if read { "read" } else { "unread" };
    ensure_writable(ctx, &format!("mark chats as {what}"))?;
    // Resolve everything first, so that a typo does not leave the job half done.
    let mut chats = Vec::new();
    for input in &args.chats {
        let chat = resolve::chat(client, input, OnDuplicate::Fail).await?;
        if !chats.iter().any(|c: &Chat| c.id == chat.id) {
            chats.push(chat);
        }
    }
    let mut updated = Vec::new();
    for chat in &chats {
        let result = if read {
            client.mark_read(&chat.id, None).await?
        } else {
            client.mark_unread(&chat.id, None).await?
        };
        if ctx.output.is_human() {
            println!("✓ Marked as {what}: {}", chat_label(chat));
        }
        updated.push(result);
    }
    if !ctx.output.is_human() {
        ctx.output.print(&updated)?;
    }
    Ok(0)
}

/// Fails before resolving anything or asking for confirmation.
pub(crate) fn ensure_writable(ctx: &Context, action: &str) -> anyhow::Result<()> {
    if ctx.client.is_read_only() {
        return Err(Error::ReadOnly {
            action: action.to_owned(),
        }
        .into());
    }
    Ok(())
}

/// Words of TEXT joined by spaces; `-` reads the text from standard input. `None` when empty.
fn text_arg(words: &[String], stdin: impl FnOnce() -> anyhow::Result<String>) -> anyhow::Result<Option<String>> {
    let text = if words.len() == 1 && words[0] == "-" {
        stdin()?
    } else {
        words.join(" ")
    };
    let text = text.trim_end_matches(['\n', '\r']);
    Ok((!text.trim().is_empty()).then(|| text.to_owned()))
}

fn read_stdin() -> anyhow::Result<String> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .context("cannot read the text from standard input")?;
    Ok(text)
}

fn read_file(path: &Path) -> anyhow::Result<(String, Vec<u8>)> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .with_context(|| format!("`{}` is not a file", path.display()))?;
    let data = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok((name, data))
}

pub(crate) fn chat_label(chat: &Chat) -> String {
    format!("{} ({})", format::one_line(&chat.title), chat.network)
}

/// `Bob: “see you”`, cut to one line.
fn message_label(m: &Message) -> String {
    format!(
        "{}: “{}”",
        format::sender_label(m),
        format::truncate(&format::message_summary(m), 60)
    )
}

fn quote(text: &str) -> String {
    prefixed(text, "  │ ")
}

/// Prefixes each line, keeping at most [`PREVIEW_LINES`].
fn prefixed(text: &str, prefix: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines
        .iter()
        .take(PREVIEW_LINES)
        .map(|l| format!("{prefix}{l}").trim_end().to_owned())
        .collect();
    if lines.len() > PREVIEW_LINES {
        out.push(format!("{prefix}… ({} more lines)", lines.len() - PREVIEW_LINES));
    }
    out.join("\n")
}

fn human_size(bytes: usize) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}

/// Shows `summary` and asks `question [y/N]` on the terminal, even when standard input is a pipe.
/// Without a terminal, `--yes` is required.
pub(crate) fn confirm(summary: &str, question: &str, yes: bool) -> anyhow::Result<()> {
    if yes {
        return Ok(());
    }
    let Some((mut input, mut output)) = terminal() else {
        eprintln!("{summary}");
        bail!("confirmation needed but no terminal is available: pass --yes");
    };
    write!(output, "{summary}\n{question} [y/N] ")?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if !is_yes(&answer) {
        bail!("cancelled, nothing was changed");
    }
    Ok(())
}

fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes" | "o" | "oui")
}

type Terminal = (Box<dyn BufRead>, Box<dyn Write>);

fn terminal() -> Option<Terminal> {
    #[cfg(unix)]
    if let Ok(tty) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") {
        let writer = tty.try_clone().ok()?;
        return Some((Box::new(std::io::BufReader::new(tty)), Box::new(writer)));
    }
    #[cfg(windows)]
    if let (Ok(input), Ok(output)) = (
        std::fs::OpenOptions::new().read(true).write(true).open("CONIN$"),
        std::fs::OpenOptions::new().read(true).write(true).open("CONOUT$"),
    ) {
        return Some((Box::new(std::io::BufReader::new(input)), Box::new(output)));
    }
    if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
        return Some((Box::new(std::io::stdin().lock()), Box::new(std::io::stderr())));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_arguments() {
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let no_stdin = || -> anyhow::Result<String> { panic!("stdin must not be read") };
        assert_eq!(
            text_arg(&words(&["hello", "there"]), no_stdin).unwrap().as_deref(),
            Some("hello there")
        );
        assert_eq!(text_arg(&words(&[]), no_stdin).unwrap(), None);
        assert_eq!(text_arg(&words(&[" "]), no_stdin).unwrap(), None);
        assert_eq!(
            text_arg(&words(&["-"]), || Ok("line 1\n  line 2\n".into()))
                .unwrap()
                .as_deref(),
            Some("line 1\n  line 2")
        );
    }

    #[test]
    fn previews() {
        assert_eq!(quote("a\n\nb"), "  │ a\n  │\n  │ b");
        let long: Vec<String> = (1..=15).map(|i| i.to_string()).collect();
        let preview = prefixed(&long.join("\n"), "  + ");
        assert!(preview.ends_with("  + 12\n  + … (3 more lines)"), "{preview}");
        assert_eq!(human_size(2_500_000), "2.4 MB");
        assert!(is_yes(" Y\n") && is_yes("oui") && !is_yes("") && !is_yes("n"));
    }

    #[tokio::test]
    async fn read_only_fails_before_any_request() {
        let ctx = Context::for_test(
            "http://127.0.0.1:9",
            None,
            Box::new(crate::token::tests::MemoryStore::default()),
        );
        let ctx = Context {
            client: ctx.client.clone().read_only(true),
            ..ctx
        };
        let args = SendArgs {
            chat: "Bob".into(),
            text: vec!["hi".into()],
            file: None,
            reply_to: None,
            confirm: crate::cli::ConfirmArgs { yes: true },
        };
        let err = send(&ctx, args).await.unwrap_err().to_string();
        assert!(err.starts_with("read-only mode: refusing to send a message"), "{err}");
    }
}
