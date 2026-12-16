//! State and behaviour of the TUI, without I/O: [`Event`]s come in, [`Task`]s for the runtime
//! come out, and [`super::ui`] draws the state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use beepcli_core::live::{Change, FeedItem, Status};
use beepcli_core::models::{Account, Attachment, Chat, Message, Page};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use image::DynamicImage;
use ratatui::layout::{Position, Rect};
use ratatui_image::picker::Picker;

use super::editor::Editor;
use super::gallery::Gallery;
use super::voice::Waveform;
use crate::cli::Inbox;
use crate::commands::chats::sort_recent;
use crate::commands::messages::sort_chronologically;
use crate::format;
use crate::media::MediaFile;
use crate::resolve::fold;

/// Reactions picked with the keys 1 to 6.
pub const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
const TOAST_TIME: Duration = Duration::from_secs(4);
const ERROR_TIME: Duration = Duration::from_secs(8);
/// Sent messages stay as placeholders until the live feed delivers them, at most this long.
const SENT_KEEP: Duration = Duration::from_secs(20);
/// More chats are loaded when fewer than this many remain below the visible ones.
const LIST_MARGIN: usize = 10;

/// Input for [`App::update`].
#[derive(Debug)]
pub enum Event {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    /// The terminal window gained (`true`) or lost focus.
    Focus(bool),
    /// Once a second, and after resizes.
    Tick,
    Feed(FeedItem),
    /// The live feed stopped for good (e.g. the token was revoked).
    FeedFailed(String),
    /// A page of chats; `next` is the cursor of the following page, if any.
    ChatsLoaded {
        generation: u64,
        result: Result<(Vec<Chat>, Option<String>), String>,
    },
    MessagesLoaded {
        chat_id: String,
        older: bool,
        result: Result<Page<Message>, String>,
    },
    ChatFetched {
        chat_id: String,
        result: Result<Box<Chat>, String>,
    },
    Sent {
        chat_id: String,
        local_id: u64,
        result: Result<(), String>,
    },
    /// Result of another change ([`Task::is_change`]); `done` is the message shown on success.
    Done {
        chat_id: String,
        done: String,
        result: Result<(), String>,
    },
    /// An image to preview, or `None` if it cannot be shown.
    PreviewLoaded {
        url: String,
        image: Option<Arc<DynamicImage>>,
    },
    /// A file opened with the default application, or why it could not be.
    Opened(Result<(), String>),
    /// The waveform of a voice note, or `None` if it cannot be computed.
    WaveformLoaded {
        url: String,
        wave: Option<Arc<Waveform>>,
    },
    Playback {
        id: u64,
        state: Playback,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Playback {
    /// Playing from `at`.
    Started {
        at: Duration,
    },
    Ended,
    Failed(String),
}

/// Work for the runtime: API calls whose result comes back as an [`Event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Task {
    LoadChats {
        generation: u64,
        source: Source,
        cursor: Option<String>,
    },
    LoadMessages {
        chat_id: String,
        cursor: Option<String>,
    },
    FetchChat {
        chat_id: String,
    },
    Send {
        chat_id: String,
        local_id: u64,
        text: Option<String>,
        reply_to: Option<String>,
        /// File to upload and send, as typed (`~` not expanded yet).
        file: Option<String>,
    },
    Edit {
        chat_id: String,
        message_id: String,
        text: String,
    },
    Delete {
        chat_id: String,
        message_id: String,
    },
    React {
        chat_id: String,
        message_id: String,
        key: String,
        remove: bool,
    },
    MarkRead {
        chat_id: String,
        read: bool,
        /// Marked read because the chat is open: no confirmation shown.
        auto: bool,
    },
    Archive {
        chat_id: String,
        archived: bool,
    },
    LoadPreview {
        url: String,
    },
    Open {
        file: MediaFile,
    },
    LoadWaveform {
        url: String,
        file: MediaFile,
    },
    /// Plays an audio file from `from`, stopping the one playing, or resumes playback `id`.
    Play {
        id: u64,
        file: MediaFile,
        from: Duration,
    },
    PausePlayback,
}

impl Task {
    /// Message shown once a change succeeds.
    pub fn done_message(&self) -> String {
        match self {
            Task::Edit { .. } => "Message edited".into(),
            Task::Delete { .. } => "Message deleted".into(),
            Task::React { key, remove: false, .. } => format!("Reacted {key}"),
            Task::React { key, remove: true, .. } => format!("Reaction {key} removed"),
            Task::MarkRead { auto: true, .. } => String::new(),
            Task::MarkRead { read: true, .. } => "Marked as read".into(),
            Task::MarkRead { read: false, .. } => "Marked as unread".into(),
            Task::Archive { archived: true, .. } => "Archived".into(),
            Task::Archive { archived: false, .. } => "Moved back to the inbox".into(),
            _ => String::new(),
        }
    }
}

/// Which chats the list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Inbox { inbox: Inbox, unread: bool },
    Search(String),
}

impl Source {
    pub fn title(&self) -> String {
        match self {
            Source::Inbox { inbox, unread } => {
                let name = match inbox {
                    Inbox::Primary => "Inbox",
                    Inbox::LowPriority => "Low priority",
                    Inbox::Archive => "Archive",
                };
                if *unread {
                    format!("{name} · unread")
                } else {
                    name.into()
                }
            }
            Source::Search(query) => format!("Search: {query}"),
        }
    }

    /// Whether a chat belongs in this list (for chats that change or appear live).
    fn keeps(&self, chat: &Chat) -> bool {
        match self {
            Source::Inbox { inbox, unread } => {
                let in_inbox = match inbox {
                    Inbox::Primary => chat.is_primary(),
                    Inbox::LowPriority => chat.is_low_priority == Some(true) && chat.is_archived != Some(true),
                    Inbox::Archive => chat.is_archived == Some(true),
                };
                in_inbox && (!unread || chat.has_unread())
            }
            Source::Search(_) => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Chats,
    Messages,
    Compose,
}

#[derive(Debug)]
pub enum Modal {
    /// First line shown: the help scrolls when the terminal is too short for it.
    Help {
        scroll: usize,
    },
    Confirm {
        prompt: String,
        task: Task,
    },
    React {
        chat_id: String,
        message_id: String,
        editor: Editor,
    },
}

/// What Enter does in the composer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Compose {
    #[default]
    Message,
    Reply(String),
    Edit(String),
}

#[derive(Debug, Default)]
pub struct Draft {
    pub editor: Editor,
    pub mode: Compose,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingState {
    Sending,
    Sent(Instant),
    Failed(String),
}

/// A message being sent, shown until the live feed delivers the real one.
#[derive(Debug, Clone)]
pub struct Pending {
    pub local_id: u64,
    pub text: String,
    pub state: PendingState,
}

pub struct Conversation {
    pub chat: Chat,
    /// Chronological.
    pub messages: Vec<Message>,
    /// Cursor for older messages, if there are any.
    pub older: Option<String>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub pending: Vec<Pending>,
    /// Selected message; `None` keeps the view on the latest messages.
    pub selected: Option<String>,
    /// First visible line, kept by the UI.
    pub offset: usize,
    /// Set by the UI when the messages do not fill the view.
    pub underfilled: bool,
}

impl Conversation {
    fn new(chat: Chat) -> Self {
        Self {
            chat,
            messages: Vec::new(),
            older: None,
            loading: false,
            loaded: false,
            error: None,
            pending: Vec::new(),
            selected: None,
            offset: 0,
            underfilled: false,
        }
    }

    /// Messages worth showing: not hidden, and not reaction events (reactions are shown inline).
    pub fn shown(&self) -> impl Iterator<Item = &Message> {
        self.messages.iter().filter(|m| is_shown(m))
    }

    pub fn selected_message(&self) -> Option<&Message> {
        let id = self.selected.as_deref()?;
        self.messages.iter().find(|m| m.id == id)
    }

    fn upsert(&mut self, message: Message) {
        match self.messages.iter_mut().find(|m| m.id == message.id) {
            Some(existing) => *existing = message,
            None => {
                self.messages.push(message);
                sort_chronologically(&mut self.messages);
            }
        }
    }
}

pub fn is_shown(m: &Message) -> bool {
    m.is_hidden != Some(true) && m.kind.as_deref() != Some("REACTION")
}

/// Live connection state, for the status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub polling: bool,
    /// Connection lost and being retried, or stopped for good.
    pub problem: Option<String>,
    pub stopped: bool,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub error: bool,
    at: Instant,
}

/// Screen areas from the last draw, for mouse clicks and paging.
#[derive(Debug, Default, Clone, Copy)]
pub struct Areas {
    pub list: Rect,
    /// Number of chats that fit in the list.
    pub list_rows: usize,
    pub messages: Rect,
    pub compose: Rect,
}

/// The audio file being played, or paused.
#[derive(Debug, Clone, PartialEq)]
pub struct Playing {
    pub id: u64,
    pub message_id: String,
    pub index: usize,
    pub file: MediaFile,
    pub state: PlayState,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlayState {
    /// Until the player starts (the file may have to be downloaded first).
    Preparing {
        from: Duration,
    },
    Playing {
        since: Instant,
        from: Duration,
    },
    Paused {
        at: Duration,
    },
}

impl Playing {
    /// How far the playback is.
    pub fn position(&self) -> Duration {
        match self.state {
            PlayState::Preparing { from } => from,
            PlayState::Playing { since, from } => from + since.elapsed(),
            PlayState::Paused { at } => at,
        }
    }

