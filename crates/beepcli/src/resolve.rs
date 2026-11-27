//! Turns user-friendly arguments (chat titles, network names) into API IDs.

use anyhow::{anyhow, bail};
use beepcli_core::models::{Account, Chat, Message};
use beepcli_core::{ChatSearch, Client, Cursor, Error};

/// Whether `input` looks like a chat ID (`!room:server` or a numeric local chat ID).
pub fn is_chat_id(input: &str) -> bool {
    input.starts_with('!') || (!input.is_empty() && input.bytes().all(|b| b.is_ascii_digit()))
}

/// How to handle several chats with exactly the requested title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDuplicate {
    /// Use the most recently active one (fine for reading), with a note on stderr.
    MostRecent,
    /// Fail and list them (for commands that change something).
    Fail,
}

/// Finds a chat by ID, local chat ID or title.
///
/// Titles match case-insensitively. An exact title match wins (see [`OnDuplicate`] when there are
/// several); otherwise the search must return a single chat.
pub async fn chat(client: &Client, input: &str, on_duplicate: OnDuplicate) -> anyhow::Result<Chat> {
    let input = input.trim();
    if is_chat_id(input) {
        return client.chat(input, None).await.map_err(|e| match e {
            Error::NotFound { .. } => anyhow!("chat `{input}` not found"),
            other => other.into(),
        });
    }

    let search = ChatSearch {
        query: Some(input.to_owned()),
        limit: Some(25),
        ..Default::default()
    };
    let candidates = client.search_chats(&search, &Cursor::default()).await?.items;
    let wanted = fold(input);
    let (mut exact, others): (Vec<Chat>, Vec<Chat>) = candidates.into_iter().partition(|c| fold(&c.title) == wanted);
    crate::commands::chats::sort_recent(&mut exact);

    match (exact.len(), others.len()) {
        (1, _) => Ok(exact.remove(0)),
        (0, 1) => Ok(others.into_iter().next().expect("one chat")),
        (0, 0) => bail!("no chat matches `{input}`"),
        (n, _) if n > 1 && on_duplicate == OnDuplicate::MostRecent => {
            let chat = exact.remove(0);
            eprintln!(
                "note: {} chats are named `{}`; using the most recent ({}, {}). Pass an ID to choose another.",
                n,
                chat.title,
                chat.short_id(),
                chat.network
            );
            Ok(chat)
        }
        _ => {
            let list = if exact.is_empty() { &others } else { &exact };
            let lines: Vec<String> = list
                .iter()
                .take(10)
                .map(|c| {
                    let when = crate::format::short_time_str(c.last_activity.as_deref());
                    format!("  {}  {} ({}) {when}", c.short_id(), c.title, c.network)
                        .trim_end()
                        .to_owned()
                })
                .collect();
            bail!(
                "`{input}` matches several chats; use an ID instead:\n{}",
                lines.join("\n")
            )
        }
    }
}

/// What `last` means when a message is given as `last` instead of an ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Last {
    /// My latest message (to edit or delete it).
    Mine,
    /// The latest message from someone else (to reply or react to it).
    Theirs,
}

/// Finds a message of `chat` by ID (also pending or Matrix event IDs) or `last` (see [`Last`]).
pub async fn message(client: &Client, chat: &Chat, input: &str, last: Last) -> anyhow::Result<Message> {
    let input = input.trim();
    if !input.eq_ignore_ascii_case("last") {
        return client.message(&chat.id, input).await.map_err(|e| match e {
            Error::NotFound { .. } => anyhow!("message `{input}` not found in {}", chat.title),
            other => other.into(),
        });
    }
    let mut messages = client.list_messages(&chat.id, &Cursor::default()).await?.items;
    crate::commands::messages::sort_chronologically(&mut messages);
    let whose = match last {
        Last::Mine => "of mine",
        Last::Theirs => "from someone else",
    };
    messages
        .into_iter()
        .rev()
        .find(|m| is_content(m) && m.is_from_me() == (last == Last::Mine))
        .ok_or_else(|| anyhow!("no recent message {whose} in {}; pass a message ID", chat.title))
}

/// Real messages, as opposed to reactions, deleted messages and chat events.
fn is_content(m: &Message) -> bool {
    m.is_deleted != Some(true) && m.is_hidden != Some(true) && !matches!(m.kind.as_deref(), Some("REACTION" | "NOTICE"))
}

/// Case- and normalisation-insensitive form of a title (macOS and some networks use NFD).
pub(crate) fn fold(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfc().collect::<String>().to_lowercase()
}

