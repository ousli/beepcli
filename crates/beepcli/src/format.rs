//! Human-readable formatting: times, widths, tables and message summaries.

use beepcli_core::models::{Attachment, Message};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn parse_time(s: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Local))
}

/// Compact time for lists: `14:32` today, `Mon 14:32` this week, `5 May` this year, else `2025-05-05`.
pub fn short_time(t: DateTime<Local>, now: DateTime<Local>) -> String {
    let days = (now.date_naive() - t.date_naive()).num_days();
    if days == 0 {
        t.format("%H:%M").to_string()
    } else if (1..7).contains(&days) {
        t.format("%a %H:%M").to_string()
    } else if t.year() == now.year() {
        t.format("%-d %b").to_string()
    } else {
        t.format("%Y-%m-%d").to_string()
    }
}

pub fn short_time_str(s: Option<&str>) -> String {
    s.and_then(parse_time)
        .map(|t| short_time(t, Local::now()))
        .unwrap_or_default()
}

/// Elapsed time as `now`, `5m`, `3h`, `2d`, `6w` or `1y`.
pub fn ago(t: DateTime<Local>, now: DateTime<Local>) -> String {
    let secs = (now - t).num_seconds().max(0);
    match secs {
        0..60 => "now".to_owned(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        86_400..1_209_600 => format!("{}d", secs / 86_400),
        1_209_600..31_536_000 => format!("{}w", secs / 604_800),
        _ => format!("{}y", secs / 31_536_000),
    }
}

/// Parses a date argument: `2026-05-01` (local midnight), RFC 3339, or relative `30m`, `2h`, `7d`, `4w`, `1y`.
pub fn parse_date_arg(s: &str, now: DateTime<Utc>) -> anyhow::Result<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let midnight = d.and_hms_opt(0, 0, 0).expect("valid time");
        if let Some(t) = Local.from_local_datetime(&midnight).earliest() {
            return Ok(t.with_timezone(&Utc));
        }
    }
    if let Some(delta) = parse_duration(s) {
        return Ok(now - delta);
    }
    anyhow::bail!("invalid date `{s}`: use YYYY-MM-DD, RFC 3339 or a duration like 30m, 2h, 7d, 4w, 1y")
}

/// `30m`, `2h`, `7d`, `4w` or `1y` (365 days).
fn parse_duration(s: &str) -> Option<Duration> {
    let unit = s.chars().last()?;
    let n = s[..s.len() - unit.len_utf8()].parse::<i64>().ok()?;
    match unit {
        'm' => Some(Duration::minutes(n)),
        'h' => Some(Duration::hours(n)),
        'd' => Some(Duration::days(n)),
        'w' => Some(Duration::weeks(n)),
        'y' => Some(Duration::days(365 * n)),
        _ => None,
    }
}

/// Hour of a reminder given as a day without a time (`tomorrow`, `friday`, `2026-12-24`).
const DEFAULT_HOUR: u32 = 9;

/// Parses a future time: `30m`/`2h`/`3d`/`1w` from now (an optional `in ` prefix is allowed),
/// `18:00` (today, or tomorrow once passed), `tomorrow`, `friday`, `2026-12-24`, each optionally
/// followed by a time, or RFC 3339. A day without a time means 09:00.
pub fn parse_when(input: &str, now: DateTime<Local>) -> anyhow::Result<DateTime<Local>> {
    let lower = input.trim().to_lowercase();
    let s = lower.strip_prefix("in ").unwrap_or(&lower).trim();
    let invalid = || {
        anyhow::anyhow!(
            "invalid time `{}`: use a delay (30m, 2h, 3d, 1w), a time (18:00), a day (tomorrow, friday, \
             2026-12-24) optionally followed by a time, or RFC 3339",
            input.trim()
        )
    };
    let t = if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        t.with_timezone(&Local)
    } else if let Some(delta) = parse_duration(s).filter(|d| *d > Duration::zero()) {
        now + delta
    } else {
        // `2026-12-24t10:00` (lowercased RFC 3339 style without seconds or offset).
        let s = if s.len() > 10 && s.as_bytes()[10] == b't' {
            format!("{} {}", &s[..10], &s[11..])
        } else {
            s.to_owned()
        };
        let mut words: Vec<&str> = s.split_whitespace().collect();
        let time = match words.last().and_then(|w| NaiveTime::parse_from_str(w, "%H:%M").ok()) {
            Some(time) => {
                words.pop();
                Some(time)
            }
            None => None,
        };
        let today = now.date_naive();
        let date = match words.as_slice() {
            [] if time.is_some() => today,
            ["today"] => today,
            ["tomorrow"] => today + Duration::days(1),
            [day] => match (day.parse::<Weekday>(), NaiveDate::parse_from_str(day, "%Y-%m-%d")) {
                (Ok(weekday), _) => {
                    let ahead = (7 + weekday.num_days_from_monday() - today.weekday().num_days_from_monday()) % 7;
                    today + Duration::days(if ahead == 0 { 7 } else { i64::from(ahead) })
                }
                (_, Ok(date)) => date,
                _ => return Err(invalid()),
            },
            _ => return Err(invalid()),
        };
        let time = time.unwrap_or_else(|| NaiveTime::from_hms_opt(DEFAULT_HOUR, 0, 0).expect("valid time"));
        let mut t = Local
            .from_local_datetime(&date.and_time(time))
            .earliest()
            .ok_or_else(invalid)?;
        // A bare time that has already passed today means tomorrow.
        if words.is_empty() && t <= now {
            t += Duration::days(1);
        }
        t
    };
    if t <= now {
        anyhow::bail!("`{}` is in the past", input.trim());
    }
    Ok(t)
}