    pub fn is_playing(&self) -> bool {
        matches!(self.state, PlayState::Playing { .. })
    }
}

pub struct Options {
    pub read_only: bool,
    pub auto_read: bool,
    pub inbox: Inbox,
    pub accounts: Vec<Account>,
    /// Only these accounts (all when empty).
    pub account_ids: Vec<String>,
    pub polling: bool,
    /// How to draw image previews; `None` turns them off.
    pub picker: Option<Picker>,
}

pub struct App {
    pub read_only: bool,
    auto_read: bool,
    accounts: Vec<Account>,
    account_ids: Vec<String>,

    pub source: Source,
    /// Inbox to go back to after a search.
    inbox_source: Source,
    generation: u64,
    pub chats: Vec<Chat>,
    next_page: Option<String>,
    pub loading_chats: bool,
    pub list_error: Option<String>,
    pub selected: Option<String>,
    pub list_offset: usize,
    /// Last message of each chat, from the chat list and live messages.
    pub previews: HashMap<String, Message>,
    /// Search being typed: filters the loaded chats, Enter searches all chats.
    pub search: Option<Editor>,

    pub open: Option<String>,
    pub conversations: HashMap<String, Conversation>,
    pub drafts: HashMap<String, Draft>,
    pub focus: Focus,
    pub modal: Option<Modal>,
    pub connection: Connection,
    pub toast: Option<Toast>,
    pub areas: Areas,
    terminal_focused: bool,
    fetching: HashSet<String>,
    refetch: HashSet<String>,
    marking: HashSet<String>,
    /// Last activity of each chat when it was marked read automatically, so that a chat the API
    /// still reports as unread (stale or failed) is not marked again until something new happens.
    auto_read_at: HashMap<String, Option<String>>,
    /// Chats marked unread by hand: not marked read again while they stay open.
    kept_unread: HashSet<String>,
    next_local_id: u64,
    pub gallery: Gallery,
    pub playing: Option<Playing>,
    next_play_id: u64,
    pub quit: bool,
}

impl App {
    pub fn new(opts: Options) -> Self {
        let source = Source::Inbox {
            inbox: opts.inbox,
            unread: false,
        };
        Self {
            read_only: opts.read_only,
            auto_read: opts.auto_read,
            accounts: opts.accounts,
            account_ids: opts.account_ids,
            inbox_source: source.clone(),
            source,
            generation: 0,
            chats: Vec::new(),
            next_page: None,
            loading_chats: false,
            list_error: None,
            selected: None,
            list_offset: 0,
            previews: HashMap::new(),
            search: None,
            open: None,
            conversations: HashMap::new(),
            drafts: HashMap::new(),
            focus: Focus::Chats,
            modal: None,
            connection: Connection {
                polling: opts.polling,
                problem: None,
                stopped: false,
            },
            toast: None,
            areas: Areas::default(),
            terminal_focused: true,
            fetching: HashSet::new(),
            refetch: HashSet::new(),
            marking: HashSet::new(),
            auto_read_at: HashMap::new(),
            kept_unread: HashSet::new(),
            next_local_id: 1,
            gallery: Gallery::new(opts.picker),
            playing: None,
            next_play_id: 1,
            quit: false,
        }
    }

    /// First tasks: load the list, and open `chat` if given.
    pub fn start(&mut self, chat: Option<Chat>) -> Vec<Task> {
        let mut tasks = self.set_source(self.source.clone());
        if let Some(chat) = chat {
            self.selected = Some(chat.id.clone());
            tasks.extend(self.open_chat(chat));
            self.focus_compose();
        }
        tasks
    }

    pub fn update(&mut self, event: Event) -> Vec<Task> {
        match event {
            Event::Key(key) => self.on_key(key),
            Event::Mouse(mouse) => self.on_mouse(mouse),
            Event::Paste(text) => {
                self.on_paste(&text);
                Vec::new()
            }
            Event::Focus(focused) => {
                self.terminal_focused = focused;
                self.mark_open_read()
            }
            Event::Tick => {
                self.on_tick();
                Vec::new()
            }
            Event::Feed(item) => self.on_feed(item),
            Event::FeedFailed(error) => {
                self.connection.problem = Some(error.clone());
                self.connection.stopped = true;
                self.error(format!("Live updates stopped: {error}"));
                Vec::new()
            }
            Event::ChatsLoaded { generation, result } => {
                self.on_chats(generation, result);
                Vec::new()
            }
            Event::MessagesLoaded { chat_id, older, result } => self.on_messages(&chat_id, older, result),
            Event::ChatFetched { chat_id, result } => self.on_chat_fetched(&chat_id, result),
            Event::Sent {
                chat_id,
                local_id,
                result,
            } => {
                self.on_sent(&chat_id, local_id, result);
                Vec::new()
            }
            Event::Done { chat_id, done, result } => {
                self.marking.remove(&chat_id);
                match result {
                    Ok(()) if done.is_empty() => {}
                    Ok(()) => self.info(done),
                    Err(e) => self.error(e),
                }
                self.fetch_chat(&chat_id)
            }
            Event::PreviewLoaded { url, image } => {
                self.gallery.loaded(url, image);
                Vec::new()
            }
            Event::Opened(result) => {
                match result {
                    Ok(()) => self.toast = None,
                    Err(e) => self.error(format!("Cannot open the file: {e}")),
                }
                Vec::new()
            }
            Event::WaveformLoaded { url, wave } => {
                self.gallery.wave_loaded(url, wave);
                Vec::new()
            }
            Event::Playback { id, state } => {
                self.on_playback(id, state);
                Vec::new()
            }
        }
    }

    /// Loads more chats or older messages when the last draw showed they are needed.
    pub fn after_draw(&mut self) -> Vec<Task> {
        let mut tasks: Vec<Task> = (self.gallery.take_wanted().into_iter())
            .map(|url| Task::LoadPreview { url })
            .collect();
        tasks
            .extend((self.gallery.take_wanted_waves().into_iter()).map(|(url, file)| Task::LoadWaveform { url, file }));
        if !self.loading_chats
            && self.search.is_none()
            && self.next_page.is_some()
            && self.chats.len() < self.list_offset + self.areas.list_rows + LIST_MARGIN
        {
            self.loading_chats = true;
            tasks.push(Task::LoadChats {
                generation: self.generation,
                source: self.source.clone(),
                cursor: self.next_page.clone(),
            });
        }
        if let Some(conv) = self.open.as_ref().and_then(|id| self.conversations.get_mut(id))
            && conv.underfilled
            && !conv.loading
            && conv.older.is_some()
        {
            conv.loading = true;
            tasks.push(Task::LoadMessages {
                chat_id: conv.chat.id.clone(),
                cursor: conv.older.clone(),
            });
        }
        tasks
    }

    // ── Accessors for the UI ──

    pub fn open_conversation(&self) -> Option<&Conversation> {
        self.open.as_ref().and_then(|id| self.conversations.get(id))
    }

    pub fn draft(&self, chat_id: &str) -> Option<&Draft> {
        self.drafts.get(chat_id)
    }

    /// Indices into `chats` of the chats shown, filtered by the search being typed.
    pub fn visible_chats(&self) -> Vec<usize> {
        let query = self.search.as_ref().map(|e| fold(e.text().trim()));
        self.chats
            .iter()
            .enumerate()
            .filter(|(_, c)| query.as_ref().is_none_or(|q| fold(&c.title).contains(q.as_str())))
            .map(|(i, _)| i)
            .collect()
    }

    /// My user ID on the account of a chat, to recognise my reactions.
    pub fn my_id(&self, account_id: &str) -> Option<&str> {
        self.accounts
            .iter()
            .find(|a| a.account_id == account_id)
            .map(|a| a.user.id.as_str())
    }

    pub fn unread_chats(&self) -> usize {
        self.chats.iter().filter(|c| c.has_unread()).count()
    }

    // ── Messages for the user ──

    fn info(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            error: false,
            at: Instant::now(),
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            error: true,
            at: Instant::now(),
        });
    }

