//! Drawing the [`App`] state with ratatui.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use beepcli_core::models::{Attachment, Chat, Message};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, Compose, Conversation, Focus, Modal, PendingState, PlayState, Playing, QUICK_REACTIONS, Source};
use super::gallery::{Gallery, Link};
use super::voice::{self, Waveform};
use crate::format::{self, one_line, truncate};
use crate::media::MediaFile;

const ACCENT: Color = Color::Cyan;
const ME: Color = Color::Green;
/// Sender colours, picked by hashing the sender ID.
const PALETTE: [Color; 8] = [
    Color::Cyan,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Red,
    Color::LightCyan,
    Color::LightYellow,
    Color::LightMagenta,
];
/// The list and the conversation are side by side from this width.
const WIDE: u16 = 80;
const MAX_COMPOSE_ROWS: usize = 6;
/// A new sender header is shown after this many minutes without messages.
const GROUP_MINUTES: i64 = 10;

fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

fn frame(focused: bool) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if focused { Style::new().fg(ACCENT) } else { dim() })
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let [main, status] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(f.area());
    app.areas = Default::default();
    app.gallery.links.clear();
    if main.width >= WIDE {
        let list_width = (main.width * 3 / 10).clamp(30, 46);
        let [left, right] = Layout::horizontal([Constraint::Length(list_width), Constraint::Min(20)]).areas(main);
        draw_list(f, app, left);
        draw_conversation(f, app, right);
    } else if app.focus == Focus::Chats || app.open.is_none() {
        draw_list(f, app, main);
    } else {
        draw_conversation(f, app, main);
    }
    draw_status(f, app, status);
    draw_modal(f, app);
}

// ── Chat list ──

