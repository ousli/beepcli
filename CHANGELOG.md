# Changelog

All notable changes to beepcli are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## 0.1.0

First release.

### Added

- Login through the browser with OAuth and PKCE, approved in Beeper Desktop (`auth login`,
  `auth logout`), or with a token created by hand (`auth set`). Tokens are kept in the system keychain.
- `doctor` checks the API, the token, its scopes, the accounts and real-time support.
- Read commands: `accounts`, `chats list/search/show`, `messages list/search`, `inbox`, `search`,
  `labels` and `api get`, with `--json`, `--template` (minijinja) and `--jq` output.
- Real-time messages with `tail` and `follow`, over the Beeper WebSocket with a polling fallback,
  reconnection and catch-up.
- Write commands: `send` (text, replies, files), `edit`, `delete`, `react`, `mark-read` and
  `mark-unread`, with confirmation prompts and a read-only mode.
- `archive` / `unarchive` by name or in bulk with filters and `--dry-run`; `remind` and `reminders`.
- Interactive interface (`tui`) with a live chat list, conversation and composer.
- Local SQLite index (`index sync/watch/status/clear`) for fast, offline, accent-insensitive search
  with `--local`.
- Prebuilt binaries for macOS (Apple silicon, Intel), Linux (x86_64, arm64) and Windows (x86_64),
  and a Homebrew formula.