pub fn to_api_time(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Truncates to `max` terminal columns, ending with `…` when cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut width = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if width + w + 1 > max {
            break;
        }
        width += w;
        out.push(c);
    }
    out.push('…');
    out
}

/// Collapses whitespace (including newlines) into single spaces.
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Single-line description of a message: its text, or a placeholder for media and events.
pub fn message_summary(m: &Message) -> String {
    if m.is_deleted == Some(true) {
        return "[deleted]".to_owned();
    }
    let text = m.text.as_deref().map(one_line).unwrap_or_default();
    let attachment = m.attachments.first().map(attachment_label);
    match (attachment, text.is_empty()) {
        (Some(a), true) => a,
        (Some(a), false) => format!("{a} {text}"),
        (None, false) => text,
        (None, true) => match m.kind.as_deref() {
            Some(k) if k != "TEXT" => format!("[{}]", k.to_lowercase()),
            _ => "[message]".to_owned(),
        },
    }
}

/// `[image]`, `[voice note]`, `[file: report.pdf]`…
pub fn attachment_label(a: &Attachment) -> String {
    let kind = if a.is_sticker == Some(true) {
        "sticker"
    } else if a.is_gif == Some(true) {
        "gif"
    } else if a.is_voice_note == Some(true) {
        "voice note"
    } else {
        match a.kind.as_str() {
            "img" => "image",
            "video" => "video",
            "audio" => "audio",
            _ => "file",
        }
    };
    match &a.file_name {
        Some(name) if kind == "file" => format!("[file: {name}]"),
        _ => format!("[{kind}]"),
    }
}

/// [`message_summary`] cut to `width` columns, followed by the links to the files.
pub fn summary_with_links(m: &Message, width: usize) -> String {
    let summary = truncate(&message_summary(m), width);
    let links: Vec<&str> = m.attachments.iter().filter_map(Attachment::source).collect();
    if m.is_deleted == Some(true) || links.is_empty() {
        summary
    } else {
        format!("{summary} {}", links.join(" "))
    }
}

pub fn sender_label(m: &Message) -> &str {
    if m.is_from_me() {
        "me"
    } else {
        m.sender_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&m.sender_id)
    }
}

/// Left-aligned columns separated by two spaces; the last column is not padded.
pub struct Table {
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(headers: &[&str]) -> Self {
        Self {
            rows: vec![headers.iter().map(|h| (*h).to_owned()).collect()],
        }
    }

    pub fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    pub fn is_empty(&self) -> bool {
        self.rows.len() <= 1
    }