/// Resolves `--account` values (account IDs or network names, case-insensitive) to account IDs.
pub fn account_ids(accounts: &[Account], inputs: &[String]) -> anyhow::Result<Vec<String>> {
    let mut ids = Vec::new();
    for input in inputs {
        let matched: Vec<&Account> = accounts
            .iter()
            .filter(|a| a.account_id == *input || a.network_name().eq_ignore_ascii_case(input))
            .collect();
        if matched.is_empty() {
            let known: Vec<String> = accounts
                .iter()
                .map(|a| format!("{} ({})", a.network_name(), a.account_id))
                .collect();
            bail!("unknown account `{input}`; available: {}", known.join(", "));
        }
        for a in matched {
            if !ids.contains(&a.account_id) {
                ids.push(a.account_id.clone());
            }
        }
    }
    Ok(ids)
}

/// Fetches accounts only when `--account` was given.
pub async fn account_filter(client: &Client, inputs: &[String]) -> anyhow::Result<Vec<String>> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    account_ids(&client.accounts().await?, inputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn chat_json(id: &str, title: &str) -> serde_json::Value {
        json!({"id": id, "accountID": "a", "network": "Signal", "title": title, "type": "single",
               "participants": {"items": [], "hasMore": false, "total": 0}, "unreadCount": 0})
    }

    fn accounts() -> Vec<Account> {
        serde_json::from_value(json!([
            {"accountID": "ig1", "bridge": {"id": "instagram", "type": "cloud", "provider": "cloud"},
             "network": "Instagram", "user": {"id": "u1"}, "status": "connected"},
            {"accountID": "ig2", "bridge": {"id": "instagram", "type": "cloud", "provider": "cloud"},
             "network": "Instagram", "user": {"id": "u2"}, "status": "connected"},
            {"accountID": "discordgo", "bridge": {"id": "discord", "type": "cloud", "provider": "cloud"},
             "network": "Discord", "user": {"id": "u3"}, "status": "connected"}
        ]))
        .unwrap()
    }

    #[test]
    fn chat_ids_are_detected() {
        assert!(is_chat_id("!abc:beeper.com"));
        assert!(is_chat_id("5639"));
        assert!(!is_chat_id("Alice"));
        assert!(!is_chat_id(""));
    }

    #[test]
    fn accounts_match_ids_and_networks() {
        let accounts = accounts();
        assert_eq!(account_ids(&accounts, &["instagram".into()]).unwrap(), ["ig1", "ig2"]);
        assert_eq!(
            account_ids(&accounts, &["discordgo".into(), "Discord".into()]).unwrap(),
            ["discordgo"]
        );
        let err = account_ids(&accounts, &["telegram".into()]).unwrap_err().to_string();
        assert!(err.contains("unknown account `telegram`") && err.contains("Discord (discordgo)"));
    }

    async fn search_server(items: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/chats/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": items, "hasMore": false})))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn title_resolution() {
        use OnDuplicate::{Fail, MostRecent};

        let server = search_server(json!([chat_json("!1:x", "Alice B"), chat_json("!2:x", "ALICE")])).await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        assert_eq!(chat(&client, "alice", Fail).await.unwrap().id, "!2:x");

        let server = search_server(json!([chat_json("!1:x", "Alice B"), chat_json("!3:x", "Alice C")])).await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        let err = chat(&client, "alice", MostRecent).await.unwrap_err().to_string();
        assert!(
            err.contains("matches several chats") && err.contains("!3:x  Alice C (Signal)"),
            "{err}"
        );

        let mut old = chat_json("!4:x", "Alice");
        old["lastActivity"] = "2026-01-01T00:00:00.000Z".into();
        let mut recent = chat_json("!5:x", "alice");
        recent["lastActivity"] = "2026-03-01T00:00:00.000Z".into();
        let server = search_server(json!([old, chat_json("!6:x", "Alice B"), recent])).await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        assert_eq!(chat(&client, "alice", MostRecent).await.unwrap().id, "!5:x");
        let err = chat(&client, "alice", Fail).await.unwrap_err().to_string();
        assert!(
            err.contains("!5:x  alice") && !err.contains("Alice B"),
            "only exact matches are listed: {err}"
        );

        let server = search_server(json!([
            chat_json("!7:x", "He\u{301}loi\u{308}se"),
            chat_json("!8:x", "Elise")
        ]))
        .await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        assert_eq!(chat(&client, "H\u{e9}lo\u{ef}se", Fail).await.unwrap().id, "!7:x");

        let server = search_server(json!([])).await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        assert_eq!(
            chat(&client, "alice", Fail).await.unwrap_err().to_string(),
            "no chat matches `alice`"
        );
    }

    #[tokio::test]
    async fn ids_are_fetched_directly() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/chats/42"))
            .respond_with(ResponseTemplate::new(200).set_body_json(chat_json("!42:x", "Bob")))
            .mount(&server)
            .await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        assert_eq!(chat(&client, "42", OnDuplicate::Fail).await.unwrap().title, "Bob");
        let err = chat(&client, "43", OnDuplicate::Fail).await.unwrap_err().to_string();
        assert_eq!(err, "chat `43` not found");
    }
}
