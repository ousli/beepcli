use beepcli_core::{Client, Error};
use serde_json::json;
use wiremock::matchers::{header, header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn info_body() -> serde_json::Value {
    json!({
        "app": {"name": "Beeper", "version": "4.3.352", "bundle_id": "com.automattic.beeper.desktop"},
        "platform": {"os": "darwin", "arch": "arm64", "release": "v24.22.1"},
        "server": {"status": "running", "base_url": "http://localhost:23373", "port": 23373,
                   "hostname": "127.0.0.1", "remote_access": false, "mcp_enabled": true},
        "endpoints": {"spec": "http://localhost:23373/v1/spec", "ws_events": "http://localhost:23373/v1/ws"}
    })
}

#[tokio::test]
async fn info_is_fetched_without_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(info_body()))
        .expect(1)
        .mount(&server)
        .await;

    let info = Client::new(&server.uri(), None).unwrap().info().await.unwrap();

    assert_eq!(info.app.version, "4.3.352");
    assert_eq!(
        info.endpoints.ws_events.as_deref(),
        Some("http://localhost:23373/v1/ws")
    );
    let requests = server.received_requests().await.unwrap();
    assert!(requests[0].headers.get("authorization").is_none());
}

#[tokio::test]
async fn accounts_send_bearer_token_and_keep_unknown_fields() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/accounts"))
        .and(header("authorization", "Bearer secret"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "accountID": "whatsapp",
            "bridge": {"id": "whatsapp", "type": "whatsapp", "provider": "local"},
            "network": "WhatsApp",
            "user": {"id": "@me:beeper.com", "fullName": "Me", "isSelf": true},
            "status": "connected",
            "futureField": 42
        }])))
        .mount(&server)
        .await;

    let accounts = Client::new(&server.uri(), Some("secret".into()))
        .unwrap()
        .accounts()
        .await
        .unwrap();

    assert_eq!(accounts.len(), 1);
    assert!(accounts[0].is_connected());
    assert_eq!(accounts[0].user.full_name.as_deref(), Some("Me"));
    let round_trip = serde_json::to_value(&accounts[0]).unwrap();
    assert_eq!(round_trip["futureField"], 42);
    assert_eq!(round_trip["accountID"], "whatsapp");
}

#[tokio::test]
async fn unauthorized_maps_to_dedicated_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/oauth/userinfo"))
        .and(header_exists("authorization"))
        .respond_with(
            ResponseTemplate::new(401).set_body_json(json!({"message": "Invalid token", "code": "unauthorized"})),
        )
        .mount(&server)
        .await;

    let err = Client::new(&server.uri(), Some("bad".into()))
        .unwrap()
        .token_info()
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Unauthorized { ref message } if message == "Invalid token"));
}

#[tokio::test]
async fn other_api_errors_keep_status_and_code() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/accounts"))
        .respond_with(
            ResponseTemplate::new(403).set_body_json(json!({"message": "Missing scope", "code": "forbidden"})),
        )
        .mount(&server)
        .await;

    let err = Client::new(&server.uri(), Some("t".into()))
        .unwrap()
        .accounts()
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Api { status: 403, ref code, .. } if code == "forbidden"));
}

#[tokio::test]
async fn missing_token_fails_before_any_request() {
    let server = MockServer::start().await;

    let err = Client::new(&server.uri(), None).unwrap().accounts().await.unwrap_err();

    assert!(matches!(err, Error::MissingToken));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn closed_port_is_reported_as_unreachable() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let err = Client::new(&format!("http://127.0.0.1:{port}"), None)
        .unwrap()
        .info()
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Unreachable { .. }), "{err:?}");
}
