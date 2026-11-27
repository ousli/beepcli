use beepcli_core::{ChatSearch, Client, Cursor, Error, MessageSearch};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

async fn mock(server: &MockServer, p: &str, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(p))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn client(server: &MockServer) -> Client {
    Client::new(&server.uri(), Some("tok".into())).unwrap()
}

#[test]
fn reminders_may_be_empty_objects() {
    let chat = |reminder: serde_json::Value| -> beepcli_core::models::Chat {
        serde_json::from_value(serde_json::json!({"id": "!c:x", "accountID": "a", "reminder": reminder})).unwrap()
    };
    assert_eq!(chat(serde_json::json!(null)).remind_at(), None);
    assert_eq!(chat(serde_json::json!({})).remind_at(), None);
    let set = chat(serde_json::json!({"remindAt": "2026-12-01T08:00:00.000Z", "dismissOnIncomingMessage": true}));
    assert_eq!(set.remind_at(), Some("2026-12-01T08:00:00.000Z"));
    assert_eq!(
        serde_json::to_value(chat(serde_json::json!(null))).unwrap()["reminder"],
        serde_json::Value::Null
    );
}

#[tokio::test]
async fn list_chats_parses_preview_and_cursors() {
    let server = MockServer::start().await;
    mock(&server, "/v1/chats", fixture("list_chats.json")).await;

    let page = client(&server)
        .list_chats(&["acc".into()], Some(5), &Cursor::default())
        .await
        .unwrap();

    assert!(page.has_more);
    let chat = &page.items[0];
    assert!(chat.preview.is_some());
    assert!(!chat.title.is_empty());
    let url = &server.received_requests().await.unwrap()[0].url;
    assert_eq!(url.query(), Some("accountIDs=acc&limit=5"));
}

#[tokio::test]
async fn search_chats_sends_filters() {
    let server = MockServer::start().await;
    mock(&server, "/v1/chats/search", fixture("search_chats.json")).await;

    let search = ChatSearch {
        query: Some("kishan".into()),
        unread_only: true,
        inbox: Some("primary".into()),
        account_ids: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    let page = client(&server)
        .search_chats(&search, &Cursor::before("c0"))
        .await
        .unwrap();

    assert!(!page.items.is_empty());
    let url = &server.received_requests().await.unwrap()[0].url;
    assert_eq!(
        url.query(),
        Some("query=kishan&inbox=primary&unreadOnly=true&accountIDs=a&accountIDs=b&cursor=c0&direction=before")
    );
}

#[tokio::test]
async fn chat_id_is_percent_encoded_in_path() {
    let server = MockServer::start().await;
    let chat = fixture("chat.json");
    let id = chat["id"].as_str().unwrap().to_owned();
    Mock::given(method("GET"))
        .and(path(format!("/v1/chats/{id}")))
        .and(query_param("maxParticipantCount", "-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&chat))
        .mount(&server)
        .await;

    let got = client(&server).chat(&id, Some(-1)).await.unwrap();

    assert_eq!(got.id, id);
    assert_eq!(got.short_id(), "5639");
    assert_eq!(got.participants.total, 2);
}

#[tokio::test]
async fn messages_and_message_search() {
    let server = MockServer::start().await;
    mock(
        &server,
        "/v1/chats/!x:beeper.com/messages",
        fixture("list_messages.json"),
    )
    .await;
    mock(&server, "/v1/messages/search", fixture("search_messages.json")).await;
    let c = client(&server);

    let page = c.list_messages("!x:beeper.com", &Cursor::default()).await.unwrap();
    assert_eq!(page.items[0].kind.as_deref(), Some("TEXT"));

    let search = MessageSearch {
        query: Some("oauth".into()),
        media_types: vec!["image".into(), "link".into()],
        limit: Some(20),
        ..Default::default()
    };
    let found = c.search_messages(&search, &Cursor::default()).await.unwrap();
    assert!(!found.page.items.is_empty());
    let first = &found.page.items[0];
    assert!(found.chats.contains_key(&first.chat_id));
    let url = &server.received_requests().await.unwrap()[1].url;
    assert_eq!(
        url.query(),
        Some("query=oauth&mediaTypes=image&mediaTypes=link&limit=20")
    );
}

#[tokio::test]
async fn not_found_is_reported() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/chats/nope"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"message": "Chat not found", "code": "not_found"})),
        )
        .mount(&server)
        .await;

    let err = client(&server).chat("nope", None).await.unwrap_err();
    assert!(matches!(err, Error::NotFound { ref message } if message == "Chat not found"));
}

#[tokio::test]
async fn raw_get_returns_json() {
    let server = MockServer::start().await;
    mock(&server, "/v1/labels", serde_json::json!([{"id": "l1", "name": "Work"}])).await;
    let c = client(&server);

    let raw = c.get_raw("v1/labels/", &[("x".into(), "1".into())]).await.unwrap();
    assert_eq!(raw[0]["name"], "Work");
    let labels = c.labels().await.unwrap();
    assert_eq!(labels[0].name, "Work");
}

#[tokio::test]
async fn paginate_follows_oldest_cursor() {
    use beepcli_core::paginate;
    use wiremock::matchers::query_param_is_missing;

    let server = MockServer::start().await;
    let chat = |id: &str| {
        let mut c = fixture("chat.json");
        c["id"] = id.into();
        c
    };
    let page = |cursor: &str, ids: [&str; 2]| serde_json::json!({"items": [chat(ids[0]), chat(ids[1])], "hasMore": true, "oldestCursor": cursor});
    Mock::given(method("GET"))
        .and(path("/v1/chats"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page("c1", ["a", "b"])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/chats"))
        .and(query_param("cursor", "c1"))
        .and(query_param("direction", "before"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page("c2", ["b", "c"])))
        .expect(1)
        .mount(&server)
        .await;
    let c = client(&server);

    let chats = paginate(3, |cur| {
        let c = c.clone();
        async move { c.list_chats(&[], Some(2), &cur).await }
    })
    .await
    .unwrap();
    let ids: Vec<&str> = chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"], "overlapping pages are deduplicated");

    let first_only = paginate(2, |cur| {
        let c = c.clone();
        async move { c.list_chats(&[], Some(2), &cur).await }
    })
    .await
    .unwrap();
    assert_eq!(first_only.len(), 2);
}
