use beepcli_core::models::{AttachmentInput, SendMessage};
use beepcli_core::{Client, Error};
use serde_json::json;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(server: &MockServer) -> Client {
    Client::new(&server.uri(), Some("tok".into())).unwrap()
}

fn message_json(id: &str, text: &str) -> serde_json::Value {
    json!({"id": id, "chatID": "!c:x", "accountID": "a", "senderID": "@me", "timestamp": "2026-01-01T00:00:00Z",
           "sortKey": "1", "text": text, "isSender": true})
}

#[tokio::test]
async fn sends_edits_deletes_and_reacts() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chats/!c:x/messages"))
        .and(header("authorization", "Bearer tok"))
        .and(body_json(
            json!({"text": "hi", "replyToMessageID": "41", "attachment": {"uploadID": "u1"}}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"chatID": "!c:x", "pendingMessageID": "p1"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/v1/chats/!c:x/messages/42"))
        .and(body_json(json!({"text": "fixed"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(message_json("42", "fixed")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/chats/!c:x/messages/42"))
        .and(query_param("forEveryone", "false"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chats/!c:x/messages/42/reactions"))
        .and(body_json(json!({"reactionKey": "👍"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/chats/!c:x/messages/42/reactions/%F0%9F%91%8D"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server);
    let sent = client
        .send_message(
            "!c:x",
            &SendMessage {
                text: Some("hi".into()),
                reply_to_message_id: Some("41".into()),
                attachment: Some(AttachmentInput { upload_id: "u1".into() }),
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.pending_message_id, "p1");
    assert_eq!(
        client
            .edit_message("!c:x", "42", "fixed")
            .await
            .unwrap()
            .text
            .as_deref(),
        Some("fixed")
    );
    client.delete_message("!c:x", "42", false).await.unwrap();
    client.add_reaction("!c:x", "42", "👍").await.unwrap();
    client.remove_reaction("!c:x", "42", "👍").await.unwrap();
}

#[tokio::test]
async fn read_only_client_sends_nothing() {
    let server = MockServer::start().await;
    let client = client(&server).read_only(true);
    let err = client.send_message("!c:x", &SendMessage::default()).await.unwrap_err();
    assert!(matches!(err, Error::ReadOnly { .. }), "{err}");
    assert!(err.to_string().contains("refusing to send a message"));
    assert!(matches!(
        client.upload("a.txt", b"x".to_vec()).await,
        Err(Error::ReadOnly { .. })
    ));
    assert!(matches!(
        client.mark_read("!c:x", None).await,
        Err(Error::ReadOnly { .. })
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn archives_and_sets_reminders() {
    let server = MockServer::start().await;
    for archived in [true, false] {
        Mock::given(method("POST"))
            .and(path("/v1/chats/!c:x/archive"))
            .and(body_json(json!({"archived": archived})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/v1/chats/!c:x/reminders"))
        .and(body_json(
            json!({"reminder": {"remindAt": "2026-12-01T08:00:00.000Z", "dismissOnIncomingMessage": true}}),
        ))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/chats/!c:x/reminders"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server);
    client.archive("!c:x", true).await.unwrap();
    client.archive("!c:x", false).await.unwrap();
    client
        .set_reminder("!c:x", "2026-12-01T08:00:00.000Z", true)
        .await
        .unwrap();
    client.clear_reminder("!c:x").await.unwrap();

    let read_only = client.read_only(true);
    assert!(matches!(
        read_only.archive("!c:x", true).await,
        Err(Error::ReadOnly { .. })
    ));
    assert!(matches!(
        read_only.clear_reminder("!c:x").await,
        Err(Error::ReadOnly { .. })
    ));
}

#[tokio::test]
async fn upload_reports_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/assets/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"error": "file too large"})))
        .mount(&server)
        .await;
    let err = client(&server).upload("big.bin", vec![0; 10]).await.unwrap_err();
    assert_eq!(err.to_string(), "upload failed: file too large");

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/assets/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"uploadID": "u1", "fileName": "a.png"})))
        .mount(&server)
        .await;
    let upload = client(&server).upload("a.png", b"png".to_vec()).await.unwrap();
    assert_eq!(upload.upload_id.as_deref(), Some("u1"));
    let req = &server.received_requests().await.unwrap()[0];
    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("filename=\"a.png\"") && body.contains("png"), "{body}");
}
