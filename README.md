# beepcli

Terminal client for [Beeper Desktop](https://www.beeper.com/), built on the local
[Beeper Desktop API](https://developers.beeper.com/desktop-api). Goal: real-time messages
in the terminal (CLI + interactive TUI), fast local search and scriptable output.

> **Status: early development.** Setup and read-only commands work; real-time, write and TUI are next.

## Roadmap

- [x] Setup: token in the system keychain, `doctor`
- [x] Read: accounts, chats, messages, unread inbox, search, `--json` / `--template` / `--jq`
- [ ] Real-time: `tail` / `follow` over the Beeper WebSocket
- [ ] Write: send, reply, react, edit, `--read-only` safety
- [ ] Desktop control: focus, pre-filled drafts, reminders, bulk archive
- [ ] Interactive TUI with live inbox and conversation
- [ ] Local SQLite index for fast search
- [ ] OAuth browser login (PKCE)

## Requirements

- Beeper Desktop running on the same machine, with **Settings → Developers → Beeper Desktop API** enabled
  (it listens on `http://localhost:23373`).
- Rust 1.85+ to build from source.

## Install (from source)

```sh
cargo install --path crates/beepcli
```

## Setup

1. In Beeper Desktop: **Settings → Developers → Approved connections → "+"** and create a token.
2. Store it in the system keychain (input is hidden):

   ```sh
   beepcli auth set
   # or, from a password manager:
   op read op://Private/Beeper/token | beepcli auth set --stdin
   ```

   The token is checked against Beeper Desktop before being saved (`--no-verify` to skip).
3. Check everything:

   ```sh
   beepcli doctor
   ```

   ```text
   ✓ api        Beeper 4.3.352 at http://localhost:23373
   ✓ token      found in the system keychain
   ✓ auth       token accepted (scopes: read, write)
   ✓ accounts   2/2 connected: WhatsApp, Telegram
   ✓ realtime   WebSocket events at http://localhost:23373/v1/ws
   ```

## Commands

| Command | Description |
| --- | --- |
| `beepcli auth set [--stdin] [--no-verify]` | Store the access token in the system keychain |
| `beepcli auth status` | Show the token source and whether Beeper Desktop accepts it (exit 1 if not) |
| `beepcli auth clear` | Remove the stored token |
| `beepcli doctor` | Check API, token, scopes, accounts and real-time support (exit 1 on failure) |
| `beepcli accounts` | List connected messaging accounts |
| `beepcli chats list [-n 25] [--unread] [--inbox primary\|low-priority\|archive] [--type single\|group] [--label L] [--no-muted] [-a ACCOUNT]` | Chats by last activity (most recent first), with the last message when no filter is used |
| `beepcli chats search QUERY [--participants] [-a ACCOUNT] [-n 20]` | Search chats by title (or participant names) |
| `beepcli chats show CHAT` | Chat details and participants |
| `beepcli messages list CHAT [-n 30] [--ids]` | Latest messages of a chat, oldest first, grouped by day |
| `beepcli messages search [QUERY] [-c CHAT] [-a ACCOUNT] [--sender me\|others\|ID] [--after DATE] [--before DATE] [--media image\|video\|link\|file\|any] [--type single\|group] [--low-priority] [-n 20]` | Search messages across chats |
| `beepcli inbox [-n 50] [--inbox primary\|low-priority\|archive] [--no-muted] [-a ACCOUNT]` | Chats with unread messages, most recent first (`primary` = not archived and not low priority, filtered locally) |
| `beepcli search QUERY` | Top chats, groups and messages at once |
| `beepcli labels` | Chat labels |
| `beepcli api get PATH [-q KEY=VALUE]...` | Raw authenticated `GET` on any API path |

Arguments:

- `CHAT`: a chat ID (`!…:beeper.com`), a local chat ID (the short number in the `ID` column) or a title.
  Titles are case- and accent-normalisation-insensitive. An exact title wins; when several chats share it,
  read commands use the most recently active one and say so on stderr. Otherwise the search must return a
  single chat, or the candidates are listed.
- `ACCOUNT` (`-a`, repeatable): an account ID or a network name (`whatsapp`, `instagram`…).
- `DATE`: `2026-05-01` (local midnight), RFC 3339, or a duration ago: `30m`, `2h`, `7d`, `4w`.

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

Global flags: `--base-url URL`, `--json`, `--template`, `--jq`.

## Configuration

| Setting | Flag | Environment | Config file |
| --- | --- | --- | --- |
| API URL | `--base-url` | `BEEPCLI_BASE_URL` | `base_url = "http://localhost:23373"` |
| Token | — | `BEEPCLI_TOKEN`, then `BEEPER_ACCESS_TOKEN` | system keychain (`beepcli auth set`) |

Precedence: flag > environment > config file > default. Environment tokens override the keychain,
which is handy for scripts and CI.

The config file is `config.toml` in `$BEEPCLI_CONFIG_DIR`, else `$XDG_CONFIG_HOME/beepcli`,
else `~/.config/beepcli`. Tokens are stored per API URL (keychain service `beepcli`).

## Development

```sh
cargo test
cargo clippy --all-targets
cargo fmt
```

Workspace layout:

- `crates/beepcli-core`: async client for the Beeper Desktop API (reqwest + serde).
- `crates/beepcli`: the `beepcli` binary (clap): `commands/`, `output.rs` (json/template/jq),
  `format.rs` (times, tables), `resolve.rs` (chat titles and network names to IDs).

On macOS, each rebuild changes the binary signature, so the keychain may ask again for access
to the `beepcli` item: choose "Always Allow".

## License

MIT