    fn on_tick(&mut self) {
        if let Some(toast) = &self.toast {
            let keep = if toast.error { ERROR_TIME } else { TOAST_TIME };
            if toast.at.elapsed() >= keep {
                self.toast = None;
            }
        }
        for conv in self.conversations.values_mut() {
            conv.pending
                .retain(|p| !matches!(p.state, PendingState::Sent(at) if at.elapsed() >= SENT_KEEP));
        }
    }

    // ── Chat list ──

    fn set_source(&mut self, source: Source) -> Vec<Task> {
        if matches!(source, Source::Inbox { .. }) {
            self.inbox_source = source.clone();
        }
        self.generation += 1;
        self.source = source.clone();
        self.chats.clear();
        self.next_page = None;
        self.loading_chats = true;
        self.list_error = None;
        self.list_offset = 0;
        vec![Task::LoadChats {
            generation: self.generation,
            source,
            cursor: None,
        }]
    }

    fn on_chats(&mut self, generation: u64, result: Result<(Vec<Chat>, Option<String>), String>) {
        if generation != self.generation {
            return;
        }
        self.loading_chats = false;
        match result {
            Ok((chats, next)) => {
                self.next_page = next;
                for mut chat in chats {
                    if let Some(preview) = chat.preview.take() {
                        self.note_preview(*preview);
                    }
                    let primary_filter = matches!(
                        self.source,
                        Source::Inbox {
                            inbox: Inbox::Primary,
                            ..
                        }
                    );
                    if (primary_filter && !self.source.keeps(&chat)) || self.chats.iter().any(|c| c.id == chat.id) {
                        continue;
                    }
                    self.chats.push(chat);
                }
                self.sort_chats();
                let selected_shown = self
                    .selected
                    .as_ref()
                    .is_some_and(|id| self.chats.iter().any(|c| &c.id == id));
                if !selected_shown {
                    self.selected = self.chats.first().map(|c| c.id.clone());
                }
            }
            Err(e) => {
                self.next_page = None;
                self.list_error = Some(e);
            }
        }
    }

    fn sort_chats(&mut self) {
        sort_recent(&mut self.chats);
    }