    pub fn render(&self) -> String {
        let cols = self.rows.iter().map(Vec::len).max().unwrap_or(0);
        let widths: Vec<usize> = (0..cols)
            .map(|i| {
                self.rows
                    .iter()
                    .filter_map(|r| r.get(i))
                    .map(|c| c.width())
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let mut out = String::new();
        for row in &self.rows {
            let mut line = String::new();
            for (i, cell) in row.iter().enumerate() {
                line.push_str(cell);
                if i + 1 < row.len() {
                    line.push_str(&" ".repeat(widths[i] - cell.width() + 2));
                }
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    pub fn print(&self) {
        print!("{}", self.render());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    #[test]
    fn short_time_depends_on_age() {
        let now = local(2026, 5, 10, 18, 0);
        assert_eq!(short_time(local(2026, 5, 10, 9, 5), now), "09:05");
        assert_eq!(short_time(local(2026, 5, 8, 9, 5), now), "Fri 09:05");
        assert_eq!(short_time(local(2026, 3, 1, 9, 5), now), "1 Mar");
        assert_eq!(short_time(local(2025, 3, 1, 9, 5), now), "2025-03-01");
    }

    #[test]
    fn ago_uses_largest_unit() {
        let now = local(2026, 5, 10, 18, 0);
        assert_eq!(ago(now, now), "now");
        assert_eq!(ago(now - Duration::minutes(5), now), "5m");
        assert_eq!(ago(now - Duration::hours(3), now), "3h");
        assert_eq!(ago(now - Duration::days(20), now), "2w");
    }

    #[test]
    fn date_args() {
        let now = Utc.with_ymd_and_hms(2026, 5, 10, 12, 0, 0).unwrap();
        assert_eq!(parse_date_arg("2h", now).unwrap(), now - Duration::hours(2));
        assert_eq!(parse_date_arg("7d", now).unwrap(), now - Duration::days(7));
        assert_eq!(
            parse_date_arg("2026-01-02T03:04:05Z", now).unwrap(),
            Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap()
        );
        let day = parse_date_arg("2026-01-02", now).unwrap().with_timezone(&Local);
        assert_eq!(day.format("%Y-%m-%d %H:%M").to_string(), "2026-01-02 00:00");
        assert!(parse_date_arg("yesterday", now).is_err());
        assert!(parse_date_arg("5x", now).is_err());
        assert_eq!(parse_date_arg("1y", now).unwrap(), now - Duration::days(365));
        assert_eq!(to_api_time(now), "2026-05-10T12:00:00.000Z");
    }

    #[test]
    fn reminder_times() {
        // Sunday 10 May 2026, 18:00.
        let now = local(2026, 5, 10, 18, 0);
        let when = |s: &str| parse_when(s, now).map(|t| t.format("%a %Y-%m-%d %H:%M").to_string());
        assert_eq!(when("2h").unwrap(), "Sun 2026-05-10 20:00");
        assert_eq!(when("in 3d").unwrap(), "Wed 2026-05-13 18:00");
        assert_eq!(when("20:30").unwrap(), "Sun 2026-05-10 20:30");
        assert_eq!(when("9:15").unwrap(), "Mon 2026-05-11 09:15", "passed today: tomorrow");
        assert_eq!(when("Tomorrow").unwrap(), "Mon 2026-05-11 09:00");
        assert_eq!(when("tomorrow 14:00").unwrap(), "Mon 2026-05-11 14:00");
        assert_eq!(when("friday").unwrap(), "Fri 2026-05-15 09:00");
        assert_eq!(
            when("sun 8:00").unwrap(),
            "Sun 2026-05-17 08:00",
            "same weekday: next week"
        );
        assert_eq!(when("2026-12-24").unwrap(), "Thu 2026-12-24 09:00");
        assert_eq!(when("2026-12-24 18:30").unwrap(), "Thu 2026-12-24 18:30");
        assert_eq!(when("2026-12-24T18:30").unwrap(), "Thu 2026-12-24 18:30");
        assert!(when("2026-01-01").unwrap_err().to_string().contains("in the past"));
        assert!(when("today 9:00").unwrap_err().to_string().contains("in the past"));
        assert!(when("-2h").is_err() && when("later").is_err() && when("").is_err());
    }

    #[test]
    fn truncate_counts_columns() {
        assert_eq!(truncate("hello", 5), "hello");
        assert_eq!(truncate("hello world", 6), "hello…");
        assert_eq!(truncate("日本語テキスト", 7), "日本語…");
    }

    #[test]
    fn table_aligns_wide_chars() {
        let mut t = Table::new(&["A", "B"]);
        t.row(vec!["日本".into(), "x".into()]);
        t.row(vec!["abcdef".into(), "".into()]);
        assert_eq!(t.render(), "A       B\n日本    x\nabcdef\n");
    }

    #[test]
    fn message_summaries() {
        let base = serde_json::json!({
            "id": "1", "chatID": "c", "accountID": "a", "senderID": "s",
            "timestamp": "2026-05-05T20:20:12.497Z", "sortKey": "1"
        });
        let msg = |extra: serde_json::Value| {
            let mut v = base.clone();
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<Message>(v).unwrap()
        };
        assert_eq!(
            message_summary(&msg(serde_json::json!({"text": "hi\n  there"}))),
            "hi there"
        );
        assert_eq!(
            message_summary(&msg(
                serde_json::json!({"attachments": [{"type": "img"}], "text": "look"})
            )),
            "[image] look"
        );
        assert_eq!(
            message_summary(&msg(
                serde_json::json!({"attachments": [{"type": "unknown", "fileName": "a.pdf"}]})
            )),
            "[file: a.pdf]"
        );
        assert_eq!(
            message_summary(&msg(serde_json::json!({"type": "REACTION"}))),
            "[reaction]"
        );
        assert_eq!(
            message_summary(&msg(serde_json::json!({"isDeleted": true, "text": "x"}))),
            "[deleted]"
        );
        assert_eq!(sender_label(&msg(serde_json::json!({"isSender": true}))), "me");
        assert_eq!(sender_label(&msg(serde_json::json!({"senderName": "Ann"}))), "Ann");
    }
}
