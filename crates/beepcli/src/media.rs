//! Links to the files attached to messages.
//!
//! The API gives each file a `srcURL`: a local `file://` URL once Beeper Desktop has the file,
//! otherwise an `mxc://` or `localmxc://` URL that only Beeper can read. [`resolve_links`] has
//! Beeper download those files so that every link printed can be opened.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context as _;
use beepcli_core::models::{Attachment, Chat, Message};
use beepcli_core::{Client, Error};
use futures_util::{StreamExt, stream};

/// Downloads run in parallel.
const JOBS: usize = 4;
/// Largest file copied from a remote Beeper Desktop (the API accepts uploads up to 500 MB).
const MAX_COPY: usize = 500_000_000;

/// Replaces the `srcURL` of files that cannot be opened directly by a local `file://` URL.
/// Files that cannot be downloaded keep their URL, with a note on stderr.
pub async fn resolve_links<'a>(client: &Client, messages: impl IntoIterator<Item = &'a mut Message>) {
    let mut attachments: Vec<&mut Attachment> = messages
        .into_iter()
        .filter(|m| m.is_deleted != Some(true))
        .flat_map(|m| m.attachments.iter_mut())
        .collect();
    let wanted: HashSet<String> = attachments
        .iter()
        .filter_map(|a| to_download(&MediaFile::from(&**a)))
        .collect();
    if wanted.is_empty() {
        return;
    }
    // Without Beeper Desktop or a valid token every download would fail the same way.
    let give_up = AtomicBool::new(false);
    let results: HashMap<String, Option<Result<String, String>>> = stream::iter(wanted)
        .map(|url| {
            let give_up = &give_up;
            async move {
                if give_up.load(Ordering::Relaxed) {
                    return (url, None);
                }
                let result = client.download_asset(&url).await;
                if let Err(e) = &result
                    && matches!(
                        e,
                        Error::Unreachable { .. } | Error::MissingToken | Error::Unauthorized { .. }
                    )
                {
                    give_up.store(true, Ordering::Relaxed);
                }
                (url, Some(result.map_err(|e| e.to_string())))
            }
        })
        .buffer_unordered(JOBS)
        .collect()
        .await;

    let mut failed = 0;
    let mut first_error = None;
    for a in attachments.iter_mut() {
        let Some(url) = to_download(&MediaFile::from(&**a)) else {
            continue;
        };
        match results.get(&url) {
            Some(Some(Ok(local))) => a.src_url = Some(local.clone()),
            Some(Some(Err(e))) => {
                failed += 1;
                first_error.get_or_insert_with(|| e.clone());
            }
            _ => failed += 1,
        }
    }
    if let Some(e) = first_error {
        let files = if failed == 1 { "file" } else { "files" };
        eprintln!("note: could not get {failed} {files} from Beeper Desktop ({e}); their links are left as is");
    }
}

/// [`resolve_links`] for the last messages of chats.
pub async fn resolve_previews(client: &Client, chats: &mut [Chat]) {
    resolve_links(client, chats.iter_mut().filter_map(|c| c.preview.as_deref_mut())).await;
}

/// What is needed to get a copy of an attached file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    pub src_url: Option<String>,
    pub id: Option<String>,
    pub file_name: Option<String>,
}

impl From<&Attachment> for MediaFile {
    fn from(a: &Attachment) -> Self {
        Self {
            src_url: a.src_url.clone(),
            id: a.id.clone(),
            file_name: a.file_name.clone(),
        }
    }
}

impl MediaFile {
    /// `srcURL`, or else the `id` (an `mxc://` URL).
    fn source(&self) -> Option<&str> {
        [self.src_url.as_deref(), self.id.as_deref()]
            .into_iter()
            .flatten()
            .find(|u| !u.is_empty())
    }
}

/// The URL to have Beeper download, if the file cannot be opened from its current `srcURL`.
fn to_download(a: &MediaFile) -> Option<String> {
    let src = a.src_url.as_deref().unwrap_or_default();
    if is_web(src) || local_file(src).is_some_and(|p| p.exists()) {
        return None;
    }
    [a.src_url.as_deref(), a.id.as_deref()]
        .into_iter()
        .flatten()
        .find(|u| is_beeper_url(u))
        .map(str::to_owned)
}

fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn is_beeper_url(url: &str) -> bool {
    url.starts_with("mxc://") || url.starts_with("localmxc://")
}

/// Path of a `file://` URL.
pub fn local_file(url: &str) -> Option<PathBuf> {
    url::Url::parse(url)
        .ok()
        .filter(|u| u.scheme() == "file")
        .and_then(|u| u.to_file_path().ok())
}

/// A local file (or web URL) for an attachment, to open or play it. Files Beeper Desktop does not
/// have yet are downloaded; if Beeper runs on another machine, the file is copied to a cache.
pub async fn local_copy(client: &Client, a: &MediaFile) -> anyhow::Result<String> {
    let src = a.source().context("this file has no URL")?;
    if is_web(src) || local_file(src).is_some_and(|p| p.exists()) {
        return Ok(src.to_owned());
    }
    let mut src = src.to_owned();
    if let Some(url) = to_download(a) {
        src = client.download_asset(&url).await?;
        if local_file(&src).is_some_and(|p| p.exists()) {
            return Ok(src);
        }
    }
    let path = cache_path(&src, a.file_name.as_deref())?;
    if !path.exists() {
        let data = client.asset(&src, MAX_COPY).await?;
        std::fs::create_dir_all(path.parent().expect("cache_path has a parent"))?;
        std::fs::write(&path, data).with_context(|| format!("writing {}", path.display()))?;
    }
    url::Url::from_file_path(&path)
        .map(String::from)
        .map_err(|()| anyhow::anyhow!("invalid path {}", path.display()))
}

