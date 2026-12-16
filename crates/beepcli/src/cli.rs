use std::path::PathBuf;

use clap::builder::BoolishValueParser;
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "beepcli", version, about = "Terminal client for Beeper Desktop")]
pub struct Cli {
    /// Beeper Desktop API URL [default: http://localhost:23373]
    #[arg(long, global = true, env = "BEEPCLI_BASE_URL", value_name = "URL")]
    pub base_url: Option<String>,

    /// Print machine-readable JSON
    #[arg(long, global = true, conflicts_with = "template")]
    pub json: bool,

    /// Render each result with a minijinja template, e.g. '{{ title }} ({{ unreadCount }})'
    #[arg(long, global = true, value_name = "TEMPLATE", conflicts_with = "jq")]
    pub template: Option<String>,

    /// Filter the JSON output with a jq expression, e.g. '.[] | .title'
    #[arg(long, global = true, value_name = "FILTER")]
    pub jq: Option<String>,

    /// Refuse every command that sends or changes something
    #[arg(long, global = true, env = "BEEPCLI_READ_ONLY", action = ArgAction::SetTrue, value_parser = BoolishValueParser::new())]
    pub read_only: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Manage the Beeper Desktop API access token
    #[command(subcommand)]
    Auth(AuthCommand),

    /// Check that Beeper Desktop, the token and the accounts are ready
    Doctor,

    /// List connected messaging accounts
    Accounts,

    /// List, search and inspect chats
    #[command(subcommand)]
    Chats(ChatsCommand),

    /// Read and search messages
    #[command(subcommand)]
    Messages(MessagesCommand),

    /// Show chats with unread messages
    Inbox(InboxArgs),

    /// Search chats, groups and messages at once
    Search {
        query: String,

        /// Search the local index (see `beepcli index`) instead of Beeper Desktop
        #[arg(long)]
        local: bool,
    },

    /// List chat labels
    Labels,

    /// Stream new messages from all chats (or some) as they arrive
    Tail(TailArgs),

    /// Show the end of a conversation, then new messages as they arrive
    Follow(FollowArgs),

    /// Full-screen interface: chat list, live conversation and composer
    Tui(TuiArgs),

    /// Send a message (Markdown), a reply or a file
    Send(SendArgs),

    /// Edit one of my messages
    Edit(EditArgs),

    /// Delete a message
    Delete(DeleteArgs),

    /// Add or remove a reaction
    React(ReactArgs),

    /// Mark chats as read
    MarkRead(MarkArgs),

    /// Mark chats as unread
    MarkUnread(MarkArgs),

    /// Archive chats, by name or in bulk with filters (e.g. --read --older-than 30d)
    Archive(ArchiveArgs),

    /// Move chats back from the archive, by name or in bulk with filters
    Unarchive(ArchiveArgs),

    /// Set or clear a reminder on a chat
    Remind(RemindArgs),

    /// List chats with a reminder, soonest first
    Reminders(RemindersArgs),

    /// Local copy of chats and messages, for fast offline search (`--local`)
    #[command(subcommand)]
    Index(IndexCommand),

    /// Call the Beeper Desktop API directly
    #[command(subcommand)]
    Api(ApiCommand),
}

#[derive(Debug, Subcommand)]
pub enum IndexCommand {
    /// Fetch new chats and messages into the local index (incremental, can be interrupted)
    Sync(IndexSyncArgs),

    /// Sync, then keep the index up to date with live events until Ctrl+C
    Watch {
        #[command(flatten)]
        sync: IndexSyncArgs,

        /// Poll the HTTP API instead of using the WebSocket
        #[arg(long)]
        poll: bool,

        /// Seconds between polls (with --poll, or when the WebSocket is unavailable)
        #[arg(long, value_name = "SECONDS", default_value_t = 3.0, value_parser = parse_interval)]
        poll_interval: f64,
    },

    /// Show where the index is and what it contains
    Status,

    /// Delete the local index
    Clear,
}

#[derive(Debug, Args)]
pub struct IndexSyncArgs {
    /// Only these chats (ID, local chat ID or title); all chats by default
    #[arg(value_name = "CHAT")]
    pub chats: Vec<String>,

    #[command(flatten)]
    pub filter: AccountFilter,

    /// Keep at least this many recent messages per chat
    #[arg(long, value_name = "N", default_value_t = 100)]
    pub depth: usize,

    /// Fetch the whole history of the chats (slow the first time, resumes where it stopped)
    #[arg(long, conflicts_with = "depth")]
    pub full: bool,

