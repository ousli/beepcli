//! `beepcli tui`: full-screen client with the chat list, a live conversation and a composer.
//!
//! [`app`] holds the state and logic, [`ui`] draws it, and this module runs the terminal, the
//! live feed and the API calls ([`Task`]s) whose results come back as [`Event`]s.

mod app;
mod editor;
mod gallery;
mod ui;
mod voice;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::bail;
use beepcli_core::models::{AttachmentInput, SendMessage};
use beepcli_core::{ChatSearch, Client, Cursor, Feed, FeedOptions, Subscription, Transport};
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange,
    EnableMouseCapture, Event as TermEvent, EventStream, KeyEventKind, MouseEventKind,
};
use crossterm::execute;
use futures_util::StreamExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::MissedTickBehavior;

use crate::cli::{Inbox, TuiArgs};
use crate::context::Context;
use crate::media::{self, MediaFile};
use crate::resolve::{self, OnDuplicate};
use app::{App, Event, Options, Playback, Source, Task};

const CHAT_PAGE: u32 = 50;
/// How often the progress of the audio playing is redrawn.
const PROGRESS: Duration = Duration::from_millis(250);
/// Largest image downloaded for a preview.
const MAX_PREVIEW: usize = 30_000_000;

pub async fn run(ctx: &Context, args: TuiArgs) -> anyhow::Result<i32> {
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        bail!("`beepcli tui` needs an interactive terminal");
    }
    let client = ctx.client.clone();
    // Fail before taking over the screen if Beeper Desktop or the token is not usable.
    let accounts = client.accounts().await?;
    let account_ids = resolve::account_ids(&accounts, &args.filter.accounts)?;
    let chat = match &args.chat {
        Some(input) => Some(resolve::chat(&client, input, OnDuplicate::MostRecent).await?),
        None => None,
    };
    let mut opts = FeedOptions::new(Subscription::All);
    opts.account_ids = account_ids.clone();
    if args.poll {
        opts.transport = Transport::Polling;
    }
    let feed = Feed::start(client.clone(), opts).await?;
    // Asks the terminal how to draw images; must happen before reading its input.
    let picker = (!args.no_images).then(|| {
        ratatui_image::picker::Picker::from_query_stdio()
            .unwrap_or_else(|_| ratatui_image::picker::Picker::halfblocks())
    });

    let mut app = App::new(Options {
        read_only: client.is_read_only(),
        auto_read: !args.no_mark_read,
        inbox: args.inbox,
        accounts,
        account_ids: account_ids.clone(),
        polling: !feed.is_live(),
        picker,
    });
    let (tx, rx) = unbounded_channel();
    let pump = tokio::spawn(pump_feed(feed, tx.clone()));
    let runner = Runner {
        client,
        account_ids,
        tx,
        player: Arc::default(),
    };
    let tasks = app.start(chat);

    let mut screen = Screen::enter(!args.no_mouse)?;
    runner.spawn(tasks);
    let result = event_loop(&mut screen, &mut app, &runner, rx).await;
    runner.stop_playback(0);
    drop(screen);
    pump.abort();
    result.map(|()| 0)
}

/// The terminal in raw mode on the alternate screen, restored on drop and on panic.
struct Screen {
    terminal: ratatui::DefaultTerminal,
    mouse: bool,
}

impl Screen {
    fn enter(mouse: bool) -> anyhow::Result<Self> {
        let terminal = ratatui::try_init()?;
        let mut out = std::io::stdout();
        // Unsupported by the legacy Windows console; pasting then arrives as key presses.
        let _ = execute!(out, EnableBracketedPaste, EnableFocusChange);
        if mouse {
            execute!(out, EnableMouseCapture)?;
        }
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            leave(mouse);
            hook(info);
        }));
        Ok(Self { terminal, mouse })
    }
}

fn leave(mouse: bool) {
    let mut out = std::io::stdout();
    if mouse {
        let _ = execute!(out, DisableMouseCapture);
    }
    let _ = execute!(out, DisableBracketedPaste, DisableFocusChange);
    ratatui::restore();
}

impl Drop for Screen {
    fn drop(&mut self) {
        leave(self.mouse);
    }
}