fn draw_list(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Chats && app.modal.is_none();
    let unread = app.unread_chats();
    let right = if app.loading_chats {
        " loading… ".to_owned()
    } else if unread > 0 {
        format!(" {unread} unread ")
    } else {
        String::new()
    };
    let block = frame(focused)
        .title(Span::styled(format!(" {} ", app.source.title()), bold()))
        .title_top(Line::styled(right, dim()).right_aligned());
    let mut inner = block.inner(area);
    f.render_widget(block, area);

    if let Some(editor) = &app.search {
        let [row, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        let rendered = editor.render(usize::from(row.width.saturating_sub(3)));
        let text = rendered.rows.last().cloned().unwrap_or_default();
        f.render_widget(
            Line::from(vec![Span::styled("/ ", Style::new().fg(ACCENT)), Span::raw(text)]),
            row,
        );
        if focused {
            f.set_cursor_position((row.x + 2 + rendered.cursor_col as u16, row.y));
        }
        inner = rest;
    }
    app.areas.list = inner;
    let rows = usize::from(inner.height / 2);
    app.areas.list_rows = rows;

    let visible = app.visible_chats();
    if visible.is_empty() {
        let text = match (&app.list_error, app.loading_chats, &app.search, &app.source) {
            (Some(e), ..) => Line::styled(format!("Could not load chats: {e}"), Style::new().fg(Color::Red)),
            (_, true, ..) => Line::styled("Loading…", dim()),
            (_, _, Some(_), _) => Line::styled("No loaded chat matches. ↵ searches all chats.", dim()),
            (_, _, _, Source::Search(_)) => Line::styled("No chat found. Esc goes back.", dim()),
            _ => Line::styled("No chats.", dim()),
        };
        f.render_widget(Paragraph::new(text).wrap(Default::default()), inner);
        return;
    }
    let selected = app
        .selected
        .as_ref()
        .and_then(|id| visible.iter().position(|&i| &app.chats[i].id == id));
    let mut offset = app.list_offset.min(visible.len().saturating_sub(rows));
    if let Some(sel) = selected {
        if sel < offset {
            offset = sel;
        } else if rows > 0 && sel >= offset + rows {
            offset = sel + 1 - rows;
        }
    }
    app.list_offset = offset;

    let lines: Vec<Line> = visible
        .iter()
        .enumerate()
        .skip(offset)
        .take(rows)
        .flat_map(|(pos, &i)| chat_item(app, &app.chats[i], inner.width, Some(pos) == selected, focused))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn chat_item(app: &App, chat: &Chat, width: u16, selected: bool, focused: bool) -> [Line<'static>; 2] {
    let width = usize::from(width);
    let marker = match (selected, focused) {
        (true, true) => Span::styled("▌", Style::new().fg(ACCENT)),
        (true, false) => Span::styled("▌", dim()),
        _ => Span::raw(" "),
    };
    let muted = chat.is_muted == Some(true);
    let unread = chat.has_unread();
    let dot = match (unread, muted) {
        (true, false) => Span::styled("● ", Style::new().fg(ACCENT)),
        (true, true) => Span::styled("● ", dim()),
        _ => Span::raw("  "),
    };
    let time = format::short_time_str(chat.last_activity.as_deref());
    let title_room = width.saturating_sub(3 + time.width() + 1);
    let name = one_line(&chat.title);
    let title = truncate(if name.is_empty() { "(untitled)" } else { &name }, title_room);
    let mut title_style = Style::new();
    if unread {
        title_style = title_style.add_modifier(Modifier::BOLD);
    }
    if muted {
        title_style = title_style.fg(Color::DarkGray);
    }
    if selected && focused {
        title_style = title_style.fg(ACCENT);
    }
    let pad = width.saturating_sub(3 + title.width() + time.width());
    let first = Line::from(vec![
        marker.clone(),
        dot,
        Span::styled(title, title_style),
        Span::raw(" ".repeat(pad)),
        Span::styled(time, dim()),
    ]);

    let badge = match chat.unread_mentions_count.filter(|&n| n > 0) {
        Some(n) => format!(" @{n} "),
        None if chat.unread_count > 0 => format!(" {} ", chat.unread_count),
        None => String::new(),
    };
    let network: String = chat
        .network
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .chars()
        .take(10)
        .collect();
    let preview = app
        .previews
        .get(&chat.id)
        .map(|m| preview_text(m, chat.is_group()))
        .unwrap_or_default();
    let room = width.saturating_sub(3 + badge.width() + usize::from(!badge.is_empty()));
    let mut text = network;
    if !preview.is_empty() {
        text = format!("{text} · {preview}");
    }
    let text = truncate(&text, room);
    let pad = room.saturating_sub(text.width()) + usize::from(!badge.is_empty());
    let badge_style = Style::new()
        .fg(Color::Black)
        .bg(if muted { Color::DarkGray } else { ACCENT });
    let second = Line::from(vec![
        marker,
        Span::raw("  "),
        Span::styled(text, dim()),
        Span::raw(" ".repeat(pad)),
        Span::styled(badge, badge_style),
    ]);
    [first, second]
}

fn preview_text(m: &Message, group: bool) -> String {
    let summary = format::message_summary(m);
    if m.is_from_me() {
        format!("You: {summary}")
    } else if group {
        let sender = format::sender_label(m);
        let first = sender.split_whitespace().next().unwrap_or(sender);
        format!("{first}: {summary}")
    } else {
        summary
    }
}

// ── Conversation ──

fn draw_conversation(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(chat_id) = app.open.clone() else {
        let block = frame(false);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let hint = Paragraph::new(vec![
            Line::raw(""),
            Line::styled("Select a chat and press ↵ to open it.", dim()).centered(),
            Line::styled("? shows all shortcuts.", dim()).centered(),
        ]);
        f.render_widget(hint, inner);
        return;
    };
    let compose_rows = if app.read_only {
        1
    } else {
        let width = usize::from(area.width.saturating_sub(2));
        app.draft(&chat_id)
            .map_or(1, |d| d.editor.render(width).rows.len())
            .clamp(1, MAX_COMPOSE_ROWS)
    };
    let [messages, compose] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(compose_rows as u16 + 2)]).areas(area);
    draw_messages(f, app, &chat_id, messages);
    draw_compose(f, app, &chat_id, compose);
}

