# beepcli

Terminal client for [Beeper Desktop](https://www.beeper.com/), built on the local
[Beeper Desktop API](https://developers.beeper.com/desktop-api). Goal: real-time messages
in the terminal (CLI + interactive TUI), fast local search and scriptable output.

> **Status: early development.** Only setup commands (`auth`, `doctor`) exist for now.

## Roadmap

- [x] Setup: token in the system keychain, `doctor`
- [ ] Read: accounts, chats, messages, unread inbox, search, `--json` / `--template` / `--jq`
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

Global flags: `--base-url URL`, `--json`.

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
- `crates/beepcli`: the `beepcli` binary (clap).

On macOS, each rebuild changes the binary signature, so the keychain may ask again for access
to the `beepcli` item: choose "Always Allow".

## License

MIT