async fn event_loop(
    screen: &mut Screen,
    app: &mut App,
    runner: &Runner,
    mut rx: UnboundedReceiver<Event>,
) -> anyhow::Result<()> {
    let mut input = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        screen.terminal.draw(|f| ui::draw(f, app))?;
        runner.spawn(app.after_draw());
        let event = tokio::select! {
            term = input.next() => match term {
                Some(Ok(e)) => match convert(e) {
                    Some(event) => event,
                    None => continue,
                },
                Some(Err(e)) => return Err(e.into()),
                None => return Ok(()),
            },
            Some(event) = rx.recv() => event,
            _ = tick.tick() => Event::Tick,
            // Redraws the progress of the audio playing.
            _ = tokio::time::sleep(PROGRESS), if app.playing.as_ref().is_some_and(app::Playing::is_playing) => continue,
        };
        runner.spawn(app.update(event));
        // Apply everything already waiting before drawing again.
        while let Ok(event) = rx.try_recv() {
            runner.spawn(app.update(event));
        }
        if app.quit {
            return Ok(());
        }
    }
}

fn convert(event: TermEvent) -> Option<Event> {
    match event {
        TermEvent::Key(key) if key.kind != KeyEventKind::Release => Some(Event::Key(key)),
        TermEvent::Mouse(mouse) if !matches!(mouse.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)) => {
            Some(Event::Mouse(mouse))
        }
        TermEvent::Paste(text) => Some(Event::Paste(text)),
        TermEvent::FocusGained => Some(Event::Focus(true)),
        TermEvent::FocusLost => Some(Event::Focus(false)),
        TermEvent::Resize(..) => Some(Event::Tick),
        _ => None,
    }
}

async fn pump_feed(mut feed: Feed, tx: UnboundedSender<Event>) {
    loop {
        let event = match feed.next().await {
            Ok(item) => Event::Feed(item),
            Err(e) => {
                let _ = tx.send(Event::FeedFailed(e.to_string()));
                return;
            }
        };
        if tx.send(event).is_err() {
            return;
        }
    }
}

/// Runs [`Task`]s in the background and sends their results back to the event loop.
struct Runner {
    client: Client,
    account_ids: Vec<String>,
    tx: UnboundedSender<Event>,
    player: Arc<Mutex<Player>>,
}

/// The audio player process.
#[derive(Default)]
struct Player {
    /// ID of the playback wanted; others are stopped as soon as possible.
    current: u64,
    child: Option<Child>,
}

impl Runner {
    fn spawn(&self, tasks: Vec<Task>) {
        for task in tasks {
            let client = self.client.clone();
            let tx = self.tx.clone();
            match task {
                Task::PausePlayback => self.pause_playback(),
                Task::Play { id, file, from } => {
                    if self.resume_playback(id) {
                        let _ = tx.send(Event::Playback {
                            id,
                            state: Playback::Started { at: from },
                        });
                        continue;
                    }
                    self.stop_playback(id);
                    let player = self.player.clone();
                    tokio::spawn(async move {
                        let state = play(&client, &player, id, &file, from, &tx).await;
                        if let Some(state) = state {
                            let _ = tx.send(Event::Playback { id, state });
                        }
                    });
                }
                task => {
                    let account_ids = self.account_ids.clone();
                    tokio::spawn(async move {
                        let _ = tx.send(execute(&client, &account_ids, task).await);
                    });
                }
            }
        }
    }

    fn lock_player(&self) -> std::sync::MutexGuard<'_, Player> {
        self.player.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stops the audio playing, and wants playback `next` instead (0 for none).
    fn stop_playback(&self, next: u64) {
        let mut player = self.lock_player();
        player.current = next;
        player.stop();
    }

    /// Suspends the player (Unix), or stops it: it then starts again where it was paused.
    fn pause_playback(&self) {
        let mut player = self.lock_player();
        #[cfg(unix)]
        if let Some(child) = &player.child
            && signal(child, libc::SIGSTOP)
        {
            return;
        }
        player.stop();
    }

    /// Resumes playback `id` if its player is suspended.
    fn resume_playback(&self, id: u64) -> bool {
        let player = self.lock_player();
        #[cfg(unix)]
        if player.current == id
            && let Some(child) = &player.child
        {
            return signal(child, libc::SIGCONT);
        }
        let _ = (player, id);
        false
    }
}