fn draw_messages(f: &mut Frame, app: &mut App, chat_id: &str, area: Rect) {
    let focused = app.focus == Focus::Messages && app.modal.is_none();
    let Some(conv) = app.conversations.get(chat_id) else {
        return;
    };
    let chat = &conv.chat;
    let mut title = vec![
        Span::styled(format!(" {} ", one_line(&chat.title)), bold()),
        Span::styled(format!("· {} ", chat.network), dim()),
    ];
    if chat.is_group() && chat.participants.total > 0 {
        title.push(Span::styled(format!("· {} members ", chat.participants.total), dim()));
    }
    let mut block = frame(focused).title(Line::from(title));
    if let Some(m) = conv.selected_message().filter(|_| focused) {
        let when = format::parse_time(&m.timestamp)
            .map(|t| t.format("%a %-d %b %Y %H:%M").to_string())
            .unwrap_or_default();
        let mut actions = if m.is_from_me() {
            "r reply · e edit · d delete · + react".to_owned()
        } else {
            "r reply · + react".to_owned()
        };
        if m.is_deleted != Some(true) && !m.attachments.is_empty() {
            actions += if m.attachments.iter().any(Attachment::is_audio) {
                if app
                    .playing
                    .as_ref()
                    .is_some_and(|p| p.message_id == m.id && p.is_playing())
                {
                    " · p pause · o open"
                } else {
                    " · p play · o open"
                }
            } else {
                " · o open"
            };
        }
        block = block.title_bottom(Line::styled(format!(" {when} · {actions} "), dim()).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    let me = app.my_id(&chat.account_id).map(str::to_owned);
    let Drawn { lines, selected, files } = conversation_lines(
        conv,
        me.as_deref(),
        usize::from(inner.width),
        focused,
        &app.gallery,
        app.playing.as_ref(),
    );
    let height = usize::from(inner.height);
    let total = lines.len();
    let conv = app.conversations.get_mut(chat_id).expect("checked above");
    let mut offset = match selected {
        None => total.saturating_sub(height),
        Some((start, end)) => {
            let mut offset = conv.offset;
            if end > offset + height {
                offset = end.saturating_sub(height);
            }
            if start < offset || end - start > height {
                offset = start;
            }
            offset
        }
    };
    offset = offset.min(total.saturating_sub(height));
    conv.offset = offset;
    conv.underfilled = total < height;
    app.areas.messages = inner;

    let shown: Vec<Line> = lines.into_iter().skip(offset).take(height).collect();
    let top = inner.y + inner.height.saturating_sub(shown.len() as u16);
    let target = Rect::new(inner.x, top, inner.width, shown.len() as u16);
    f.render_widget(Paragraph::new(shown), target);

    let visible = target.height as isize;
    for file in files {
        let start = file.line as isize - offset as isize;
        let end = start + file.rows as isize;
        if end <= 0 || start >= visible {
            continue;
        }
        let (from, to) = (start.max(0) as u16, end.min(visible) as u16);
        app.gallery.links.push(Link {
            area: Rect::new(inner.x + 3, top + from, file.cols, to - from).intersection(target),
            message_id: file.message_id,
            index: file.index,
        });
        if let Some((url, file)) = &file.wave {
            app.gallery.want_wave(url, file);
        }
        let Some(url) = file.preview else {
            continue;
        };
        if !app.gallery.is_ready(&url) {
            app.gallery.want(&url);
        } else if start >= 0
            && end <= visible
            && let Some(protocol) = app.gallery.protocol(&url, file.cols, file.rows as u16)
        {
            let area = Rect::new(inner.x + 3, top + from, file.cols, file.rows as u16);
            f.render_widget(ratatui_image::Image::new(protocol), area.intersection(target));
        }
    }
}

/// [`conversation_lines`]: the lines, the line range of the selected message, and the files.
struct Drawn {
    lines: Vec<Line<'static>>,
    selected: Option<(usize, usize)>,
    files: Vec<FileArea>,
}

/// Where a file is drawn, in conversation lines.
struct FileArea {
    line: usize,
    rows: usize,
    cols: u16,
    message_id: String,
    index: usize,
    /// URL of the image drawn over these lines.
    preview: Option<String>,
    /// URL and file of a voice note whose waveform is not computed yet.
    wave: Option<(String, MediaFile)>,
}

/// Lines of the conversation for `width` columns.
fn conversation_lines(
    conv: &Conversation,
    me: Option<&str>,
    width: usize,
    focused: bool,
    gallery: &Gallery,
    playing: Option<&Playing>,
) -> Drawn {
    let mut lines = Vec::new();
    let mut selected = None;
    let mut files = Vec::new();
    if conv.loading && conv.messages.is_empty() {
        lines.push(Line::styled("Loading…", dim()).centered());
    } else if let (Some(e), true) = (&conv.error, conv.messages.is_empty()) {
        lines.push(Line::styled(
            format!("Could not load messages: {e}"),
            Style::new().fg(Color::Red),
        ));
    } else if conv.loading {
        lines.push(Line::styled("Loading older messages…", dim()).centered());
    } else if conv.older.is_some() {
        lines.push(Line::styled("↑ older messages", dim()).centered());
    } else if conv.loaded {
        lines.push(Line::styled("Start of the conversation", dim()).centered());
    }

    let body_width = width.saturating_sub(3).max(1);
    let mut previous: Option<&Message> = None;
    let mut day = None;
    for m in conv.shown() {
        let time = format::parse_time(&m.timestamp);
        let this_day = time.map(|t| t.date_naive());
        if this_day != day {
            day = this_day;
            previous = None;
            let label = time.map(|t| t.format("%A %-d %B %Y").to_string()).unwrap_or_default();
            lines.push(Line::raw(""));
            lines.push(Line::styled(format!("── {label} ──"), dim()).centered());
        }
        let is_selected = conv.selected.as_deref() == Some(m.id.as_str());
        let gutter = match (is_selected, focused) {
            (true, true) => Span::styled("▌", Style::new().fg(ACCENT)),
            (true, false) => Span::styled("▌", dim()),
            _ => Span::raw(" "),
        };
        let start = lines.len();
        let grouped = previous.is_some_and(|p| {
            p.sender_id == m.sender_id
                && match (format::parse_time(&p.timestamp), time) {
                    (Some(a), Some(b)) => (b - a).num_minutes() < GROUP_MINUTES,
                    _ => false,
                }
        });
        if !grouped {
            if previous.is_some() {
                lines.push(Line::raw(""));
            }
            let start_header = lines.len();
            lines.push(Line::from(vec![
                gutter.clone(),
                Span::styled(sender_name(m), sender_style(m)),
                Span::styled(
                    format!("  {}", time.map(|t| t.format("%H:%M").to_string()).unwrap_or_default()),
                    dim(),
                ),
            ]));
            if is_selected {
                selected = Some((start_header, 0));
            }
        }
        if let Some(reply_to) = &m.linked_message_id {
            let quoted = conv
                .messages
                .iter()
                .find(|q| &q.id == reply_to)
                .map(|q| format!("↪ {}: {}", sender_name(q), format::message_summary(q)))
                .unwrap_or_else(|| "↪ reply".into());
            lines.push(Line::from(vec![
                gutter.clone(),
                Span::raw(" "),
                Span::styled(truncate(&quoted, body_width), dim().add_modifier(Modifier::ITALIC)),
            ]));
        }
        let deleted = m.is_deleted == Some(true);
        let body = if deleted {
            "message deleted".to_owned()
        } else {
            body_text(m)
        };
        let body_style = if deleted {
            dim().add_modifier(Modifier::ITALIC)
        } else {
            Style::new()
        };
        let wrapped = if body.is_empty() {
            Vec::new()
        } else {
            wrap(&body, body_width)
        };
        let last = wrapped.len().saturating_sub(1);
        for (i, row) in wrapped.into_iter().enumerate() {
            let mut spans = vec![gutter.clone(), Span::raw("  "), Span::styled(row, body_style)];
            if i == last && m.edited_timestamp.is_some() && !deleted {
                spans.push(Span::styled(" (edited)", dim()));
            }
            lines.push(Line::from(spans));
        }
        for (index, a) in m.attachments.iter().enumerate().filter(|_| !deleted) {
            let playing = playing.filter(|p| p.message_id == m.id && p.index == index);
            let label = truncate(&file_label(a), body_width);
            let mut file = FileArea {
                line: lines.len(),
                rows: 1,
                cols: label.width() as u16,
                message_id: m.id.clone(),
                index,
                preview: None,
                wave: None,
            };
            if a.is_audio() {
                let url = a.source().unwrap_or_default();
                let wave = gallery.waveform(url);
                if wave.is_none() && a.is_voice_note == Some(true) && !url.is_empty() {
                    file.wave = Some((url.to_owned(), a.into()));
                }
                let spans = audio_spans(a, playing, wave, body_width);
                file.cols = spans.iter().map(Span::width).sum::<usize>() as u16;
                let mut line = vec![gutter.clone(), Span::raw("  ")];
                line.extend(spans);
                lines.push(Line::from(line));
                files.push(file);
                continue;
            }
            if let Some((url, cols, rows)) = gallery.size_for(a, body_width as u16) {
                // The label shows until the image is drawn over it.
                lines.push(Line::from(vec![
                    gutter.clone(),
                    Span::raw("  "),
                    Span::styled(label, dim()),
                ]));
                for _ in 1..rows {
                    lines.push(Line::from(gutter.clone()));
                }
                file.rows = usize::from(rows);
                file.cols = cols.max(file.cols);
                file.preview = Some(url);
            } else {
                let style = Style::new().fg(ACCENT).add_modifier(Modifier::UNDERLINED);
                lines.push(Line::from(vec![
                    gutter.clone(),
                    Span::raw("  "),
                    Span::styled(label, style),
                ]));
            }
            files.push(file);
        }
        if let Some(reactions) = reactions_text(m, me) {
            lines.push(Line::from(vec![
                gutter.clone(),
                Span::raw("  "),
                Span::styled(truncate(&reactions, body_width), dim()),
            ]));
        }
        if is_selected {
            selected = Some((selected.map_or(start, |(s, _)| s), lines.len()));
        }
        previous = Some(m);
    }

    let mut after_me = previous.is_some_and(Message::is_from_me);
    for p in &conv.pending {
        if !after_me {
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![Span::raw(" "), Span::styled("You", bold().fg(ME))]));
            after_me = true;
        }
        let rows = wrap(&p.text, body_width);
        let last = rows.len() - 1;
        for (i, row) in rows.into_iter().enumerate() {
            let mut spans = vec![Span::raw("   "), Span::styled(row, dim())];
            if i == last {
                spans.push(match &p.state {
                    PendingState::Sending => Span::styled(" ⋯", dim()),
                    PendingState::Sent(_) => Span::styled(" ✓", dim()),
                    PendingState::Failed(_) => Span::styled(" ✗", Style::new().fg(Color::Red)),
                });
            }
            lines.push(Line::from(spans));
        }
        if let PendingState::Failed(e) = &p.state {
            lines.push(Line::styled(
                truncate(&format!("   Not sent: {e}"), width),
                Style::new().fg(Color::Red),
            ));
        }
    }
    Drawn { lines, selected, files }
}

