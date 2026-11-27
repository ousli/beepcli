//! Turns user-friendly arguments (chat titles, network names) into API IDs.

use anyhow::{anyhow, bail};
use beepcli_core::models::{Account, Chat};
use beepcli_core::{ChatSearch, Client, Cursor, Error};

/// Whether `input` looks like a chat ID (`!room:server` or a numeric local chat ID).
pub fn is_chat_id(input: &str) -> bool {
    input.starts_with('!') || (!input.is_empty() && input.bytes().all(|b| b.is_ascii_digit()))
}

/// Finds a chat by ID, local chat ID or title.
///
/// Titles match case-insensitively; a unique exact match wins, otherwise the search must return a single chat.
pub async fn chat(client: &Client, input: &str) -> anyhow::Result<Chat> {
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
    let mut candidates = client.search_chats(&search, &Cursor::default()).await?.items;
    let exact: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.title.to_lowercase() == input.to_lowercase())
        .map(|(i, _)| i)
        .collect();
    match (exact.as_slice(), candidates.len()) {
        ([i], _) => Ok(candidates.swap_remove(*i)),
        ([], 1) => Ok(candidates.swap_remove(0)),
        (_, 0) => bail!("no chat matches `{input}`"),
        _ => {
            let list: Vec<String> = candidates
                .iter()
                .take(10)
                .map(|c| format!("  {}  {} ({})", c.short_id(), c.title, c.network))
                .collect();
            bail!(
                "`{input}` matches several chats; use an ID instead:\n{}",
                list.join("\n")
            )
        }
    }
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
    use wiremock::matchers::{method, path, query_param};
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
            .and(query_param("query", "alice"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": items, "hasMore": false})))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn title_resolution() {
        let server = search_server(json!([chat_json("!1:x", "Alice B"), chat_json("!2:x", "ALICE")])).await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        assert_eq!(chat(&client, "alice").await.unwrap().id, "!2:x");

        let server = search_server(json!([chat_json("!1:x", "Alice B"), chat_json("!3:x", "Alice C")])).await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        let err = chat(&client, "alice").await.unwrap_err().to_string();
        assert!(
            err.contains("matches several chats") && err.contains("!3:x  Alice C (Signal)"),
            "{err}"
        );

        let server = search_server(json!([])).await;
        let client = Client::new(&server.uri(), Some("t".into())).unwrap();
        assert_eq!(
            chat(&client, "alice").await.unwrap_err().to_string(),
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
        assert_eq!(chat(&client, "42").await.unwrap().title, "Bob");
        let err = chat(&client, "43").await.unwrap_err().to_string();
        assert_eq!(err, "chat `43` not found");
    }
}