impl Player {
    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
fn signal(child: &Child, signal: libc::c_int) -> bool {
    let Ok(pid) = libc::pid_t::try_from(child.id()) else {
        return false;
    };
    // SAFETY: `kill` only sends a signal; the child is not waited for yet, so its PID is not reused.
    unsafe { libc::kill(pid, signal) == 0 }
}

/// Plays an audio file from `from` until it ends, is paused or another playback is wanted. Returns
/// how it ended, if this playback is still the one wanted.
async fn play(
    client: &Client,
    player: &Mutex<Player>,
    id: u64,
    file: &MediaFile,
    from: Duration,
    tx: &UnboundedSender<Event>,
) -> Option<Playback> {
    let lock = || player.lock().unwrap_or_else(|e| e.into_inner());
    let path = match media::local_copy(client, file).await {
        Ok(url) => match media::local_file(&url) {
            Some(path) => path,
            None => return Some(Playback::Failed("This audio file is not on this computer".into())),
        },
        Err(e) => return Some(Playback::Failed(format!("Cannot get the file: {e:#}"))),
    };
    let Some((mut cmd, at)) = media::player(&path, from) else {
        return Some(Playback::Failed(
            "No audio player found: install ffmpeg (ffplay) or mpv, or set BEEPCLI_PLAYER".into(),
        ));
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    {
        let mut player = lock();
        if player.current != id {
            return None;
        }
        match cmd.spawn() {
            Ok(child) => player.child = Some(child),
            Err(e) => {
                let program = cmd.get_program().to_string_lossy().into_owned();
                return Some(Playback::Failed(format!("Cannot start {program}: {e}")));
            }
        }
    }
    let _ = tx.send(Event::Playback {
        id,
        state: Playback::Started { at },
    });
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut player = lock();
        if player.current != id {
            return None;
        }
        let child = player.child.as_mut()?;
        match child.try_wait() {
            Ok(None) => {}
            Ok(Some(status)) => {
                player.child = None;
                return Some(if status.success() {
                    Playback::Ended
                } else {
                    Playback::Failed(format!("The player stopped with an error ({status})"))
                });
            }
            Err(e) => {
                player.child = None;
                return Some(Playback::Failed(e.to_string()));
            }
        }
    }
}

async fn execute(client: &Client, account_ids: &[String], task: Task) -> Event {
    let err = |e: beepcli_core::Error| e.to_string();
    let done = task.done_message();
    match task {
        Task::LoadChats {
            generation,
            source,
            cursor,
        } => {
            let cursor = cursor.map(Cursor::before).unwrap_or_default();
            let search = |query: Option<String>, inbox: Option<Inbox>, unread_only: bool| ChatSearch {
                query,
                inbox: inbox.and_then(Inbox::server_filter).map(str::to_owned),
                unread_only,
                account_ids: account_ids.to_vec(),
                limit: Some(CHAT_PAGE),
                ..Default::default()
            };
            let page = match source {
                Source::Inbox {
                    inbox: Inbox::Primary,
                    unread: false,
                } => client.list_chats(account_ids, Some(CHAT_PAGE), &cursor).await,
                Source::Inbox { inbox, unread } => {
                    client.search_chats(&search(None, Some(inbox), unread), &cursor).await
                }
                Source::Search(query) => client.search_chats(&search(Some(query), None, false), &cursor).await,
            };
            let result = page
                .map(|page| {
                    let next = if page.has_more { page.oldest_cursor } else { None };
                    (page.items, next)
                })
                .map_err(err);
            Event::ChatsLoaded { generation, result }
        }
        Task::LoadMessages { chat_id, cursor } => {
            let older = cursor.is_some();
            let cursor = cursor.map(Cursor::before).unwrap_or_default();
            let result = client.list_messages(&chat_id, &cursor).await.map_err(err);
            Event::MessagesLoaded { chat_id, older, result }
        }
        Task::FetchChat { chat_id } => {
            let result = client.chat(&chat_id, Some(0)).await.map(Box::new).map_err(err);
            Event::ChatFetched { chat_id, result }
        }
        Task::Send {
            chat_id,
            local_id,
            text,
            reply_to,
            file,
        } => {
            let result = send(client, &chat_id, text, reply_to, file).await;
            Event::Sent {
                chat_id,
                local_id,
                result,
            }
        }
        Task::Edit {
            chat_id,
            message_id,
            text,
        } => {
            let result = client.edit_message(&chat_id, &message_id, &text).await;
            Event::Done {
                chat_id,
                done,
                result: result.map(drop).map_err(err),
            }
        }
        Task::Delete { chat_id, message_id } => {
            let result = client.delete_message(&chat_id, &message_id, true).await;
            Event::Done {
                chat_id,
                done,
                result: result.map_err(err),
            }
        }
        Task::React {
            chat_id,
            message_id,
            key,
            remove,
        } => {
            let result = if remove {
                client.remove_reaction(&chat_id, &message_id, &key).await
            } else {
                client.add_reaction(&chat_id, &message_id, &key).await
            };
            Event::Done {
                chat_id,
                done,
                result: result.map(drop).map_err(err),
            }
        }
        Task::MarkRead { chat_id, read, .. } => {
            let result = if read {
                client.mark_read(&chat_id, None).await
            } else {
                client.mark_unread(&chat_id, None).await
            };
            Event::Done {
                chat_id,
                done,
                result: result.map(drop).map_err(err),
            }
        }
        Task::Archive { chat_id, archived } => {
            let result = client.archive(&chat_id, archived).await;
            Event::Done {
                chat_id,
                done,
                result: result.map_err(err),
            }
        }
        Task::LoadPreview { url } => {
            let image = load_preview(client, &url).await;
            Event::PreviewLoaded { url, image }
        }
        Task::Open { file } => {
            let result = match media::local_copy(client, &file).await {
                Ok(url) => {
                    let target = media::local_file(&url).map_or(url, |p| p.to_string_lossy().into_owned());
                    media::open(&target).map_err(|e| e.to_string())
                }
                Err(e) => Err(format!("{e:#}")),
            };
            Event::Opened(result)
        }
        Task::LoadWaveform { url, file } => {
            let path = media::local_copy(client, &file).await.ok();
            let wave = match path.as_deref().and_then(media::local_file) {
                Some(path) => tokio::task::spawn_blocking(move || voice::decode(&path))
                    .await
                    .ok()
                    .flatten()
                    .map(Arc::new),
                None => None,
            };
            Event::WaveformLoaded { url, wave }
        }
        Task::Play { .. } | Task::PausePlayback => unreachable!("run by Runner::spawn"),
    }
}

/// A small copy of the image at `url`, or `None` if it cannot be read.
async fn load_preview(client: &Client, url: &str) -> Option<Arc<image::DynamicImage>> {
    let data = match media::local_file(url).filter(|p| p.exists()) {
        Some(path) => tokio::task::spawn_blocking(move || std::fs::read(path))
            .await
            .ok()?
            .ok()?,
        None => client.asset(url, MAX_PREVIEW).await.ok()?,
    };
    tokio::task::spawn_blocking(move || {
        let image = image::load_from_memory(&data).ok()?;
        Some(Arc::new(image.thumbnail(800, 800)))
    })
    .await
    .ok()
    .flatten()
}

async fn send(
    client: &Client,
    chat_id: &str,
    text: Option<String>,
    reply_to: Option<String>,
    file: Option<String>,
) -> Result<(), String> {
    let attachment = match file {
        Some(path) => {
            let path = expand_home(&path);
            let read = path.clone();
            let data = tokio::task::spawn_blocking(move || std::fs::read(read))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let name = path
                .file_name()
                .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
            let upload = client.upload(&name, data).await.map_err(|e| e.to_string())?;
            if let Some(error) = upload.error {
                return Err(format!("upload failed: {error}"));
            }
            Some(AttachmentInput {
                upload_id: upload.upload_id.unwrap_or_default(),
            })
        }
        None => None,
    };
    let message = SendMessage {
        text,
        reply_to_message_id: reply_to,
        attachment,
    };
    client
        .send_message(chat_id, &message)
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

fn expand_home(path: &str) -> PathBuf {
    let rest = path
        .strip_prefix("~/")
        .or_else(|| path.strip_prefix("~\\").filter(|_| cfg!(windows)));
    let home = ["HOME", "USERPROFILE"]
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|v| !v.is_empty()));
    match (rest, home) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}