/// `[voice note] 0:12`, or `[voice note] ▶ 0:03 / 0:12` while it plays.
fn file_label(a: &Attachment) -> String {
    let mut label = format::attachment_label(a);
    if a.kind == "video"
        && let Some(name) = a.file_name.as_deref()
    {
        label = format!("{label} {}", one_line(name));
    }
    match a.duration.filter(|d| *d > 0.0) {
        Some(total) => format!("{label} {}", clock(total)),
        None => label,
    }
}

/// An audio file: ▶ (⏸ while playing, ⋯ while starting), then the waveform of a voice note (the
/// part played in colour) or the file's name, then the time.
fn audio_spans(a: &Attachment, playing: Option<&Playing>, wave: Option<&Waveform>, width: usize) -> Vec<Span<'static>> {
    let total = a.duration.or(wave.map(|w| w.duration)).filter(|d| *d > 0.0);
    let position = playing.map(|p| p.position().as_secs_f64());
    let icon = match playing.map(|p| p.state) {
        Some(PlayState::Preparing { .. }) => "⋯",
        Some(PlayState::Playing { .. }) => "⏸",
        _ => "▶",
    };
    let time = match (position, total) {
        (Some(at), Some(total)) => format!("{} / {}", clock(at.min(total)), clock(total)),
        (Some(at), None) => clock(at),
        (None, Some(total)) => clock(total),
        (None, None) => String::new(),
    };
    let accent = Style::new().fg(ACCENT);
    let mut spans = vec![Span::styled(format!("{icon} "), accent.add_modifier(Modifier::BOLD))];
    if a.is_voice_note == Some(true) {
        let room = width.saturating_sub(2 + time.width() + 1);
        let bars: Vec<char> = voice::bars(wave, voice::width(total, room)).chars().collect();
        let played = match (position, total) {
            (Some(at), Some(total)) => ((at / total).min(1.0) * bars.len() as f64).round() as usize,
            _ => 0,
        };
        let (done, rest) = bars.split_at(played);
        spans.push(Span::styled(done.iter().collect::<String>(), accent));
        let rest_style = if playing.is_some() {
            Style::new().fg(Color::DarkGray)
        } else {
            accent
        };
        spans.push(Span::styled(rest.iter().collect::<String>(), rest_style));
    } else {
        let mut label = format::attachment_label(a);
        if let Some(name) = a.file_name.as_deref() {
            label = format!("{label} {}", one_line(name));
        }
        let room = width.saturating_sub(2 + time.width() + 1);
        spans.push(Span::styled(
            truncate(&label, room),
            accent.add_modifier(Modifier::UNDERLINED),
        ));
    }
    if !time.is_empty() {
        spans.push(Span::styled(format!(" {time}"), dim()));
    }
    spans
}

