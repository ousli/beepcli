use beepcli_core::{Client, Error};
use serde_json::json;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(server: &MockServer) -> Client {
    // Downloading is not a write: it works in read-only mode.
    Client::new(&server.uri(), Some("tok".into())).unwrap().read_only(true)
}

#[tokio::test]
async fn download_returns_the_local_url_or_the_cause_of_the_failure() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/assets/download"))
        .and(body_json(json!({"url": "mxc://x/ok"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"srcURL": "file:///m/ok.jpg"})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/assets/download"))
        .and(body_json(json!({"url": "mxc://x/gone"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": "Failed to download asset: Transfer failed for mxc://x/gone: downloadFileWithParams failed: Media is no longer available"
        })))
        .mount(&server)
        .await;
    let client = client(&server);
    assert_eq!(client.download_asset("mxc://x/ok").await.unwrap(), "file:///m/ok.jpg");
    match client.download_asset("mxc://x/gone").await {
        Err(Error::Download(cause)) => assert_eq!(cause, "Media is no longer available"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn asset_streams_the_file_up_to_a_limit() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/assets/serve"))
        .and(query_param("url", "mxc://x/a"))
        .and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![7u8; 1000]))
        .mount(&server)
        .await;
    let client = client(&server);
    assert_eq!(client.asset("mxc://x/a", 1000).await.unwrap().len(), 1000);
    assert!(matches!(client.asset("mxc://x/a", 999).await, Err(Error::Download(_))));
    assert!(matches!(
        client.asset("mxc://x/b", 1000).await,
        Err(Error::NotFound { .. })
    ));
}