/// `<temp>/beepcli-media/<hash of url>.<extension of the file name>`.
fn cache_path(url: &str, file_name: Option<&str>) -> anyhow::Result<PathBuf> {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    let ext = file_name
        .and_then(|n| Path::new(n).extension())
        .and_then(|e| e.to_str())
        .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    Ok(std::env::temp_dir()
        .join("beepcli-media")
        .join(format!("{:016x}{ext}", hasher.finish())))
}

/// A program to play an audio file from `from`: `$BEEPCLI_PLAYER`, else ffplay, mpv or (for the
/// formats it knows) afplay, and where it starts (only ffplay and mpv can start past the
/// beginning). `None` if none is installed.
pub fn player(path: &Path, from: std::time::Duration) -> Option<(std::process::Command, std::time::Duration)> {
    use std::process::Command;
    use std::time::Duration;
    // `seek` gives the arguments to start at `from`, for the players that can.
    let with = |program: &Path, args: &[&str], seek: &[String]| {
        let mut cmd = Command::new(program);
        cmd.args(args);
        let start = if from.is_zero() || seek.is_empty() {
            Duration::ZERO
        } else {
            cmd.args(seek);
            from
        };
        cmd.arg(path);
        (cmd, start)
    };
    let secs = format!("{:.2}", from.as_secs_f64());
    if let Some(custom) = std::env::var("BEEPCLI_PLAYER").ok().filter(|v| !v.trim().is_empty()) {
        let mut words = custom.split_whitespace();
        let mut cmd = Command::new(words.next()?);
        cmd.args(words).arg(path);
        return Some((cmd, Duration::ZERO));
    }
    if let Some(ffplay) = find_program("ffplay") {
        let args = ["-nodisp", "-autoexit", "-loglevel", "quiet"];
        return Some(with(&ffplay, &args, &["-ss".into(), secs]));
    }
    if let Some(mpv) = find_program("mpv") {
        return Some(with(
            &mpv,
            &["--no-video", "--really-quiet"],
            &[format!("--start={secs}")],
        ));
    }
    // afplay (macOS) cannot read Ogg/Opus, the format of most voice notes.
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_lowercase();
    if !matches!(ext.as_str(), "ogg" | "oga" | "opus" | "webm")
        && let Some(afplay) = find_program("afplay")
    {
        return Some(with(&afplay, &[], &[]));
    }
    None
}

pub fn find_program(name: &str) -> Option<PathBuf> {
    let names = if cfg!(windows) {
        vec![format!("{name}.exe")]
    } else {
        vec![name.to_owned()]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

/// Opens a URL or file with the default application.
pub fn open(target: &str) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = Command::new("rundll32");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = Command::new("xdg-open");
    cmd.arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn message(attachments: serde_json::Value) -> Message {
        serde_json::from_value(
            json!({"id": "1", "chatID": "!c:x", "accountID": "a", "senderID": "@b:x",
            "timestamp": "2026-01-01T10:00:00Z", "sortKey": "1", "attachments": attachments}),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn resolves_beeper_urls_once_and_keeps_others() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/assets/download"))
            .and(body_json(json!({"url": "mxc://x/a"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"srcURL": "file:///tmp/a.jpg"})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/assets/download"))
            .and(body_json(json!({"url": "localmxc://x/gone"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"error": "Media not found"})))
            .mount(&server)
            .await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        let here = url::Url::from_file_path(std::env::current_dir().unwrap())
            .unwrap()
            .to_string();
        let mut messages = [
            message(json!([{"type": "img", "srcURL": "mxc://x/a"}, {"type": "img", "srcURL": "https://e.com/b.png"}])),
            // A stale local copy is downloaded again from its `id`.
            message(
                json!([{"type": "img", "id": "mxc://x/a", "srcURL": "file:///nonexistent/a.jpg"},
                           {"type": "unknown", "srcURL": here}]),
            ),
            message(json!([{"type": "audio", "srcURL": "localmxc://x/gone"}])),
        ];
        resolve_links(&client, messages.iter_mut()).await;
        let src = |m: usize, a: usize| messages[m].attachments[a].src_url.clone().unwrap();
        assert_eq!(src(0, 0), "file:///tmp/a.jpg");
        assert_eq!(src(0, 1), "https://e.com/b.png");
        assert_eq!(src(1, 0), "file:///tmp/a.jpg");
        assert_eq!(src(1, 1), here);
        assert_eq!(src(2, 0), "localmxc://x/gone");
    }

    #[tokio::test]
    async fn gives_up_without_beeper_desktop() {
        let client = Client::new("http://127.0.0.1:9", Some("t".into())).unwrap();
        let mut messages: Vec<Message> = (0..10)
            .map(|i| message(json!([{"type": "img", "srcURL": format!("mxc://x/{i}")}])))
            .collect();
        resolve_links(&client, messages.iter_mut()).await;
        assert_eq!(messages[9].attachments[0].src_url.as_deref(), Some("mxc://x/9"));
    }
}
