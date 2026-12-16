# beepcli

[![CI](https://github.com/ousli/beepcli/actions/workflows/ci.yml/badge.svg)](https://github.com/ousli/beepcli/actions/workflows/ci.yml)

**All your chats, in your terminal.** beepcli is a terminal client for [Beeper Desktop](https://www.beeper.com/):
read, search and answer your WhatsApp, Telegram, Instagram, Signal… conversations from the command line or
a full-screen interface, watch new messages arrive live, and script everything.

beepcli only talks to Beeper Desktop, on your own computer, through the
[Beeper Desktop API](https://developers.beeper.com/desktop-api): no extra server, no account to create.

> beepcli is an independent project, not affiliated with or endorsed by Beeper.

## Quick start

1. In Beeper Desktop, turn on **Settings → Developers → Beeper Desktop API**.
2. [Install beepcli](#install): download it from the [releases page](https://github.com/ousli/beepcli/releases).
3. Log in: a browser tab opens, then approve beepcli in Beeper Desktop.

   ```sh
   beepcli auth login
   ```
4. Check that everything works, then have a look around:

   ```sh
   beepcli doctor      # API, token, accounts: all green?
   beepcli inbox       # chats with unread messages
   beepcli tui         # the full-screen interface (press ? for help)
   ```

## A taste of it

```sh
beepcli inbox                                   # what's unread
beepcli messages list "Alice"                   # a chat, by name
beepcli send "Alice" "On my way, **10 min**"    # asks for confirmation first
beepcli follow "Family"                         # live conversation, Ctrl-C to stop
beepcli tail --incoming                         # every new message, from every chat
beepcli messages search "concert tickets" --after 30d
beepcli archive --read --older-than 6w --dry-run
beepcli remind "Alice" tomorrow 18:30
```

## Features

- **Interactive interface** (`beepcli tui`): live inbox and conversation, replies, edits, reactions, files,
  image previews and voice notes
- **Real links to attachments**: images, voice notes and files show as `file://` links you can open
- **Real time**: `tail` / `follow` print new messages as they arrive
- **Read and search**: accounts, chats, messages, unread inbox, search across every network
- **Write**: send (text, reply, file), edit, delete, react, mark read/unread, always with a confirmation
- **Tidy up**: reminders, archive / unarchive by name or in bulk with filters (`--dry-run` first)
- **Fast offline search** in a local index (`beepcli index`, `--local`)
- **Scriptable**: `--json`, `--template` and `--jq` on every command
- **Safe by default**: login through Beeper Desktop, token in the system keychain, `--read-only` mode

## Requirements

- Beeper Desktop running on the same computer, with **Settings → Developers → Beeper Desktop API** enabled
  (it listens on `http://localhost:23373`).
- macOS, Linux or Windows 10/11. On Windows, use [Windows Terminal](https://aka.ms/terminal) for the
  best results.
- Optional: [ffmpeg](https://ffmpeg.org) (`brew install ffmpeg`, `apt install ffmpeg`) to play voice
  notes in the interface and draw their waveform (mpv also plays them).

## Install

**Prebuilt binaries** for macOS (Apple silicon, Intel), Linux (x86_64, arm64) and Windows (x86_64) are
attached to each [GitHub release](https://github.com/ousli/beepcli/releases): extract the archive and put
`beepcli` (`beepcli.exe` on Windows) in a folder of your `PATH`.

- macOS: the binaries are not notarized. If macOS blocks the program, run
  `xattr -d com.apple.quarantine beepcli`.
- Windows: SmartScreen may warn about an unknown publisher the first time: choose **More info → Run anyway**.

**From source**, with Rust 1.90 or later (on Windows, the Visual Studio C++ Build Tools are needed too):

```sh
cargo install --locked --git https://github.com/ousli/beepcli beepcli
```

## Logging in

`beepcli auth login` opens a browser tab; approve beepcli in Beeper Desktop and you are done. The token
is saved in the system keychain.

```sh
beepcli auth login
# read-only access:
beepcli auth login --scope read
```

You can also create a token by hand in Beeper Desktop (**Settings → Developers → Approved connections →
"+"**) and store it (input is hidden; checked before being saved, `--no-verify` to skip):

```sh
beepcli auth set
# or, from a password manager:
op read op://Private/Beeper/token | beepcli auth set --stdin
```

Then check everything with `beepcli doctor`:

```text
✓ api        Beeper 4.3.352 at http://localhost:23373
✓ token      found in the system keychain
✓ auth       token accepted (scopes: read, write)
✓ accounts   2/2 connected: WhatsApp, Telegram
✓ realtime   WebSocket events at http://localhost:23373/v1/ws
```

## Command reference

| Command | Description |
| --- | --- |
| `beepcli auth login [--scope read,write] [--no-browser] [--port N]` | Log in through the browser and approve in Beeper Desktop (OAuth + PKCE) |
| `beepcli auth logout` | Revoke the stored token in Beeper Desktop and remove it (exit 1 if revocation fails) |
| `beepcli auth set [--stdin] [--no-verify]` | Store a token created by hand in the system keychain |
| `beepcli auth status` | Show the token source and whether Beeper Desktop accepts it (exit 1 if not) |
| `beepcli auth clear` | Remove the stored token without revoking it |
| `beepcli doctor` | Check API, token, scopes, accounts and real-time support (exit 1 on failure) |
| `beepcli accounts` | List connected messaging accounts |
| `beepcli chats list [-n 25] [--unread] [--inbox primary\|low-priority\|archive] [--type single\|group] [--label L] [--no-muted] [-a ACCOUNT]` | Chats by last activity (most recent first), with the last message when no filter is used |
| `beepcli chats search QUERY [--participants] [-a ACCOUNT] [-n 20]` | Search chats by title (or participant names) |
| `beepcli chats show CHAT` | Chat details and participants |
| `beepcli messages list CHAT [-n 30] [--ids]` | Latest messages of a chat, oldest first, grouped by day |
| `beepcli messages search [QUERY] [-c CHAT] [-a ACCOUNT] [--sender me\|others\|ID] [--after DATE] [--before DATE] [--media image\|video\|link\|file\|any] [--type single\|group] [--low-priority] [-n 20] [--local]` | Search messages across chats (`--local`: in the local index) |
| `beepcli inbox [-n 50] [--inbox primary\|low-priority\|archive] [--no-muted] [-a ACCOUNT]` | Chats with unread messages, most recent first (`primary` = not archived and not low priority, filtered locally) |
| `beepcli search QUERY [--local]` | Top chats, groups and messages at once |
| `beepcli labels` | Chat labels |
| `beepcli api get PATH [-q KEY=VALUE]...` | Raw authenticated `GET` on any API path |
| `beepcli tail [CHAT]... [-a ACCOUNT] [--no-muted] [--raw] [STREAM]` | New messages from all chats (or only these) as they arrive, one line each |
| `beepcli follow CHAT [-n 10] [--ids] [STREAM]` | The last messages of a chat, then new ones as they arrive |
| `beepcli send CHAT [TEXT...] [-f FILE] [-r MESSAGE] [-y]` | Send a message (Markdown), optionally as a reply or with a file; `-` reads the text from stdin |
| `beepcli edit CHAT MESSAGE TEXT... [-y]` | Edit one of my messages |
| `beepcli delete CHAT MESSAGE [--for-me] [-y]` | Delete a message, for everyone by default |
| `beepcli react CHAT MESSAGE REACTION [--remove]` | Add (or remove) a reaction: an emoji or a shortcode |
| `beepcli mark-read CHAT...` / `beepcli mark-unread CHAT...` | Mark chats as read or unread |
| `beepcli archive CHAT...` / `beepcli unarchive CHAT...` | Archive chats, or move them back to the inbox |
| `beepcli archive [--older-than AGE] [--read] [--muted] [--low-priority] [--type single\|group] [--label L] [-a ACCOUNT] [--all] [-n 1000] [--dry-run] [-y]` | Archive in bulk the chats matching all the filters (`unarchive` takes the same options) |
| `beepcli remind CHAT WHEN... [--cancel-on-reply]` / `beepcli remind CHAT --clear` | Set (or replace) a chat reminder, or remove it |
| `beepcli reminders [-n 50] [-a ACCOUNT]` | Chats with a reminder, soonest first |
| `beepcli tui [CHAT] [--inbox primary\|low-priority\|archive] [-a ACCOUNT] [--no-mark-read] [--no-mouse] [--no-images] [--poll]` | Full-screen interface: chat list, live conversation and composer (see below) |
| `beepcli index sync [CHAT]... [-a ACCOUNT] [--depth 100 \| --full] [-j 4]` | Fetch new chats and messages into the local index (see below) |
| `beepcli index watch [CHAT]... [same options] [--poll] [--poll-interval 3]` | Sync, then keep the index up to date with live events until Ctrl-C |
| `beepcli index status` / `beepcli index clear` | Show what the index contains, or delete it |

`STREAM` options: `--incoming` (hide my messages), `--all-events` (also reactions and other updates,
chat changes), `--poll` (HTTP polling instead of the WebSocket), `--poll-interval SECONDS` (default 3),
`-c/--count N` (stop after N items). Edited messages are marked `✎`, other updates `·`. Stop with Ctrl-C.

Arguments:

- `CHAT`: a chat ID (`!…:beeper.com`), a local chat ID (the short number in the `ID` column) or a title.
  Titles are case- and accent-normalisation-insensitive. An exact title wins; when several chats share it,
  read commands use the most recently active one and say so on stderr. Otherwise the search must return a
  single chat, or the candidates are listed.
  Commands that change something require a title that matches a single chat.
- `MESSAGE`: a message ID (shown by `messages list --ids` and `follow --ids`) or `last`: my latest
  message for `edit` and `delete`, the latest message from someone else for `send -r` and `react`.
- `ACCOUNT` (`-a`, repeatable): an account ID or a network name (`whatsapp`, `instagram`…).
- `DATE` and `AGE`: `2026-05-01` (local midnight), RFC 3339, or a duration ago: `30m`, `2h`, `7d`, `4w`, `1y`.
- `WHEN`: a delay (`30m`, `2h`, `3d`, `1w`, optionally after `in`), a time (`18:00`: today, or tomorrow
  once passed), a day (`today`, `tomorrow`, `friday`, `2026-12-24`) optionally followed by a time, or
  RFC 3339. A day alone means 09:00 local time.

### Output formats

Global flags, available on every command:

- `--json`: the full JSON returned by the API (lists are arrays; `messages search` adds a `chat` summary to each message).
- `--template TEMPLATE`: a [minijinja](https://docs.rs/minijinja) template rendered once per item.
  Item fields are top-level variables (also available as `item`). Extra filters: `localtime` (optional
  strftime format) and `ago`.
- `--jq FILTER`: a jq filter (via [jaq](https://github.com/01mf02/jaq)) applied to the whole JSON
  document. Strings are printed raw, other values as JSON. Can be combined with `--json`.

```sh
beepcli inbox --template '{{ title }} ({{ unreadCount }}) {{ lastActivity | ago }}'
beepcli messages search invoice --after 30d --jq '.[] | "\(.chat.title): \(.text)"'
beepcli chats list -n 200 --jq 'group_by(.network) | map({network: .[0].network, chats: length})'
```

Global flags: `--base-url URL`, `--json`, `--template`, `--jq`, `--read-only`.

`tail` and `follow` print one JSON object per line (NDJSON) with `--json`, `--template` and `--jq`;
each message gets an `event` field (`history`, `new`, `edited`, `updated`, `deleted`) and a `chat`
summary. `tail --raw` prints the WebSocket events unchanged.

```sh
beepcli tail --incoming --jq '"\(.chat.title): \(.text)"'
beepcli follow "Family" -n 20
```

### Attachments

Every command that prints messages (`messages`, `search`, `tail`, `follow`, the chat previews of `chats`
and `inbox` in JSON) replaces placeholders such as `[voice note]` with a real link: Beeper Desktop
downloads the file and beepcli prints its local `file://` URL, for example
`Alice: [voice note] file:///…/original.ogg`. In `--json`, `--template` and `--jq`, each attachment's
`srcURL` holds that URL (the original `mxc://` link stays in `id`).

- Downloads go through Beeper Desktop and also work in read-only mode. Files already downloaded are
  answered at once.
- Some files can no longer be downloaded (expired WhatsApp media, Instagram stories and reels): a note on
  stderr says so and their link is left as is.

```sh
beepcli messages list "Alice" --jq '.[].attachments[]?.srcURL'
beepcli tail --incoming --jq '.attachments[]? | select(.isVoiceNote) | .srcURL'
```

### How login works

`beepcli auth login` uses the OAuth 2.0 server built into Beeper Desktop (authorization code with PKCE):

1. beepcli registers itself as a public client and listens on `http://127.0.0.1:PORT/callback` (a random
   free port unless `--port` is given).
2. It opens the authorization page in the browser (`--no-browser` only prints the URL); the page asks
   to continue in Beeper Desktop, where the request is approved or denied.
3. The code sent back to the callback is exchanged for an access token, which is checked and stored in
   the system keychain. The login gives up after 5 minutes.

Beeper does not issue refresh tokens: when a token expires (if it does), run `beepcli auth login` again.
Login and logout work in read-only mode, since they only manage the token. An environment token
(`BEEPCLI_TOKEN`) still takes precedence over the one saved by `login`.

### Safety

- `send`, `edit` and `delete` show what they are about to do and ask `[y/N]` on the terminal (even when
  the text comes from a pipe). Without a terminal (scripts, cron), pass `-y/--yes`.
- Bulk `archive` / `unarchive` (filters instead of chat names) list the selected chats and ask for
  confirmation; `--dry-run` only lists them. Without a chat name, at least one filter or `--all` is
  required. Pinned chats are never archived in bulk, and at most `-n` chats (1000) are changed at once.
- Read-only mode refuses every command that sends or changes something, before any request:
  `--read-only`, `BEEPCLI_READ_ONLY=1` or `read_only = true` in the config file. `--dry-run` still works.
- Beeper recommends personal use only: networks may restrict accounts that send too much.

```sh
beepcli send "Alice" "On my way, **10 min**"
beepcli send 1234 -r last "Sounds good" -y
git log -1 --format=%B | beepcli send 1234 - -y
beepcli send 1234 -f ~/Pictures/photo.jpg "Look!"
beepcli react 1234 last 👍
beepcli archive --read --older-than 6w --dry-run
beepcli archive --read --muted -a instagram
beepcli remind "Alice" tomorrow 18:30 --cancel-on-reply
```

### Real time

The Beeper WebSocket API is experimental: `tail` and `follow` use it when available and otherwise fall
back to polling the HTTP API (also with `--poll`). On disconnection they reconnect with backoff and
recover the messages sent meanwhile (deletions during the gap are not recovered). Status messages go to
stderr. Only `http://` API URLs support the WebSocket (no `wss://`).

### Interactive interface

`beepcli tui` shows the chat list on the left and the open conversation on the right (one pane at a time
below 80 columns), both updated live, with a composer at the bottom. Press `?` for every shortcut.

- Chat list: `j`/`k` or arrows to move, `↵` to open and write, `/` to filter (then `↵` to search all
  chats), `u` unread only, `f` to switch inbox → low priority → archive, `m` read/unread, `a` archive,
  `r` reload, `q` to quit.
- Conversation: `↑` from the composer (or `Tab` from the list) selects messages; `r` replies, `e` edits and `d` deletes
  one of mine, `+` reacts (`1`–`6` for quick reactions). Older messages load when scrolling up.
- Composer: `↵` sends, `Alt+↵` or `Ctrl+J` adds a line, pasted text is never sent by itself,
  `/file PATH` sends a file, `Esc` cancels a reply or an edit.
- The open chat is marked as read while the terminal has the focus (`--no-mark-read` to disable it); with
  `--read-only` nothing is ever sent or marked.
- The mouse scrolls and selects; `--no-mouse` leaves it to the terminal to select text.
- Files: images (and video posters) are previewed in the conversation. `o` (or a click) opens the
  selected message's file with the default app. `--no-images` turns previews off.
- Voice notes show as a waveform with their length (`▶ ▂▅▇▆▃▂▅▇▅▃ 0:12`). `p` (or a click) plays
  one, `p` again pauses and resumes it: `⏸` while it plays, and the waveform fills up in colour as it
  goes. The waveform is computed with `ffmpeg`; without it, a flat line is shown.
- Previews use the terminal's graphics protocol when it has one (Kitty, Ghostty, WezTerm, iTerm2, or
  Sixel), and coloured half-blocks otherwise (Terminal.app).
- Playing audio needs `ffplay` (from ffmpeg) or `mpv`; on macOS, `afplay` plays the formats it knows
  (not the Opus voice notes of WhatsApp or Signal). `BEEPCLI_PLAYER` sets another command, which gets
  the file path as its last argument.

### Local index

`beepcli index sync` copies chats and messages into a SQLite database, so that `messages search --local`
and `search --local` answer in milliseconds, offline, without accents (`ete` finds `été`) and on word
prefixes (`photo` finds `photography`). Several words must all match.

- By default the last 100 messages of each chat are kept (`--depth N`); `--full` fetches the whole history.
- Syncs are incremental: only chats with new activity are fetched again. An interrupted sync (Ctrl-C,
  Beeper closed) keeps what it fetched and resumes on the next run.
- The Beeper API returns 20 messages per request, so the first sync is slow: about 6 minutes for 900
  chats with the default depth. The next ones take a few seconds.
- `beepcli index watch` keeps the index current (new, edited and deleted messages) while it runs.
- The index lives in `$BEEPCLI_DATA_DIR`, else `$XDG_DATA_HOME/beepcli`, else `~/.local/share/beepcli`
  (`%USERPROFILE%\.local\share\beepcli` on Windows), in `index.sqlite`. It contains your messages in clear text: `beepcli index clear` deletes it.
- Messages hidden by Beeper are stored but never searched. Low-priority chats are left out of the
  results unless `--low-priority` is given.

```sh
beepcli index sync
beepcli messages search "concert tickets" --local --after 1y
beepcli messages search --local -c "Alice" --media image --sender others
beepcli index sync "Family" --full
```

## Configuration

| Setting | Flag | Environment | Config file |
| --- | --- | --- | --- |
| API URL | `--base-url` | `BEEPCLI_BASE_URL` | `base_url = "http://localhost:23373"` |
| Read-only mode | `--read-only` | `BEEPCLI_READ_ONLY=1` | `read_only = true` |
| Token | — | `BEEPCLI_TOKEN`, then `BEEPER_ACCESS_TOKEN` | system keychain (`beepcli auth login` / `auth set`) |
| Index directory | — | `BEEPCLI_DATA_DIR` | — (default `~/.local/share/beepcli`) |
| Audio player (TUI) | — | `BEEPCLI_PLAYER` (e.g. `mpv --no-video`) | — (default `ffplay`, `mpv`, `afplay`) |

Precedence: flag > environment > config file > default. Environment tokens override the keychain,
which is handy for scripts and CI.

The config file is `config.toml` in `$BEEPCLI_CONFIG_DIR`, else `$XDG_CONFIG_HOME/beepcli`,
else `~/.config/beepcli` (`%USERPROFILE%\.config\beepcli` on Windows). Tokens are stored per API URL (keychain service `beepcli`): in the macOS
Keychain, the Windows Credential Manager or the Linux kernel keyring. The Linux kernel keyring is
cleared on reboot: log in again, or set `BEEPCLI_TOKEN`.

## Troubleshooting

- **`doctor` says the API is unreachable**: start Beeper Desktop and check that **Settings → Developers →
  Beeper Desktop API** is on.
- **The token is refused or expired**: run `beepcli auth login` again.
- **macOS keeps asking for keychain access**: choose "Always Allow" (this happens again after an update,
  since the binary changes).
- **Linux: logged out after a reboot**: the kernel keyring is cleared on reboot; log in again or set
  `BEEPCLI_TOKEN`.
- **Voice notes do not play, or show a flat line, in the interface**: install ffmpeg (`brew install ffmpeg`, `apt install
  ffmpeg`) or mpv, or set `BEEPCLI_PLAYER`.
- **Image previews look blocky**: the terminal has no graphics protocol; try Kitty, Ghostty, WezTerm or
  iTerm2, or turn them off with `--no-images`.
- **Odd characters in the interface**: use a recent terminal (Windows Terminal on Windows) with a font
  that has emoji.

## Development

```sh
cargo test
cargo clippy --all-targets
cargo fmt
```

Workspace layout:

- `crates/beepcli-core`: async client for the Beeper Desktop API (reqwest + serde), with `oauth.rs`
  (PKCE, client registration, loopback callback).
- `crates/beepcli`: the `beepcli` binary (clap): `commands/`, `output.rs` (json/template/jq),
  `format.rs` (times, tables), `resolve.rs` (chat titles and network names to IDs), `index.rs` (SQLite
  storage and FTS5 search of the local index), `media.rs` (attachment links, downloads, audio
  player), `tui/` (ratatui interface, `gallery.rs` for image previews).

On macOS, each rebuild changes the binary signature, so the keychain may ask again for access
to the `beepcli` item: choose "Always Allow".

CI (`.github/workflows/ci.yml`) checks formatting, clippy and tests on Linux, macOS and Windows, and
builds with Rust 1.90. To release a version:

1. Set the version in the root `Cargo.toml` and add its section to `CHANGELOG.md`.
2. Tag and push: `git tag v0.1.0 && git push origin v0.1.0`.

The release workflow builds the binaries (`.tar.gz` for macOS and Linux, `.zip` for Windows) and
publishes the GitHub release with their checksums and the changelog section as release notes.

## License

MIT

## Made with Claude

beepcli was designed and written with [Claude](https://www.anthropic.com/claude), Anthropic's AI
assistant, in a pair-programming workflow: every change was reviewed and tested before being merged.