    /// Number of chats fetched in parallel
    #[arg(short, long, value_name = "N", default_value_t = 4, value_parser = clap::value_parser!(u16).range(1..=16))]
    pub jobs: u16,
}

#[derive(Debug, Subcommand)]
pub enum ChatsCommand {
    /// List chats, most recent activity first
    #[command(visible_alias = "ls")]
    List(ChatsListArgs),

    /// Search chats by title, or by participant with --participants
    Search {
        query: String,

        /// Match participant names instead of chat titles
        #[arg(long)]
        participants: bool,

        #[command(flatten)]
        filter: AccountFilter,

        /// Maximum number of chats
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },

    /// Show chat details and participants
    Show {
        /// Chat ID, local chat ID or title
        chat: String,
    },
}

#[derive(Debug, Args)]
pub struct ChatsListArgs {
    /// Maximum number of chats
    #[arg(short = 'n', long, default_value_t = 25)]
    pub limit: usize,

    /// Only chats with unread messages
    #[arg(long)]
    pub unread: bool,

    /// Only chats in this inbox
    #[arg(long, value_enum)]
    pub inbox: Option<Inbox>,

    /// Only direct chats or only groups
    #[arg(long = "type", value_enum)]
    pub kind: Option<ChatKind>,

    /// Only chats with this label (name or ID)
    #[arg(long)]
    pub label: Option<String>,

    /// Exclude muted chats
    #[arg(long)]
    pub no_muted: bool,

    #[command(flatten)]
    pub filter: AccountFilter,
}

#[derive(Debug, Args)]
pub struct AccountFilter {
    /// Only this account (account ID or network name, repeatable)
    #[arg(short, long = "account", value_name = "ACCOUNT")]
    pub accounts: Vec<String>,
}

#[derive(Debug, Args)]
pub struct TailArgs {
    /// Only these chats (ID, local chat ID or title)
    #[arg(value_name = "CHAT")]
    pub chats: Vec<String>,

    #[command(flatten)]
    pub filter: AccountFilter,

    /// Hide chats marked as muted
    #[arg(long)]
    pub no_muted: bool,

    /// Print WebSocket events exactly as received, one JSON object per line
    #[arg(long, conflicts_with_all = ["poll", "incoming", "no_muted", "all_events"])]
    pub raw: bool,

    #[command(flatten)]
    pub stream: StreamArgs,
}

#[derive(Debug, Args)]
pub struct FollowArgs {
    /// Chat ID, local chat ID or title
    pub chat: String,

    /// Number of earlier messages to show first
    #[arg(short = 'n', long, default_value_t = 10)]
    pub limit: usize,

    /// Show message IDs
    #[arg(long)]
    pub ids: bool,

    #[command(flatten)]
    pub stream: StreamArgs,
}

#[derive(Debug, Args)]
pub struct TuiArgs {
    /// Chat to open first (ID, local chat ID or title)
    pub chat: Option<String>,

    /// Inbox shown first (f switches it in the interface)
    #[arg(long, value_enum, default_value_t = Inbox::Primary)]
    pub inbox: Inbox,

    #[command(flatten)]
    pub filter: AccountFilter,

    /// Do not mark the open chat as read
    #[arg(long)]
    pub no_mark_read: bool,

    /// Leave the mouse to the terminal (to select text) instead of the interface
    #[arg(long)]
    pub no_mouse: bool,

    /// Do not show image previews
    #[arg(long)]
    pub no_images: bool,

    /// Poll the HTTP API instead of using the WebSocket
    #[arg(long)]
    pub poll: bool,
}

#[derive(Debug, Args)]
pub struct StreamArgs {
    /// Hide messages I send
    #[arg(long)]
    pub incoming: bool,

    /// Also show reactions and other message updates, and chat changes
    #[arg(long)]
    pub all_events: bool,

    /// Poll the HTTP API instead of using the WebSocket
    #[arg(long)]
    pub poll: bool,

    /// Seconds between polls (with --poll, or when the WebSocket is unavailable)
    #[arg(long, value_name = "SECONDS", default_value_t = 3.0, value_parser = parse_interval)]
    pub poll_interval: f64,

    /// Stop after this many messages or events
    #[arg(short = 'c', long, value_name = "N")]
    pub count: Option<usize>,
}

fn parse_interval(s: &str) -> Result<f64, String> {
    match s.parse::<f64>() {
        Ok(v) if (0.5..=3600.0).contains(&v) => Ok(v),
        _ => Err("expected a number of seconds between 0.5 and 3600".into()),
    }
}

#[derive(Debug, Args)]
pub struct SendArgs {
    /// Chat ID, local chat ID or title (titles must match a single chat)
    pub chat: String,