/// `1:05`
fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn sender_name(m: &Message) -> String {
    if m.is_from_me() {
        "You".into()
    } else {
        one_line(format::sender_label(m))
    }
}

fn sender_style(m: &Message) -> Style {
    if m.is_from_me() {
        return bold().fg(ME);
    }
    let mut hasher = DefaultHasher::new();
    m.sender_id.hash(&mut hasher);
    bold().fg(PALETTE[hasher.finish() as usize % PALETTE.len()])
}

/// Text of a message, or a placeholder for events; files are drawn under it.
fn body_text(m: &Message) -> String {
    let text = m.text.as_deref().map(str::trim).unwrap_or_default();
    if text.is_empty() && m.attachments.is_empty() {
        format::message_summary(m)
    } else {
        text.to_owned()
    }
}

/// `👍 2  ❤️` with my own reactions marked by `*`.
fn reactions_text(m: &Message, me: Option<&str>) -> Option<String> {
    if m.reactions.is_empty() {
        return None;
    }
    let mut counts: BTreeMap<&str, (usize, bool)> = BTreeMap::new();
    for r in &m.reactions {
        let entry = counts.entry(r.reaction_key.as_str()).or_default();
        entry.0 += 1;
        entry.1 |= Some(r.participant_id.as_str()) == me;
    }
    let parts: Vec<String> = counts
        .into_iter()
        .map(|(key, (n, mine))| {
            let mut s = key.to_owned();
            if n > 1 {
                s += &format!(" {n}");
            }
            if mine {
                s.push('*');
            }
            s
        })
        .collect();
    Some(parts.join("  "))
}