    fn move_selection(&mut self, delta: isize) {
        let visible = self.visible_chats();
        if visible.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|id| visible.iter().position(|&i| &self.chats[i].id == id));
        let next = match current {
            Some(pos) => pos.saturating_add_signed(delta).min(visible.len() - 1),
            None => 0,
        };
        self.selected = Some(self.chats[visible[next]].id.clone());
    }

    fn select_edge(&mut self, last: bool) {
        let visible = self.visible_chats();
        let pick = if last { visible.last() } else { visible.first() };
        if let Some(&i) = pick {
            self.selected = Some(self.chats[i].id.clone());
        }
    }

    fn selected_chat(&self) -> Option<&Chat> {
        let id = self.selected.as_ref()?;
        self.chats.iter().find(|c| &c.id == id)
    }

    /// Records `message` as the last message of its chat if it is newer.
    fn note_preview(&mut self, message: Message) {
        if !is_shown(&message) {
            return;
        }
        let newer = match self.previews.get(&message.chat_id) {
            Some(old) => old.id == message.id || is_after(&message, old),
            None => true,
        };
        if newer {
            self.previews.insert(message.chat_id.clone(), message);
        }
    }

    fn fetch_chat(&mut self, chat_id: &str) -> Vec<Task> {
        if self.fetching.contains(chat_id) {
            self.refetch.insert(chat_id.to_owned());
            return Vec::new();
        }
        self.fetching.insert(chat_id.to_owned());
        vec![Task::FetchChat {
            chat_id: chat_id.to_owned(),
        }]
    }

    fn on_chat_fetched(&mut self, chat_id: &str, result: Result<Box<Chat>, String>) -> Vec<Task> {
        self.fetching.remove(chat_id);
        let mut tasks = Vec::new();
        if self.refetch.remove(chat_id) {
            tasks.extend(self.fetch_chat(chat_id));
        }
        let Ok(mut chat) = result.map(|c| *c) else {
            return tasks;
        };
        if !self.account_ids.is_empty() && !self.account_ids.contains(&chat.account_id) {
            return tasks;
        }
        if let Some(preview) = chat.preview.take() {
            self.note_preview(*preview);
        }
        if let Some(conv) = self.conversations.get_mut(chat_id) {
            conv.chat = chat.clone();
        }
        let pinned = self.open.as_deref() == Some(chat_id) || self.selected.as_deref() == Some(chat_id);
        let keeps = self.source.keeps(&chat);
        match self.chats.iter().position(|c| c.id == chat_id) {
            Some(i) if keeps || pinned => self.chats[i] = chat,
            Some(i) => {
                self.chats.remove(i);
            }
            None if keeps && !matches!(self.source, Source::Search(_)) => self.chats.push(chat),
            None => {}
        }
        self.sort_chats();
        tasks.extend(self.mark_open_read());
        tasks
    }

    /// Marks the open chat as read if it has unread messages and the user can see it.
    fn mark_open_read(&mut self) -> Vec<Task> {
        let Some(id) = self.open.clone() else {
            return Vec::new();
        };
        let Some(chat) = self
            .chats
            .iter()
            .find(|c| c.id == id)
            .or(self.conversations.get(&id).map(|c| &c.chat))
        else {
            return Vec::new();
        };
        let activity = chat.last_activity.clone();
        if !chat.has_unread()
            || self.auto_read_at.get(&id) == Some(&activity)
            || !self.auto_read
            || self.read_only
            || !self.terminal_focused
            || self.marking.contains(&id)
            || self.kept_unread.contains(&id)
        {
            return Vec::new();
        }
        self.marking.insert(id.clone());
        self.auto_read_at.insert(id.clone(), activity);
        self.set_read_locally(&id, true);
        vec![Task::MarkRead {
            chat_id: id,
            read: true,
            auto: true,
        }]
    }

    fn set_read_locally(&mut self, chat_id: &str, read: bool) {
        let update = |c: &mut Chat| {
            if read {
                c.unread_count = 0;
                c.unread_mentions_count = None;
                c.is_marked_unread = Some(false);
            } else {
                c.is_marked_unread = Some(true);
            }
        };
        if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat_id) {
            update(c);
        }
        if let Some(conv) = self.conversations.get_mut(chat_id) {
            update(&mut conv.chat);
        }
    }

    // ── Conversations ──

    fn open_chat(&mut self, chat: Chat) -> Vec<Task> {
        let id = chat.id.clone();
        self.open = Some(id.clone());
        self.kept_unread.remove(&id);
        let mut tasks = Vec::new();
        let conv = self
            .conversations
            .entry(id.clone())
            .or_insert_with(|| Conversation::new(chat));
        conv.selected = None;
        if !conv.loaded && !conv.loading {
            conv.loading = true;
            conv.error = None;
            tasks.push(Task::LoadMessages {
                chat_id: id,
                cursor: None,
            });
        }
        tasks.extend(self.mark_open_read());
        tasks
    }

    fn open_selected(&mut self) -> Vec<Task> {
        match self.selected_chat().cloned() {
            Some(chat) => self.open_chat(chat),
            None => Vec::new(),
        }
    }

    fn on_messages(&mut self, chat_id: &str, older: bool, result: Result<Page<Message>, String>) -> Vec<Task> {
        let Some(conv) = self.conversations.get_mut(chat_id) else {
            return Vec::new();
        };
        conv.loading = false;
        match result {
            Ok(page) => {
                if !older || conv.older.is_some() {
                    conv.older = if page.has_more { page.oldest_cursor } else { None };
                }
                for m in page.items {
                    if !conv.messages.iter().any(|x| x.id == m.id) {
                        conv.messages.push(m);
                    }
                }
                sort_chronologically(&mut conv.messages);
                conv.loaded = true;
                let last = conv.shown().last().cloned();
                if let Some(last) = last {
                    self.note_preview(last);
                }
            }
            Err(e) => {
                conv.error = Some(e.clone());
                self.error(format!("Could not load messages: {e}"));
            }
        }
        Vec::new()
    }

    fn on_feed(&mut self, item: FeedItem) -> Vec<Task> {
        match item {
            FeedItem::Message { change, message } => self.on_live_message(change, *message),
            FeedItem::MessagesDeleted { chat_id, ids } => {
                if let Some(conv) = self.conversations.get_mut(&chat_id) {
                    conv.messages.retain(|m| !ids.contains(&m.id));
                }
                Vec::new()
            }
            FeedItem::ChatUpserted { chat_id } => self.fetch_chat(&chat_id),
            FeedItem::ChatDeleted { chat_id } => {
                self.chats.retain(|c| c.id != chat_id);
                Vec::new()
            }
            FeedItem::Raw(_) => Vec::new(),
            FeedItem::Status(status) => {
                match status {
                    Status::Polling { .. } => {
                        self.connection.polling = true;
                        self.connection.problem = None;
                    }
                    Status::Disconnected { reason } => self.connection.problem = Some(reason),
                    Status::Reconnected { .. } => self.connection.problem = None,
                }
                Vec::new()
            }
        }
    }

    fn on_live_message(&mut self, change: Change, message: Message) -> Vec<Task> {
        if !self.account_ids.is_empty() && !self.account_ids.contains(&message.account_id) {
            return Vec::new();
        }
        let chat_id = message.chat_id.clone();
        if let Some(conv) = self.conversations.get_mut(&chat_id) {
            if change == Change::New && message.is_from_me() {
                let sent = conv
                    .pending
                    .iter()
                    .position(|p| matches!(p.state, PendingState::Sent(_)))
                    .or_else(|| conv.pending.iter().position(|p| p.state == PendingState::Sending));
                if let Some(i) = sent {
                    conv.pending.remove(i);
                }
            }
            if conv.loaded {
                conv.upsert(message.clone());
            }
        }
        if change == Change::New
            && let Some(chat) = self.chats.iter_mut().find(|c| c.id == chat_id)
        {
            let newer = match (
                chat.last_activity.as_deref().and_then(format::parse_time),
                format::parse_time(&message.timestamp),
            ) {
                (Some(old), Some(new)) => new > old,
                (None, Some(_)) => true,
                _ => false,
            };
            if newer {
                chat.last_activity = Some(message.timestamp.clone());
                self.sort_chats();
            }
        }
        self.note_preview(message);
        if change == Change::New {
            self.fetch_chat(&chat_id)
        } else {
            Vec::new()
        }
    }

    fn on_sent(&mut self, chat_id: &str, local_id: u64, result: Result<(), String>) {
        let Some(conv) = self.conversations.get_mut(chat_id) else {
            return;
        };
        let Some(pending) = conv.pending.iter_mut().find(|p| p.local_id == local_id) else {
            return;
        };
        match result {
            Ok(()) => pending.state = PendingState::Sent(Instant::now()),
            Err(e) => {
                pending.state = PendingState::Failed(e.clone());
                let text = pending.text.clone();
                let draft = self.drafts.entry(chat_id.to_owned()).or_default();
                if draft.editor.is_blank() {
                    draft.editor = Editor::with_text(&text);
                }
                self.error(format!("Not sent: {e}"));
            }
        }
    }

    /// Moves the message selection; going above the first loaded message loads older ones.
    fn select_message(&mut self, delta: isize) -> Vec<Task> {
        let Some(conv) = self.open.as_ref().and_then(|id| self.conversations.get_mut(id)) else {
            return Vec::new();
        };
        let ids: Vec<&str> = conv.shown().map(|m| m.id.as_str()).collect();
        if ids.is_empty() {
            return Vec::new();
        }
        let current = conv
            .selected
            .as_deref()
            .and_then(|id| ids.iter().position(|&x| x == id))
            .unwrap_or(ids.len());
        let wanted = current as isize + delta;
        let next = wanted.clamp(0, ids.len() as isize - 1) as usize;
        conv.selected = Some(ids[next].to_owned());
        if wanted < 0 && conv.older.is_some() && !conv.loading {
            conv.loading = true;
            return vec![Task::LoadMessages {
                chat_id: conv.chat.id.clone(),
                cursor: conv.older.clone(),
            }];
        }
        Vec::new()
    }

    fn select_last_message(&mut self) {
        if let Some(conv) = self.open.as_ref().and_then(|id| self.conversations.get_mut(id)) {
            conv.selected = conv.shown().last().map(|m| m.id.clone());
        }
    }

    fn clear_message_selection(&mut self) {
        if let Some(conv) = self.open.as_ref().and_then(|id| self.conversations.get_mut(id)) {
            conv.selected = None;
        }
    }

    // ── Focus and keys ──

    fn focus_compose(&mut self) {
        if self.open.is_none() {
            return;
        }
        if self.read_only {
            self.error("Read-only mode: sending is disabled");
            self.focus = Focus::Messages;
            return;
        }
        self.focus = Focus::Compose;
    }

    fn focus_messages(&mut self) {
        if self.open.is_some() {
            self.focus = Focus::Messages;
            let none_selected = self.open_conversation().is_some_and(|c| c.selected.is_none());
            if none_selected {
                self.select_last_message();
            }
        }
    }

    fn focus_chats(&mut self) {
        self.focus = Focus::Chats;
        self.clear_message_selection();
    }

    fn on_key(&mut self, key: KeyEvent) -> Vec<Task> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            self.quit = true;
            return Vec::new();
        }
        if let Some(modal) = self.modal.take() {
            return self.on_modal_key(modal, key);
        }
        if self.focus == Focus::Chats && self.search.is_some() {
            return self.on_search_key(key);
        }
        match self.focus {
            Focus::Chats => self.on_chats_key(key),
            Focus::Messages => self.on_messages_key(key),
            Focus::Compose => self.on_compose_key(key),
        }
    }

    fn on_modal_key(&mut self, modal: Modal, key: KeyEvent) -> Vec<Task> {
        match modal {
            Modal::Help { scroll } => {
                let scroll = match key.code {
                    KeyCode::Down | KeyCode::Char('j') => Some(scroll + 1),
                    KeyCode::Up | KeyCode::Char('k') => Some(scroll.saturating_sub(1)),
                    KeyCode::PageDown | KeyCode::Char(' ') => Some(scroll + 10),
                    KeyCode::PageUp => Some(scroll.saturating_sub(10)),
                    _ => None,
                };
                // The drawing clamps it to the last screenful.
                self.modal = scroll.map(|scroll| Modal::Help { scroll });
                Vec::new()
            }
            Modal::Confirm { task, .. } => match key.code {
                KeyCode::Char('y' | 'Y') => vec![task],
                _ => Vec::new(),
            },
            Modal::React {
                chat_id,
                message_id,
                mut editor,
            } => {
                let quick = match key.code {
                    KeyCode::Char(c @ '1'..='6') if editor.is_blank() => {
                        Some(QUICK_REACTIONS[c as usize - '1' as usize].to_owned())
                    }
                    KeyCode::Enter if !editor.is_blank() => Some(editor.text().trim().to_owned()),
                    _ => None,
                };
                if let Some(reaction) = quick {
                    return vec![self.react_task(chat_id, message_id, reaction)];
                }
                if key.code != KeyCode::Esc && key.code != KeyCode::Enter {
                    edit(&mut editor, key);
                    self.modal = Some(Modal::React {
                        chat_id,
                        message_id,
                        editor,
                    });
                }
                Vec::new()
            }
        }
    }

    fn react_task(&self, chat_id: String, message_id: String, key: String) -> Task {
        let conv = self.conversations.get(&chat_id);
        let me = conv.and_then(|c| self.my_id(&c.chat.account_id));
        let remove = conv
            .and_then(|c| c.messages.iter().find(|m| m.id == message_id))
            .is_some_and(|m| {
                m.reactions
                    .iter()
                    .any(|r| r.reaction_key == key && Some(r.participant_id.as_str()) == me)
            });
        Task::React {
            chat_id,
            message_id,
            key,
            remove,
        }
    }

    fn on_search_key(&mut self, key: KeyEvent) -> Vec<Task> {
        let Some(editor) = self.search.as_mut() else {
            return Vec::new();
        };
        match key.code {
            KeyCode::Esc => self.search = None,
            KeyCode::Enter => {
                let query = editor.text().trim().to_owned();
                self.search = None;
                if !query.is_empty() {
                    return self.set_source(Source::Search(query));
                }
            }
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Down => self.move_selection(1),
            _ => {
                edit(editor, key);
                let visible = self.visible_chats();
                let shown = self
                    .selected
                    .as_ref()
                    .is_some_and(|id| visible.iter().any(|&i| &self.chats[i].id == id));
                if !shown {
                    self.select_edge(false);
                }
            }
        }
        Vec::new()
    }

    fn on_chats_key(&mut self, key: KeyEvent) -> Vec<Task> {
        let page = (self.areas.list_rows / 2).max(1) as isize;
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.modal = Some(Modal::Help { scroll: 0 }),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-page),
            KeyCode::PageDown => self.move_selection(page),
            KeyCode::Home | KeyCode::Char('g') => self.select_edge(false),
            KeyCode::End | KeyCode::Char('G') => self.select_edge(true),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l' | 'i') => {
                let tasks = self.open_selected();
                self.focus_compose();
                return tasks;
            }
            KeyCode::Tab => self.focus_messages(),
            KeyCode::BackTab => self.focus_compose(),
            KeyCode::Char('/') => self.search = Some(Editor::default()),
            KeyCode::Esc if matches!(self.source, Source::Search(_)) => {
                return self.set_source(self.inbox_source.clone());
            }
            KeyCode::Char('u') => {
                if let Source::Inbox { inbox, unread } = self.inbox_source {
                    return self.set_source(Source::Inbox { inbox, unread: !unread });
                }
            }
            KeyCode::Char('f') => {
                if let Source::Inbox { inbox, unread } = self.inbox_source {
                    let inbox = match inbox {
                        Inbox::Primary => Inbox::LowPriority,
                        Inbox::LowPriority => Inbox::Archive,
                        Inbox::Archive => Inbox::Primary,
                    };
                    return self.set_source(Source::Inbox { inbox, unread });
                }
            }
            KeyCode::Char('r') => return self.set_source(self.source.clone()),
            KeyCode::Char('m') => return self.toggle_read(),
            KeyCode::Char('a') => return self.toggle_archive(),
            _ => {}
        }
        Vec::new()
    }

    fn writable(&mut self) -> bool {
        if self.read_only {
            self.error("Read-only mode: changes are disabled");
        }
        !self.read_only
    }

    fn toggle_read(&mut self) -> Vec<Task> {
        let Some((id, unread)) = self.selected_chat().map(|c| (c.id.clone(), c.has_unread())) else {
            return Vec::new();
        };
        if !self.writable() {
            return Vec::new();
        }
        if unread {
            self.kept_unread.remove(&id);
        } else {
            self.kept_unread.insert(id.clone());
        }
        self.marking.insert(id.clone());
        self.set_read_locally(&id, unread);
        vec![Task::MarkRead {
            chat_id: id,
            read: unread,
            auto: false,
        }]
    }

    fn toggle_archive(&mut self) -> Vec<Task> {
        let Some((id, archived)) = self
            .selected_chat()
            .map(|c| (c.id.clone(), c.is_archived == Some(true)))
        else {
            return Vec::new();
        };
        if !self.writable() {
            return Vec::new();
        }
        if self.open.as_deref() != Some(id.as_str()) {
            // Let the chat leave the list once Beeper confirms the change.
            self.move_selection(1);
            if self.selected.as_deref() == Some(id.as_str()) {
                self.move_selection(-1);
            }
        }
        vec![Task::Archive {
            chat_id: id,
            archived: !archived,
        }]
    }

    fn on_messages_key(&mut self, key: KeyEvent) -> Vec<Task> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = (self.areas.messages.height as isize / 3).max(1);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.modal = Some(Modal::Help { scroll: 0 }),
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => self.focus_chats(),
            KeyCode::Tab => self.focus_compose(),
            KeyCode::BackTab => self.focus_chats(),
            KeyCode::Up | KeyCode::Char('k') => return self.select_message(-1),
            KeyCode::Down | KeyCode::Char('j') => return self.select_message(1),
            KeyCode::Char('u' | 'b') if ctrl => return self.select_message(-page),
            KeyCode::Char('d' | 'f') if ctrl => return self.select_message(page),
            KeyCode::PageUp => return self.select_message(-page),
            KeyCode::PageDown => return self.select_message(page),
            KeyCode::Home | KeyCode::Char('g') => return self.select_message(-100_000),
            KeyCode::End | KeyCode::Char('G') => self.select_last_message(),
            KeyCode::Enter | KeyCode::Char('i') => self.focus_compose(),
            KeyCode::Char('r') => self.start_reply(),
            KeyCode::Char('e') => self.start_edit(),
            KeyCode::Char('d') | KeyCode::Delete => self.confirm_delete(),
            KeyCode::Char('+' | '=') => self.start_reaction(),
            KeyCode::Char('o') => return self.open_file(None),
            KeyCode::Char('p') => return self.play(None),
            _ => {}
        }
        Vec::new()
    }

    // ── Files ──

    /// Attachment `index` of the selected message, or its first one.
    fn selected_attachment(&mut self, index: Option<usize>, audio: bool) -> Option<(String, usize, Attachment)> {
        let (_, m) = self.selected_message()?;
        let found = match index {
            Some(i) => m.attachments.get(i).map(|a| (i, a)),
            None => m
                .attachments
                .iter()
                .enumerate()
                .find(|(_, a)| !audio || a.is_audio())
                .or_else(|| m.attachments.iter().enumerate().next()),
        };
        match found {
            Some((i, a)) if m.is_deleted != Some(true) => Some((m.id.clone(), i, a.clone())),
            _ => {
                self.error("No file in this message");
                None
            }
        }
    }

    fn open_file(&mut self, index: Option<usize>) -> Vec<Task> {
        let Some((_, _, a)) = self.selected_attachment(index, false) else {
            return Vec::new();
        };
        self.info(format!("Opening {}…", format::attachment_label(&a)));
        vec![Task::Open { file: (&a).into() }]
    }

    /// Plays, pauses or resumes an audio file; other files are opened.
    fn play(&mut self, index: Option<usize>) -> Vec<Task> {
        let Some((message_id, index, a)) = self.selected_attachment(index, true) else {
            return Vec::new();
        };
        if !a.is_audio() {
            return self.open_file(Some(index));
        }
        if let Some(playing) = self.playing.as_mut()
            && playing.message_id == message_id
            && playing.index == index
        {
            return match playing.state {
                PlayState::Preparing { .. } => Vec::new(),
                PlayState::Playing { .. } => {
                    playing.state = PlayState::Paused { at: playing.position() };
                    vec![Task::PausePlayback]
                }
                PlayState::Paused { at } => {
                    playing.state = PlayState::Preparing { from: at };
                    vec![Task::Play {
                        id: playing.id,
                        file: playing.file.clone(),
                        from: at,
                    }]
                }
            };
        }
        let id = self.next_play_id;
        self.next_play_id += 1;
        let file = MediaFile::from(&a);
        self.playing = Some(Playing {
            id,
            message_id,
            index,
            file: file.clone(),
            state: PlayState::Preparing { from: Duration::ZERO },
        });
        vec![Task::Play {
            id,
            file,
            from: Duration::ZERO,
        }]
    }

    fn on_playback(&mut self, id: u64, state: Playback) {
        let Some(playing) = self.playing.as_mut().filter(|p| p.id == id) else {
            return;
        };
        match state {
            Playback::Started { at } => {
                playing.state = PlayState::Playing {
                    since: Instant::now(),
                    from: at,
                }
            }
            Playback::Ended => self.playing = None,
            Playback::Failed(e) => {
                self.playing = None;
                self.error(e);
            }
        }
    }

    fn selected_message(&self) -> Option<(String, Message)> {
        let conv = self.open_conversation()?;
        Some((conv.chat.id.clone(), conv.selected_message()?.clone()))
    }

    fn start_reply(&mut self) {
        let Some((chat_id, m)) = self.selected_message() else {
            return;
        };
        if !self.writable() {
            return;
        }
        self.drafts.entry(chat_id).or_default().mode = Compose::Reply(m.id);
        self.focus_compose();
    }

    fn start_edit(&mut self) {
        let Some((chat_id, m)) = self.selected_message() else {
            return;
        };
        let text = m.text.as_deref().unwrap_or_default();
        if !m.is_from_me() || m.is_deleted == Some(true) || text.trim().is_empty() {
            self.error("Only your own text messages can be edited");
            return;
        }
        if !self.writable() {
            return;
        }
        let draft = self.drafts.entry(chat_id).or_default();
        draft.editor = Editor::with_text(text);
        draft.mode = Compose::Edit(m.id);
        self.focus_compose();
    }

    fn confirm_delete(&mut self) {
        let Some((chat_id, m)) = self.selected_message() else {
            return;
        };
        if !m.is_from_me() || m.is_deleted == Some(true) {
            self.error("Only your own messages can be deleted");
            return;
        }
        if !self.writable() {
            return;
        }
        let preview = format::truncate(&format::message_summary(&m), 40);
        self.modal = Some(Modal::Confirm {
            prompt: format!("Delete “{preview}” for everyone?"),
            task: Task::Delete {
                chat_id,
                message_id: m.id,
            },
        });
    }

    fn start_reaction(&mut self) {
        let Some((chat_id, m)) = self.selected_message() else {
            return;
        };
        if !self.writable() {
            return;
        }
        self.modal = Some(Modal::React {
            chat_id,
            message_id: m.id,
            editor: Editor::default(),
        });
    }

    fn on_compose_key(&mut self, key: KeyEvent) -> Vec<Task> {
        let Some(chat_id) = self.open.clone() else {
            self.focus = Focus::Chats;
            return Vec::new();
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let newline = key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        let draft = self.drafts.entry(chat_id.clone()).or_default();
        match key.code {
            KeyCode::Esc => match draft.mode {
                Compose::Message => self.focus_chats(),
                Compose::Reply(_) => draft.mode = Compose::Message,
                Compose::Edit(_) => {
                    draft.mode = Compose::Message;
                    draft.editor.clear();
                }
            },
            KeyCode::Enter if newline => draft.editor.insert('\n'),
            KeyCode::Char('j') if ctrl => draft.editor.insert('\n'),
            KeyCode::Enter => return self.submit(&chat_id),
            KeyCode::Tab => self.focus_chats(),
            KeyCode::BackTab => self.focus_messages(),
            KeyCode::Up => {
                if !draft.editor.up() {
                    self.focus_messages();
                }
            }
            KeyCode::Down => {
                draft.editor.down();
            }
            KeyCode::PageUp => {
                self.focus_messages();
                return self.select_message(-(self.areas.messages.height as isize / 3).max(1));
            }
            _ => {
                edit(&mut draft.editor, key);
            }
        }
        Vec::new()
    }

    fn submit(&mut self, chat_id: &str) -> Vec<Task> {
        if !self.writable() {
            return Vec::new();
        }
        let draft = self.drafts.entry(chat_id.to_owned()).or_default();
        if draft.editor.is_blank() {
            return Vec::new();
        }
        let text = draft.editor.text().trim().to_owned();
        if let Compose::Edit(message_id) = &draft.mode {
            let task = Task::Edit {
                chat_id: chat_id.to_owned(),
                message_id: message_id.clone(),
                text,
            };
            draft.mode = Compose::Message;
            draft.editor.clear();
            return vec![task];
        }
        let (text, file) = match parse_command(&text) {
            Ok(parsed) => parsed,
            Err(e) => {
                self.error(e);
                return Vec::new();
            }
        };
        let reply_to = match std::mem::take(&mut draft.mode) {
            Compose::Reply(id) => Some(id),
            _ => None,
        };
        draft.editor.clear();
        let local_id = self.next_local_id;
        self.next_local_id += 1;
        if let Some(conv) = self.conversations.get_mut(chat_id) {
            conv.selected = None;
            conv.pending.push(Pending {
                local_id,
                text: match (&text, &file) {
                    (Some(text), _) => text.clone(),
                    (None, Some(file)) => format!("/file {file}"),
                    (None, None) => String::new(),
                },
                state: PendingState::Sending,
            });
        }
        vec![Task::Send {
            chat_id: chat_id.to_owned(),
            local_id,
            text,
            reply_to,
            file,
        }]
    }

    fn on_paste(&mut self, text: &str) {
        if self.focus == Focus::Chats
            && let Some(editor) = self.search.as_mut()
        {
            editor.insert_str(&text.replace(['\n', '\r'], " "));
            return;
        }
        if let Some(Modal::React { editor, .. }) = self.modal.as_mut() {
            editor.insert_str(text.trim());
            return;
        }
        if self.focus != Focus::Compose {
            self.focus_compose();
        }
        if self.focus == Focus::Compose
            && let Some(id) = self.open.clone()
        {
            self.drafts.entry(id).or_default().editor.insert_str(text);
        }
    }

    fn on_mouse(&mut self, mouse: MouseEvent) -> Vec<Task> {
        let pos = Position::new(mouse.column, mouse.row);
        let in_list = self.areas.list.contains(pos);
        let in_messages = self.areas.messages.contains(pos);
        match mouse.kind {
            MouseEventKind::ScrollUp if in_list => self.move_selection(-1),
            MouseEventKind::ScrollDown if in_list => self.move_selection(1),
            MouseEventKind::ScrollUp if in_messages => return self.select_message(-1),
            MouseEventKind::ScrollDown if in_messages => return self.select_message(1),
            MouseEventKind::Down(MouseButton::Left) if in_list && self.modal.is_none() => {
                let row = (mouse.row - self.areas.list.y) as usize / 2;
                let visible = self.visible_chats();
                if let Some(&i) = visible.get(self.list_offset + row) {
                    self.selected = Some(self.chats[i].id.clone());
                    self.focus = Focus::Chats;
                    return self.open_selected();
                }
            }
            MouseEventKind::Down(MouseButton::Left) if in_messages && self.modal.is_none() => {
                let link = self.gallery.links.iter().find(|l| l.area.contains(pos)).cloned();
                self.focus_messages();
                if let Some(link) = link
                    && let Some(conv) = self.open.as_ref().and_then(|id| self.conversations.get_mut(id))
                {
                    conv.selected = Some(link.message_id);
                    return self.play(Some(link.index));
                }
            }
            MouseEventKind::Down(MouseButton::Left) if self.areas.compose.contains(pos) && self.modal.is_none() => {
                self.focus_compose()
            }
            _ => {}
        }
        Vec::new()
    }
}