    /// Message text, Markdown allowed; `-` reads it from standard input
    #[arg(value_name = "TEXT")]
    pub text: Vec<String>,

    /// Attach this file (the text, if any, becomes its caption)
    #[arg(short, long, value_name = "PATH")]
    pub file: Option<PathBuf>,

    /// Reply to this message: an ID (see `messages list --ids`) or `last` (latest message from someone else)
    #[arg(short, long, value_name = "MESSAGE")]
    pub reply_to: Option<String>,

    #[command(flatten)]
    pub confirm: ConfirmArgs,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    /// Chat ID, local chat ID or title
    pub chat: String,

    /// Message ID, or `last` for my latest message
    pub message: String,

    /// New text, Markdown allowed; `-` reads it from standard input
    #[arg(value_name = "TEXT", required = true)]
    pub text: Vec<String>,

    #[command(flatten)]
    pub confirm: ConfirmArgs,
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    /// Chat ID, local chat ID or title
    pub chat: String,

    /// Message ID, or `last` for my latest message
    pub message: String,

    /// Delete it only for me (when the network supports it), not for everyone
    #[arg(long)]
    pub for_me: bool,

    #[command(flatten)]
    pub confirm: ConfirmArgs,
}

#[derive(Debug, Args)]
pub struct ReactArgs {
    /// Chat ID, local chat ID or title
    pub chat: String,

    /// Message ID, or `last` for the latest message from someone else
    pub message: String,

    /// Emoji or shortcode, e.g. 👍 or :thumbsup:
    pub reaction: String,

    /// Remove my reaction instead of adding it
    #[arg(long)]
    pub remove: bool,
}

#[derive(Debug, Args)]
pub struct MarkArgs {
    /// Chat IDs, local chat IDs or titles
    #[arg(value_name = "CHAT", required = true)]
    pub chats: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ConfirmArgs {
    /// Do not ask for confirmation (required when no terminal is available)
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct ArchiveArgs {
    /// Chat IDs, local chat IDs or titles. Without them, the filters select the chats
    #[arg(
        value_name = "CHAT",
        conflicts_with_all = ["older_than", "read", "muted", "low_priority", "kind", "label", "accounts", "all"]
    )]
    pub chats: Vec<String>,

    /// Only chats without activity for this long (30d, 4w, 1y), or since this date (2026-05-01)
    #[arg(long, value_name = "AGE")]
    pub older_than: Option<String>,

    /// Only chats without unread messages
    #[arg(long)]
    pub read: bool,

    /// Only muted chats
    #[arg(long)]
    pub muted: bool,

    /// Only low-priority chats
    #[arg(long)]
    pub low_priority: bool,

    /// Only direct chats or only groups
    #[arg(long = "type", value_enum)]
    pub kind: Option<ChatKind>,

    /// Only chats with this label (name or ID)
    #[arg(long)]
    pub label: Option<String>,

    #[command(flatten)]
    pub filter: AccountFilter,

    /// Select every chat (needed when no CHAT and no filter is given)
    #[arg(long)]
    pub all: bool,

    /// Maximum number of chats changed at once
    #[arg(short = 'n', long, default_value_t = 1000)]
    pub limit: usize,

    /// Only list the chats that would change
    #[arg(long)]
    pub dry_run: bool,

    #[command(flatten)]
    pub confirm: ConfirmArgs,
}

impl ArchiveArgs {
    pub fn has_filters(&self) -> bool {
        self.older_than.is_some()
            || self.read
            || self.muted
            || self.low_priority
            || self.kind.is_some()
            || self.label.is_some()
            || !self.filter.accounts.is_empty()
    }
}

#[derive(Debug, Args)]
pub struct RemindArgs {
    /// Chat ID, local chat ID or title
    pub chat: String,

    /// When: 30m, 2h, 3d, 18:00, tomorrow, tomorrow 14:00, friday, 2026-12-24 10:00… (a day alone means 09:00)
    #[arg(value_name = "WHEN", required_unless_present = "clear", conflicts_with = "clear")]
    pub when: Vec<String>,

    /// Cancel the reminder if someone writes in the chat before it triggers
    #[arg(long, conflicts_with = "clear")]
    pub cancel_on_reply: bool,

    /// Remove the chat's reminder
    #[arg(long)]
    pub clear: bool,
}

#[derive(Debug, Args)]
pub struct RemindersArgs {
    /// Maximum number of chats
    #[arg(short = 'n', long, default_value_t = 50)]
    pub limit: usize,

