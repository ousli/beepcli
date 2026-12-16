mod cli;
mod commands;
mod config;
mod context;
mod format;
mod index;
mod media;
mod output;
mod resolve;
mod token;
mod tui;

use clap::Parser;

use crate::cli::{ApiCommand, AuthCommand, ChatsCommand, Cli, Command, IndexCommand, MessagesCommand};
use crate::output::Output;

#[tokio::main]
async fn main() {
    platform_setup();
    let cli = Cli::parse();
    match run(cli).await {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(1);
        }
    }
}

/// Exit quietly when the output is piped into a command that stops reading (`beepcli … | head`),
/// instead of panicking on a broken pipe. On Windows, also turn on ANSI escape codes.
fn platform_setup() {
    #[cfg(unix)]
    // SAFETY: called once at startup, before any other thread could install a handler.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    #[cfg(windows)]
    {
        crossterm::ansi_support::supports_ansi();
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = info.payload();
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or_default();
            // ERROR_NO_DATA and ERROR_BROKEN_PIPE; the rest of the message is localized.
            if message.starts_with("failed printing to stdout")
                && (message.contains("(os error 232)") || message.contains("(os error 109)"))
            {
                std::process::exit(0);
            }
            hook(info);
        }));
    }
}

/// Runs the command and returns the process exit code.
async fn run(cli: Cli) -> anyhow::Result<i32> {
    let output = Output::from_flags(cli.json, cli.template, cli.jq);
    let ctx = context::Context::load(cli.base_url.as_deref(), cli.read_only, output)?;
    match cli.command {
        Command::Auth(AuthCommand::Login(args)) => commands::auth::login(&ctx, &args).await,
        Command::Auth(AuthCommand::Logout) => commands::auth::logout(&ctx).await,
        Command::Auth(AuthCommand::Set { stdin, no_verify }) => commands::auth::set(&ctx, stdin, no_verify).await,
        Command::Auth(AuthCommand::Status) => commands::auth::status(&ctx).await,
        Command::Auth(AuthCommand::Clear) => commands::auth::clear(&ctx),
        Command::Doctor => commands::doctor::run(&ctx).await,
        Command::Accounts => commands::accounts::run(&ctx).await,
        Command::Chats(ChatsCommand::List(args)) => commands::chats::list(&ctx, args).await,
        Command::Chats(ChatsCommand::Search {
            query,
            participants,
            filter,
            limit,
        }) => commands::chats::search(&ctx, query, participants, filter, limit).await,
        Command::Chats(ChatsCommand::Show { chat }) => commands::chats::show(&ctx, &chat).await,
        Command::Messages(MessagesCommand::List { chat, limit, ids }) => {
            commands::messages::list(&ctx, &chat, limit, ids).await
        }
        Command::Messages(MessagesCommand::Search(args)) => commands::messages::search(&ctx, args).await,
        Command::Inbox(args) => commands::search::inbox(&ctx, args).await,
        Command::Search { query, local: true } => commands::index::unified(&ctx, &query).await,
        Command::Search { query, local: false } => commands::search::unified(&ctx, &query).await,
        Command::Labels => commands::search::labels(&ctx).await,
        Command::Tail(args) => commands::live::tail(&ctx, args).await,
        Command::Follow(args) => commands::live::follow(&ctx, args).await,
        Command::Tui(args) => tui::run(&ctx, args).await,
        Command::Send(args) => commands::write::send(&ctx, args).await,
        Command::Edit(args) => commands::write::edit(&ctx, args).await,
        Command::Delete(args) => commands::write::delete(&ctx, args).await,
        Command::React(args) => commands::write::react(&ctx, args).await,
        Command::MarkRead(args) => commands::write::mark(&ctx, args, true).await,
        Command::MarkUnread(args) => commands::write::mark(&ctx, args, false).await,
        Command::Archive(args) => commands::organize::archive(&ctx, args, true).await,
        Command::Unarchive(args) => commands::organize::archive(&ctx, args, false).await,
        Command::Remind(args) => commands::organize::remind(&ctx, args).await,
        Command::Reminders(args) => commands::organize::reminders(&ctx, args).await,
        Command::Index(IndexCommand::Sync(args)) => commands::index::sync(&ctx, args).await,
        Command::Index(IndexCommand::Watch {
            sync,
            poll,
            poll_interval,
        }) => commands::index::watch(&ctx, sync, poll, poll_interval).await,
        Command::Index(IndexCommand::Status) => commands::index::status(&ctx),
        Command::Index(IndexCommand::Clear) => commands::index::clear(&ctx),
        Command::Api(ApiCommand::Get { path, query }) => commands::api::get(&ctx, &path, &query).await,
    }
}