/// Word-wraps `text` to `width` columns, keeping its line breaks and cutting words too long
/// for a line.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        let mut line_width = 0;
        for word in paragraph.split(' ') {
            let word_width = word.width();
            if line_width > 0 && line_width + 1 + word_width <= width {
                line.push(' ');
                line.push_str(word);
                line_width += 1 + word_width;
                continue;
            }
            if line_width > 0 {
                out.push(std::mem::take(&mut line));
                line_width = 0;
            }
            for c in word.chars() {
                let w = c.width().unwrap_or(0);
                if line_width + w > width && line_width > 0 {
                    out.push(std::mem::take(&mut line));
                    line_width = 0;
                }
                line.push(c);
                line_width += w;
            }
        }
        out.push(line);
    }
    out
}

fn draw_compose(f: &mut Frame, app: &mut App, chat_id: &str, area: Rect) {
    app.areas.compose = area;
    let focused = app.focus == Focus::Compose && app.modal.is_none();
    let conv = app.conversations.get(chat_id);
    let draft = app.draft(chat_id);
    let title = match draft.map(|d| &d.mode) {
        Some(Compose::Reply(id)) => {
            let quoted = conv
                .and_then(|c| c.messages.iter().find(|m| &m.id == id))
                .map(|m| format!("{}: {}", sender_name(m), format::message_summary(m)))
                .unwrap_or_default();
            let room = usize::from(area.width.saturating_sub(20));
            format!(" ↪ Reply to {} ", truncate(&quoted, room))
        }
        Some(Compose::Edit(_)) => " ✎ Edit message ".into(),
        _ => " Message ".into(),
    };
    let mut block = frame(focused).title(Span::styled(title, bold()));
    if focused && draft.is_some_and(|d| d.mode != Compose::Message) {
        block = block.title_bottom(Line::styled(" Esc cancel ", dim()).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.read_only {
        f.render_widget(Line::styled("Read-only mode: sending is disabled.", dim()), inner);
        return;
    }
    let editor = draft.map(|d| &d.editor);
    if editor.is_none_or(|e| e.text().is_empty()) {
        let placeholder = if focused {
            let title = conv.map(|c| one_line(&c.chat.title)).unwrap_or_default();
            format!("Message {title}…  (/file PATH sends a file)")
        } else {
            "Press i to write a message".into()
        };
        f.render_widget(
            Line::styled(truncate(&placeholder, usize::from(inner.width)), dim()),
            inner,
        );
        if focused {
            f.set_cursor_position((inner.x, inner.y));
        }
        return;
    }
    let rendered = editor.expect("checked above").render(usize::from(inner.width));
    let height = usize::from(inner.height).max(1);
    let first = (rendered.cursor_row + 1).saturating_sub(height);
    let lines: Vec<Line> = rendered
        .rows
        .iter()
        .skip(first)
        .take(height)
        .map(|r| Line::raw(r.clone()))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
    if focused {
        f.set_cursor_position((
            inner.x + rendered.cursor_col as u16,
            inner.y + (rendered.cursor_row - first) as u16,
        ));
    }
}

// ── Status bar and modals ──

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    let c = &app.connection;
    let (label, color) = if c.stopped {
        (" ✕ offline ", Color::Red)
    } else if c.problem.is_some() {
        (" ⟳ reconnecting ", Color::Yellow)
    } else if c.polling {
        (" ◌ polling ", Color::Yellow)
    } else {
        (" ● live ", Color::Green)
    };
    let mut left = vec![Span::styled(label, Style::new().fg(color))];
    if app.read_only {
        left.push(Span::styled(" read-only ", Style::new().fg(Color::Magenta)));
    }
    if let Some(toast) = &app.toast {
        let style = if toast.error {
            Style::new().fg(Color::Red)
        } else {
            Style::new()
        };
        left.push(Span::styled(format!(" {}", one_line(&toast.text)), style));
    }
    let hints = match app.focus {
        _ if app.search.is_some() && app.focus == Focus::Chats => "↵ search all chats · Esc cancel ",
        Focus::Chats => "↵ open · / search · u unread · f inbox · m read · a archive · ? help · q quit ",
        Focus::Messages => "r reply · e edit · d delete · + react · o open · p play · Esc back · ? help ",
        Focus::Compose => "↵ send · Alt+↵ new line · ↑ messages · Esc back ",
    };
    let left = Line::from(left);
    let free = usize::from(area.width).saturating_sub(left.width() + 1);
    f.render_widget(left, area);
    if hints.width() <= free {
        f.render_widget(Line::styled(hints, dim()).right_aligned(), area);
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

const HELP: &[(&str, &str)] = &[
    ("", "Anywhere"),
    ("Tab / Shift+Tab", "Next / previous pane"),
    ("Ctrl+C", "Quit"),
    ("? / q", "This help / quit (outside the composer)"),
    ("", "Chat list"),
    ("↑↓ j k, PgUp PgDn, g G", "Move"),
    ("↵ l i", "Open the chat and write"),
    ("/", "Filter loaded chats; ↵ searches all chats"),
    ("u", "Unread chats only (toggle)"),
    ("f", "Inbox → low priority → archive"),
    ("m", "Mark read / unread"),
    ("a", "Archive / unarchive"),
    ("r", "Reload"),
    ("", "Messages"),
    (
        "↑↓ j k, PgUp PgDn, g G",
        "Select a message (older ones load at the top)",
    ),
    ("r", "Reply"),
    ("+", "React (1–6 quick reactions, or type one)"),
    ("e / d", "Edit / delete my message"),
    ("o / click", "Open the file in its app"),
    ("p / click", "Play / pause a voice note"),
    ("Esc", "Back to the chat list"),
    ("", "Composer"),
    ("↵", "Send"),
    ("Alt+↵, Ctrl+J", "New line"),
    ("/file PATH", "Send a file (// sends a message starting with /)"),
    ("Ctrl+A E W U K", "Start, end, delete word, line start, line end"),
    ("Esc", "Cancel the reply or edit, then back"),
];

fn draw_modal(f: &mut Frame, app: &mut App) {
    let Some(modal) = &mut app.modal else {
        return;
    };
    let area = f.area();
    match modal {
        Modal::Help { scroll } => {
            let lines: Vec<Line> = HELP
                .iter()
                .map(|(keys, what)| {
                    if keys.is_empty() {
                        Line::styled(format!(" {what}"), bold().fg(ACCENT))
                    } else {
                        Line::from(vec![Span::styled(format!("   {keys:<24}"), bold()), Span::raw(*what)])
                    }
                })
                .collect();
            let rect = centered(area, 78, lines.len() as u16 + 2);
            let rows = usize::from(rect.height.saturating_sub(2));
            *scroll = (*scroll).min(lines.len().saturating_sub(rows));
            let hint = if lines.len() > rows {
                " ↑↓ scroll · any other key closes "
            } else {
                " any key closes "
            };
            f.render_widget(Clear, rect);
            let block = frame(true)
                .title(Span::styled(" Shortcuts ", bold()))
                .title_bottom(Line::styled(hint, dim()).right_aligned());
            let shown: Vec<Line> = lines.into_iter().skip(*scroll).collect();
            f.render_widget(Paragraph::new(shown).block(block), rect);
        }
        Modal::Confirm { prompt, .. } => {
            let rect = centered(area, (prompt.width() as u16 + 6).max(30), 4);
            f.render_widget(Clear, rect);
            let lines = vec![
                Line::raw(format!(" {prompt}")),
                Line::styled(" y confirms · any other key cancels", dim()),
            ];
            f.render_widget(Paragraph::new(lines).block(frame(true)), rect);
        }
        Modal::React { editor, .. } => {
            let quick: Vec<String> = QUICK_REACTIONS
                .iter()
                .enumerate()
                .map(|(i, r)| format!("{} {r}", i + 1))
                .collect();
            let rect = centered(area, 46, 5);
            f.render_widget(Clear, rect);
            let rendered = editor.render(20);
            let lines = vec![
                Line::raw(format!(" {}", quick.join("  "))),
                Line::from(vec![
                    Span::styled(" or type one, then ↵: ", dim()),
                    Span::raw(rendered.rows.last().cloned().unwrap_or_default()),
                ]),
                Line::styled(" Esc cancels", dim()),
            ];
            let block = frame(true).title(Span::styled(" React ", bold()));
            let inner = block.inner(rect);
            f.render_widget(Paragraph::new(lines).block(block), rect);
            f.set_cursor_position((inner.x + 23 + rendered.cursor_col as u16, inner.y + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_words_and_cuts_long_ones() {
        assert_eq!(wrap("hello big world", 9), ["hello big", "world"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\n\nb", 10), ["a", "", "b"]);
        assert_eq!(wrap("日本語です", 4), ["日本", "語で", "す"]);
    }
}