/// `/file PATH` sends a file; `//text` sends `/text`. Returns `(text, file)`.
fn parse_command(input: &str) -> Result<(Option<String>, Option<String>), String> {
    if let Some(rest) = input.strip_prefix("//") {
        return Ok((Some(format!("/{rest}")), None));
    }
    let Some(command) = input.strip_prefix('/') else {
        return Ok((Some(input.to_owned()), None));
    };
    let (name, arg) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
    match name {
        "file" if !arg.trim().is_empty() => Ok((None, Some(arg.trim().to_owned()))),
        "file" => Err("Usage: /file PATH".into()),
        _ => Err(format!(
            "Unknown command /{name}. Commands: /file PATH. Start with // to send a message beginning with /"
        )),
    }
}

/// Applies an editing key to `editor`; `false` if the key does not edit text.
fn edit(editor: &mut Editor, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char('a') if ctrl => editor.home(),
        KeyCode::Char('e') if ctrl => editor.end(),
        KeyCode::Char('b') if ctrl => editor.left(),
        KeyCode::Char('f') if ctrl => editor.right(),
        KeyCode::Char('w') if ctrl => editor.delete_word_back(),
        KeyCode::Char('u') if ctrl => editor.kill_to_start(),
        KeyCode::Char('k') if ctrl => editor.kill_to_end(),
        KeyCode::Char('d') if ctrl => editor.delete(),
        KeyCode::Char('h') if ctrl => editor.backspace(),
        KeyCode::Char('b') if alt => editor.word_left(),
        KeyCode::Char('f') if alt => editor.word_right(),
        // AltGr arrives as Ctrl+Alt on some systems.
        KeyCode::Char(c) if ctrl == alt => editor.insert(c),
        KeyCode::Backspace if alt || ctrl => editor.delete_word_back(),
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Delete => editor.delete(),
        KeyCode::Left if alt || ctrl => editor.word_left(),
        KeyCode::Right if alt || ctrl => editor.word_right(),
        KeyCode::Left => editor.left(),
        KeyCode::Right => editor.right(),
        KeyCode::Home => editor.home(),
        KeyCode::End => editor.end(),
        _ => return false,
    }
    true
}