    #[command(flatten)]
    pub filter: AccountFilter,
}

#[derive(Debug, Args)]
pub struct InboxArgs {
    /// Maximum number of chats
    #[arg(short = 'n', long, default_value_t = 50)]
    pub limit: usize,

    /// Inbox to show
    #[arg(long, value_enum, default_value_t = Inbox::Primary)]
    pub inbox: Inbox,

    /// Exclude muted chats
    #[arg(long)]
    pub no_muted: bool,

    #[command(flatten)]
    pub filter: AccountFilter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Inbox {
    Primary,
    LowPriority,
    Archive,
}

impl Inbox {
    /// Server-side `inbox` filter. The primary inbox is filtered client-side instead
    /// ([`Inbox::keeps`]): Beeper's `inbox=primary` leaves out some networks' chats (e.g. Snapchat).
    pub fn server_filter(self) -> Option<&'static str> {
        match self {
            Self::Primary => None,
            Self::LowPriority => Some("low-priority"),
            Self::Archive => Some("archive"),
        }
    }

    pub fn keeps(self, chat: &beepcli_core::models::Chat) -> bool {
        match self {
            Self::Primary => chat.is_primary(),
            Self::LowPriority | Self::Archive => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ChatKind {
    Single,
    Group,
}

impl ChatKind {
    pub fn as_api(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Group => "group",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum MessagesCommand {
    /// Show the latest messages of a chat, oldest first
    #[command(visible_alias = "ls")]
    List {
        /// Chat ID, local chat ID or title
        chat: String,

        /// Number of messages
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: usize,

        /// Show message IDs
        #[arg(long)]
        ids: bool,
    },

    /// Search messages across all chats
    Search(MessagesSearchArgs),
}

#[derive(Debug, Args)]
pub struct MessagesSearchArgs {
    /// Words to search for (literal match, all words must appear)
    pub query: Option<String>,

    /// Only in this chat (ID, local ID or title, repeatable)
    #[arg(short, long = "chat", value_name = "CHAT")]
    pub chats: Vec<String>,

    #[command(flatten)]
    pub filter: AccountFilter,

    /// `me`, `others` or a user ID
    #[arg(long)]
    pub sender: Option<String>,

    /// Only messages after this date (YYYY-MM-DD, RFC 3339 or 30m/2h/7d/4w/1y ago)
    #[arg(long, value_name = "DATE")]
    pub after: Option<String>,

    /// Only messages before this date
    #[arg(long, value_name = "DATE")]
    pub before: Option<String>,

    /// Only messages with this kind of media (repeatable)
    #[arg(long, value_enum)]
    pub media: Vec<Media>,

    /// Only direct chats or only groups
    #[arg(long = "type", value_enum)]
    pub kind: Option<ChatKind>,

    /// Include low-priority chats
    #[arg(long)]
    pub low_priority: bool,

    /// Maximum number of messages
    #[arg(short = 'n', long, default_value_t = 20)]
    pub limit: usize,

    /// Search the local index (see `beepcli index`): faster, offline, ignores accents, matches word prefixes
    #[arg(long)]
    pub local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Media {
    Any,
    Image,
    Video,
    Link,
    File,
}

impl Media {
    pub fn as_api(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Image => "image",
            Self::Video => "video",
            Self::Link => "link",
            Self::File => "file",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ApiCommand {
    /// GET an API path and print the JSON response, e.g. `beepcli api get /v1/chats -q limit=5`
    Get {
        path: String,

        /// Query parameter as key=value (repeatable)
        #[arg(short, long = "query", value_name = "KEY=VALUE", value_parser = parse_key_value)]
        query: Vec<(String, String)>,
    },
}

fn parse_key_value(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .ok_or_else(|| format!("expected KEY=VALUE, got `{s}`"))
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Log in through the browser: approve beepcli in Beeper Desktop, the token is saved in the keychain
    ///
    /// Uses OAuth with PKCE: beepcli registers itself with Beeper Desktop, opens the authorization page
    /// and waits for the approval on a local port.
    Login(LoginArgs),

    /// Revoke the stored token in Beeper Desktop and remove it from the system keychain
    Logout,

    /// Store an access token created by hand in the system keychain
    ///
    /// Create the token in Beeper Desktop: Settings → Developers → Approved connections → "+".
    Set {
        /// Read the token from standard input instead of prompting
        #[arg(long)]
        stdin: bool,

        /// Store the token without checking it against Beeper Desktop
        #[arg(long)]
        no_verify: bool,
    },

    /// Show where the token comes from and whether Beeper Desktop accepts it
    Status,

    /// Remove the stored token from the system keychain, without revoking it
    Clear,
}

#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Permissions to request (comma-separated)
    #[arg(long, value_enum, value_delimiter = ',', default_value = "read,write")]
    pub scope: Vec<Scope>,

    /// Print the authorization URL instead of opening the browser
    #[arg(long)]
    pub no_browser: bool,

    /// Local port for the browser redirect (default: any free port)
    #[arg(long, default_value_t = 0)]
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Scope {
    /// Read accounts, chats and messages
    Read,
    /// Send, edit and delete messages, change chats
    Write,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn output_flags_are_exclusive() {
        assert!(Cli::try_parse_from(["beepcli", "accounts", "--json", "--template", "x"]).is_err());
        assert!(Cli::try_parse_from(["beepcli", "accounts", "--json", "--jq", "."]).is_ok());
        assert!(Cli::try_parse_from(["beepcli", "accounts", "--template", "x", "--jq", "."]).is_err());
        assert!(Cli::try_parse_from(["beepcli", "--jq", ".", "accounts"]).is_ok());
    }

    #[test]
    fn write_arguments() {
        let cli = Cli::try_parse_from(["beepcli", "send", "Bob", "hello", "there", "-r", "last", "-y"]).unwrap();
        let Command::Send(args) = cli.command else {
            panic!("wrong command")
        };
        assert_eq!(
            (args.text.join(" "), args.reply_to.as_deref()),
            ("hello there".into(), Some("last"))
        );
        assert!(args.confirm.yes && !cli.read_only);
        assert!(
            Cli::try_parse_from(["beepcli", "edit", "Bob", "42"]).is_err(),
            "edit needs a text"
        );
        assert!(Cli::try_parse_from(["beepcli", "mark-read"]).is_err());
        assert!(
            Cli::try_parse_from(["beepcli", "send", "Bob", "x", "--read-only"])
                .unwrap()
                .read_only
        );
    }

    #[test]
    fn archive_and_remind_arguments() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["beepcli"], args].concat());
        let Command::Archive(args) = parse(&["archive", "--read", "--older-than", "30d", "--dry-run"])
            .unwrap()
            .command
        else {
            panic!("wrong command")
        };
        assert!(args.has_filters() && args.chats.is_empty() && args.dry_run);
        let Command::Unarchive(args) = parse(&["unarchive", "Bob", "Alice"]).unwrap().command else {
            panic!("wrong command")
        };
        assert!(!args.has_filters() && args.chats.len() == 2);
        assert!(
            parse(&["archive", "Bob", "--read"]).is_err(),
            "names and filters are exclusive"
        );
        assert!(parse(&["archive", "Bob", "-a", "whatsapp"]).is_err());

        let Command::Remind(args) = parse(&["remind", "Bob", "tomorrow", "14:00"]).unwrap().command else {
            panic!("wrong command")
        };
        assert_eq!(args.when.join(" "), "tomorrow 14:00");
        assert!(parse(&["remind", "Bob"]).is_err(), "WHEN or --clear is required");
        assert!(parse(&["remind", "Bob", "--clear"]).is_ok());
        assert!(parse(&["remind", "Bob", "2h", "--clear"]).is_err());
    }

    #[test]
    fn primary_inbox_is_filtered_client_side() {
        let chat = |archived: bool, low: bool| -> beepcli_core::models::Chat {
            serde_json::from_value(
                serde_json::json!({"id": "!c:x", "accountID": "snapchat", "network": "Snapchat",
                "title": "t", "type": "single", "unreadCount": 1, "isArchived": archived, "isLowPriority": low}),
            )
            .unwrap()
        };
        assert_eq!(Inbox::Primary.server_filter(), None);
        assert_eq!(Inbox::Archive.server_filter(), Some("archive"));
        assert!(Inbox::Primary.keeps(&chat(false, false)));
        assert!(!Inbox::Primary.keeps(&chat(true, false)));
        assert!(!Inbox::Primary.keeps(&chat(false, true)));
    }

    #[test]
    fn api_query_pairs() {
        let cli = Cli::try_parse_from(["beepcli", "api", "get", "/v1/chats", "-q", "limit=5", "-q", "a=b=c"]).unwrap();
        let Command::Api(ApiCommand::Get { query, .. }) = cli.command else {
            panic!("wrong command")
        };
        assert_eq!(query, [("limit".into(), "5".into()), ("a".into(), "b=c".into())]);
        assert!(Cli::try_parse_from(["beepcli", "api", "get", "/v1/chats", "-q", "nokey"]).is_err());
    }
}