/// Whether `a` comes after `b` in their chat.
fn is_after(a: &Message, b: &Message) -> bool {
    match (a.sort_key.parse::<u128>(), b.sort_key.parse::<u128>()) {
        (Ok(x), Ok(y)) => x > y,
        _ => a.timestamp > b.timestamp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chat(id: &str, title: &str, minute: u32) -> Chat {
        serde_json::from_value(json!({
            "id": id, "accountID": "acc", "network": "WhatsApp", "title": title, "type": "single",
            "lastActivity": format!("2026-11-27T10:{minute:02}:00Z"), "unreadCount": 0,
            "isArchived": false, "isLowPriority": false
        }))
        .unwrap()
    }

    fn message(id: &str, chat_id: &str, sort: u32, from_me: bool, text: &str) -> Message {
        serde_json::from_value(json!({
            "id": id, "chatID": chat_id, "accountID": "acc", "senderID": if from_me { "me" } else { "them" },
            "senderName": if from_me { "Me" } else { "Alice" }, "timestamp": format!("2026-11-27T11:{sort:02}:00Z"),
            "sortKey": sort.to_string(), "isSender": from_me, "text": text
        }))
        .unwrap()
    }

    fn app() -> App {
        let accounts = serde_json::from_value(json!([{
            "accountID": "acc", "bridge": {"id": "wa", "type": "whatsapp", "provider": "cloud"},
            "user": {"id": "me"}, "status": "connected"
        }]))
        .unwrap();
        App::new(Options {
            read_only: false,
            auto_read: true,
            inbox: Inbox::Primary,
            accounts,
            account_ids: Vec::new(),
            polling: false,
            picker: Some(Picker::halfblocks()),
        })
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            app.update(key(KeyCode::Char(c)));
        }
    }

    /// An app with chats `a` (most recent) and `b` loaded.
    fn loaded() -> App {
        let mut app = app();
        let tasks = app.start(None);
        assert!(matches!(
            &tasks[..],
            [Task::LoadChats {
                generation: 1,
                cursor: None,
                ..
            }]
        ));
        let mut archived = chat("c", "Old", 1);
        archived.is_archived = Some(true);
        app.update(Event::ChatsLoaded {
            generation: 1,
            result: Ok((vec![chat("b", "Bob", 5), archived, chat("a", "Alice", 9)], None)),
        });
        app
    }

    #[test]
    fn list_keeps_the_primary_inbox_sorted() {
        let app = loaded();
        let titles: Vec<&str> = app.chats.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Alice", "Bob"], "archived chat left out, most recent first");
        assert_eq!(app.selected.as_deref(), Some("a"));
    }

    #[test]
    fn opening_a_chat_loads_it_and_marks_it_read() {
        let mut app = loaded();
        app.chats[1].unread_count = 2;
        app.update(key(KeyCode::Down));
        let tasks = app.update(key(KeyCode::Enter));
        assert_eq!(
            tasks,
            [
                Task::LoadMessages {
                    chat_id: "b".into(),
                    cursor: None
                },
                Task::MarkRead {
                    chat_id: "b".into(),
                    read: true,
                    auto: true
                }
            ]
        );
        assert_eq!(app.focus, Focus::Compose);
        assert_eq!(app.chats[1].unread_count, 0);
    }

    #[test]
    fn read_only_never_marks_or_sends() {
        let mut app = loaded();
        app.read_only = true;
        app.chats[0].unread_count = 1;
        let tasks = app.update(key(KeyCode::Enter));
        assert!(matches!(&tasks[..], [Task::LoadMessages { .. }]));
        assert_eq!(app.focus, Focus::Messages);
        assert!(app.toast.as_ref().is_some_and(|t| t.error));
    }

    #[test]
    fn live_messages_reorder_the_list_and_fill_the_conversation() {
        let mut app = loaded();
        app.update(key(KeyCode::Enter));
        app.update(Event::MessagesLoaded {
            chat_id: "a".into(),
            older: false,
            result: Ok(Page {
                items: vec![message("m1", "a", 1, false, "hi")],
                has_more: false,
                oldest_cursor: None,
                newest_cursor: None,
            }),
        });
        let tasks = app.update(Event::Feed(FeedItem::Message {
            change: Change::New,
            message: Box::new(message("m2", "b", 30, false, "news from Bob")),
        }));
        assert_eq!(tasks, [Task::FetchChat { chat_id: "b".into() }]);
        assert_eq!(app.chats[0].id, "b", "Bob moved to the top");
        assert_eq!(app.previews["b"].text.as_deref(), Some("news from Bob"));
        assert_eq!(
            app.selected.as_deref(),
            Some("a"),
            "selection follows the chat, not the row"
        );

        let tasks = app.update(Event::Feed(FeedItem::ChatUpserted { chat_id: "b".into() }));
        assert!(tasks.is_empty(), "already being fetched");
        let mut fresh = chat("b", "Bob", 30);
        fresh.unread_count = 1;
        let tasks = app.update(Event::ChatFetched {
            chat_id: "b".into(),
            result: Ok(Box::new(fresh)),
        });
        assert_eq!(tasks, [Task::FetchChat { chat_id: "b".into() }], "fetched again");
        assert_eq!(app.chats[0].unread_count, 1, "not open: stays unread");

        app.update(Event::Feed(FeedItem::Message {
            change: Change::New,
            message: Box::new(message("m3", "a", 31, false, "reply")),
        }));
        let conv = app.open_conversation().unwrap();
        assert_eq!(conv.shown().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m1", "m3"]);
    }

    #[test]
    fn sending_shows_a_placeholder_until_the_feed_delivers() {
        let mut app = loaded();
        app.update(key(KeyCode::Enter));
        typed(&mut app, "hello");
        app.update(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)));
        typed(&mut app, "there");
        let tasks = app.update(key(KeyCode::Enter));
        assert_eq!(
            tasks,
            [Task::Send {
                chat_id: "a".into(),
                local_id: 1,
                text: Some("hello\nthere".into()),
                reply_to: None,
                file: None
            }]
        );
        assert!(app.draft("a").unwrap().editor.is_blank());
        app.update(Event::Sent {
            chat_id: "a".into(),
            local_id: 1,
            result: Ok(()),
        });
        assert_eq!(app.open_conversation().unwrap().pending.len(), 1);
        app.update(Event::Feed(FeedItem::Message {
            change: Change::New,
            message: Box::new(message("m9", "a", 40, true, "hello\nthere")),
        }));
        assert!(app.open_conversation().unwrap().pending.is_empty());
    }

    #[test]
    fn failed_sends_give_the_text_back() {
        let mut app = loaded();
        app.update(key(KeyCode::Enter));
        typed(&mut app, "oops");
        app.update(key(KeyCode::Enter));
        app.update(Event::Sent {
            chat_id: "a".into(),
            local_id: 1,
            result: Err("network down".into()),
        });
        assert_eq!(app.draft("a").unwrap().editor.text(), "oops");
        assert!(matches!(
            app.open_conversation().unwrap().pending[0].state,
            PendingState::Failed(_)
        ));
    }

    #[test]
    fn replies_edits_reactions_and_deletes_target_the_selected_message() {
        let mut app = loaded();
        app.update(key(KeyCode::Enter));
        app.update(Event::MessagesLoaded {
            chat_id: "a".into(),
            older: false,
            result: Ok(Page {
                items: vec![
                    message("m1", "a", 1, false, "question?"),
                    message("m2", "a", 2, true, "typo"),
                ],
                has_more: true,
                oldest_cursor: Some("cur".into()),
                newest_cursor: None,
            }),
        });
        app.update(key(KeyCode::Up));
        assert_eq!(app.focus, Focus::Messages);
        assert_eq!(app.open_conversation().unwrap().selected.as_deref(), Some("m2"));

        app.update(key(KeyCode::Char('e')));
        assert_eq!(app.draft("a").unwrap().editor.text(), "typo");
        app.update(key(KeyCode::Backspace));
        typed(&mut app, "e");
        let tasks = app.update(key(KeyCode::Enter));
        assert_eq!(
            tasks,
            [Task::Edit {
                chat_id: "a".into(),
                message_id: "m2".into(),
                text: "type".into()
            }]
        );

        app.update(key(KeyCode::Up));
        app.update(key(KeyCode::Char('k')));
        app.update(key(KeyCode::Char('e')));
        assert!(app.toast.as_ref().is_some_and(|t| t.error), "not my message");
        app.update(key(KeyCode::Char('+')));
        let tasks = app.update(key(KeyCode::Char('1')));
        assert_eq!(
            tasks,
            [Task::React {
                chat_id: "a".into(),
                message_id: "m1".into(),
                key: "👍".into(),
                remove: false
            }]
        );
        let tasks = app.update(key(KeyCode::Char('k')));
        assert_eq!(
            tasks,
            [Task::LoadMessages {
                chat_id: "a".into(),
                cursor: Some("cur".into())
            }],
            "going above the first message loads older ones"
        );

        app.update(key(KeyCode::Char('r')));
        typed(&mut app, "answer");
        let tasks = app.update(key(KeyCode::Enter));
        assert!(matches!(&tasks[..], [Task::Send { reply_to: Some(id), .. }] if id == "m1"));

        app.update(key(KeyCode::Up));
        let tasks = app.update(key(KeyCode::Char('d')));
        assert!(tasks.is_empty());
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        let tasks = app.update(key(KeyCode::Char('y')));
        assert_eq!(
            tasks,
            [Task::Delete {
                chat_id: "a".into(),
                message_id: "m2".into()
            }]
        );
    }

    #[test]
    fn search_filters_then_queries_all_chats() {
        let mut app = loaded();
        app.update(key(KeyCode::Char('/')));
        typed(&mut app, "bo");
        assert_eq!(app.visible_chats(), [1]);
        assert_eq!(app.selected.as_deref(), Some("b"));
        let tasks = app.update(key(KeyCode::Enter));
        assert_eq!(
            tasks,
            [Task::LoadChats {
                generation: 2,
                source: Source::Search("bo".into()),
                cursor: None
            }]
        );
        let tasks = app.update(key(KeyCode::Esc));
        assert!(matches!(
            &tasks[..],
            [Task::LoadChats {
                source: Source::Inbox { .. },
                ..
            }]
        ));
    }

    #[test]
    fn stale_pages_are_ignored() {
        let mut app = loaded();
        app.update(key(KeyCode::Char('u')));
        app.update(Event::ChatsLoaded {
            generation: 1,
            result: Ok((vec![chat("z", "Zed", 3)], None)),
        });
        assert!(app.chats.is_empty());
    }

    #[test]
    fn slash_commands() {
        assert_eq!(parse_command("hi"), Ok((Some("hi".into()), None)));
        assert_eq!(parse_command("//me"), Ok((Some("/me".into()), None)));
        assert_eq!(parse_command("/file ~/a b.png"), Ok((None, Some("~/a b.png".into()))));
        assert!(parse_command("/file").is_err());
        assert!(parse_command("/shrug").is_err());
    }

    #[test]
    fn a_chat_still_reported_unread_is_not_marked_read_in_a_loop() {
        let mut app = loaded();
        app.chats[0].unread_count = 1;
        let tasks = app.update(key(KeyCode::Enter));
        assert!(tasks.iter().any(|t| matches!(t, Task::MarkRead { auto: true, .. })));
        let tasks = app.update(Event::Done {
            chat_id: "a".into(),
            done: String::new(),
            result: Err("network down".into()),
        });
        assert_eq!(tasks, [Task::FetchChat { chat_id: "a".into() }]);
        let mut stale = chat("a", "Alice", 9);
        stale.unread_count = 1;
        let tasks = app.update(Event::ChatFetched {
            chat_id: "a".into(),
            result: Ok(Box::new(stale.clone())),
        });
        assert!(tasks.is_empty(), "same activity, not marked again: {tasks:?}");

        stale.last_activity = Some("2026-11-27T10:30:00Z".into());
        let tasks = app.update(Event::ChatFetched {
            chat_id: "a".into(),
            result: Ok(Box::new(stale)),
        });
        assert_eq!(
            tasks,
            [Task::MarkRead {
                chat_id: "a".into(),
                read: true,
                auto: true
            }],
            "new activity"
        );
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| super::super::ui::draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n")
            .collect()
    }

    #[test]
    fn draws_the_list_and_the_open_conversation() {
        let mut app = loaded();
        app.update(key(KeyCode::Enter));
        app.update(Event::MessagesLoaded {
            chat_id: "a".into(),
            older: false,
            result: Ok(Page {
                items: vec![
                    message("m1", "a", 1, false, "hello from Alice"),
                    message("m2", "a", 2, true, "hi back"),
                ],
                has_more: false,
                oldest_cursor: None,
                newest_cursor: None,
            }),
        });
        let wide = screen(&mut app, 100, 20);
        for text in ["Alice", "Bob", "hello from Alice", "hi back"] {
            assert!(wide.contains(text), "{text:?} missing from:\n{wide}");
        }
        let narrow = screen(&mut app, 50, 20);
        assert!(narrow.contains("hello from Alice"), "conversation alone:\n{narrow}");
        assert!(!narrow.contains("Bob"), "list hidden:\n{narrow}");
    }
    /// Chat `a` open with a photo and a voice note from Alice, the voice note selected.
    fn with_files() -> App {
        let mut app = loaded();
        app.update(key(KeyCode::Enter));
        let mut photo = message("m1", "a", 1, false, "look");
        photo.attachments = vec![
            serde_json::from_value(json!({"type": "img", "srcURL": "mxc://x/photo",
                "size": {"width": 200, "height": 100}}))
            .unwrap(),
        ];
        let mut voice = message("m2", "a", 2, false, "");
        voice.attachments = vec![
            serde_json::from_value(json!({"type": "audio", "isVoiceNote": true, "id": "mxc://x/voice",
                "duration": 12.4}))
            .unwrap(),
        ];
        app.update(Event::MessagesLoaded {
            chat_id: "a".into(),
            older: false,
            result: Ok(Page {
                items: vec![photo, voice, message("m3", "a", 3, true, "nice")],
                has_more: false,
                oldest_cursor: None,
                newest_cursor: None,
            }),
        });
        app.focus_messages();
        app.update(key(KeyCode::Up));
        app
    }

    #[test]
    fn voice_notes_play_pause_and_resume_and_files_open() {
        let mut app = with_files();
        let voice = MediaFile {
            src_url: None,
            id: Some("mxc://x/voice".into()),
            file_name: None,
        };
        let play = |id, from| {
            vec![Task::Play {
                id,
                file: voice.clone(),
                from,
            }]
        };
        assert_eq!(app.update(key(KeyCode::Char('p'))), play(1, Duration::ZERO));
        // Nothing to pause until the player starts.
        assert!(app.update(key(KeyCode::Char('p'))).is_empty());
        let at = Duration::from_secs(2);
        app.update(Event::Playback {
            id: 1,
            state: Playback::Started { at },
        });
        assert!(app.playing.as_ref().is_some_and(Playing::is_playing));
        assert_eq!(app.update(key(KeyCode::Char('p'))), vec![Task::PausePlayback]);
        let paused = app.playing.as_ref().map(Playing::position).unwrap();
        assert!(paused >= at && paused < at + Duration::from_secs(1));
        assert!(matches!(app.playing.as_ref().unwrap().state, PlayState::Paused { .. }));
        assert_eq!(app.update(key(KeyCode::Char('p'))), play(1, paused));
        app.update(Event::Playback {
            id: 1,
            state: Playback::Ended,
        });
        assert_eq!(app.playing, None);

        // A playback replaced by another one reports nothing.
        app.update(key(KeyCode::Char('p')));
        app.update(Event::Playback {
            id: 1,
            state: Playback::Failed("stale".into()),
        });
        assert_eq!(app.playing.as_ref().map(|p| p.id), Some(2));

        // `o` opens; `p` on a photo opens it too.
        app.update(key(KeyCode::Up));
        let photo = |tasks: Vec<Task>| matches!(&tasks[..], [Task::Open { file }] if file.src_url.as_deref() == Some("mxc://x/photo"));
        assert!(photo(app.update(key(KeyCode::Char('o')))));
        assert!(photo(app.update(key(KeyCode::Char('p')))));
        app.update(key(KeyCode::End));
        assert!(app.update(key(KeyCode::Char('o'))).is_empty());
        assert!(
            app.toast.as_ref().is_some_and(|t| t.error),
            "no file in my text message"
        );
    }

    #[test]
    fn previews_load_once_visible_and_files_can_be_clicked() {
        let mut app = with_files();
        screen(&mut app, 100, 30);
        assert_eq!(
            app.after_draw(),
            vec![
                Task::LoadPreview {
                    url: "mxc://x/photo".into()
                },
                Task::LoadWaveform {
                    url: "mxc://x/voice".into(),
                    file: MediaFile {
                        src_url: None,
                        id: Some("mxc://x/voice".into()),
                        file_name: None,
                    },
                },
            ]
        );
        screen(&mut app, 100, 30);
        assert!(app.after_draw().is_empty(), "loaded only once");

        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(200, 100, image::Rgb([255, 0, 0])));
        app.update(Event::PreviewLoaded {
            url: "mxc://x/photo".into(),
            image: Some(Arc::new(image)),
        });
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| super::super::ui::draw(f, &mut app)).unwrap();
        let red = ratatui::style::Color::Rgb(255, 0, 0);
        let cells = terminal.backend().buffer().content.iter();
        assert_eq!(
            cells.filter(|c| c.fg == red || c.bg == red).count(),
            20 * 5,
            "half-block preview"
        );

        let voice = app.gallery.links.iter().find(|l| l.message_id == "m2").unwrap().area;
        let click = |area: Rect| {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: area.x,
                row: area.y,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert!(matches!(&app.update(click(voice))[..], [Task::Play { .. }]));
        let photo = app.gallery.links.iter().find(|l| l.message_id == "m1").unwrap().area;
        assert!(photo.height > 1, "the whole preview is clickable");
        assert!(matches!(&app.update(click(photo))[..], [Task::Open { .. }]));
        assert_eq!(app.open_conversation().unwrap().selected.as_deref(), Some("m1"));
    }

    #[test]
    fn voice_notes_show_their_waveform_and_whether_they_play() {
        let mut app = with_files();
        let voice_line = |app: &mut App| {
            let drawn = screen(app, 100, 30);
            drawn
                .lines()
                .find(|l| l.contains("0:12"))
                .unwrap()
                .trim_matches([' ', '│', '▌'])
                .to_owned()
        };
        // 12.4 s: 19 bars, flat until the waveform is computed.
        assert_eq!(voice_line(&mut app), format!("▶ {} 0:12", "▁".repeat(19)));
        let levels = (0..100).map(|i| if i < 50 { 0.0 } else { 1.0 }).collect();
        app.update(Event::WaveformLoaded {
            url: "mxc://x/voice".into(),
            wave: Some(Arc::new(Waveform { levels, duration: 12.4 })),
        });
        let bars = format!("{}{}", "▁".repeat(9), "█".repeat(10));
        assert_eq!(voice_line(&mut app), format!("▶ {bars} 0:12"));

        app.update(key(KeyCode::Char('p')));
        assert_eq!(voice_line(&mut app), format!("⋯ {bars} 0:00 / 0:12"));
        app.update(Event::Playback {
            id: 1,
            state: Playback::Started {
                at: Duration::from_secs(6),
            },
        });
        assert_eq!(voice_line(&mut app), format!("⏸ {bars} 0:06 / 0:12"));
        assert!(screen(&mut app, 100, 30).contains("p pause"));
        app.update(key(KeyCode::Char('p')));
        assert_eq!(voice_line(&mut app), format!("▶ {bars} 0:06 / 0:12"));
        assert!(screen(&mut app, 100, 30).contains("p play"));
    }
}
