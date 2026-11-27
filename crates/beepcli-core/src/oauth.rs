//! OAuth 2.0 authorization code flow with PKCE, as served by Beeper Desktop.
//!
//! Beeper Desktop is its own authorization server: it publishes RFC 8414 metadata, registers public
//! clients dynamically (RFC 7591), asks the user to approve the request in the app, then redirects
//! the browser to a loopback URL with the authorization code (RFC 8252).

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::client::{Client, Query};
use crate::error::{Error, Result};

/// Endpoints of the authorization server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMetadata {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    #[serde(default)]
    pub revocation_endpoint: Option<String>,
}

/// `POST /oauth/register` body (RFC 7591).
#[derive(Debug, Clone, Serialize)]
pub struct ClientRegistration {
    pub client_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_uri: Option<String>,
    pub redirect_uris: Vec<String>,
    pub scope: String,
    pub grant_types: Vec<String>,
    pub response_types: Vec<String>,
    pub token_endpoint_auth_method: String,
}

impl ClientRegistration {
    /// A public client using the authorization code grant.
    pub fn public(name: &str, client_uri: Option<&str>, redirect_uri: &str, scope: &str) -> Self {
        Self {
            client_name: name.to_owned(),
            client_uri: client_uri.filter(|u| !u.is_empty()).map(str::to_owned),
            redirect_uris: vec![redirect_uri.to_owned()],
            scope: scope.to_owned(),
            grant_types: vec!["authorization_code".into()],
            response_types: vec!["code".into()],
            token_endpoint_auth_method: "none".into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegisteredClient {
    pub client_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub expires_in: Option<u64>,
}

/// PKCE verifier and its S256 challenge (RFC 7636).
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Result<Self> {
        Ok(Self::from_verifier(random_string(32)?))
    }

    fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self { verifier, challenge }
    }
}

/// `bytes` random bytes, base64url-encoded (unreserved characters only).
pub fn random_string(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| Error::Authorization(format!("no random source: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

/// Parameters of the authorization request opened in the browser.
#[derive(Debug, Clone)]
pub struct AuthorizationRequest<'a> {
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub scope: &'a str,
    pub state: &'a str,
    pub code_challenge: &'a str,
}

impl ServerMetadata {
    /// The URL to open in the browser.
    pub fn authorization_url(&self, req: &AuthorizationRequest<'_>) -> Result<Url> {
        let mut url = Url::parse(&self.authorization_endpoint)
            .map_err(|_| Error::Authorization(format!("invalid endpoint {}", self.authorization_endpoint)))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", req.client_id)
            .append_pair("redirect_uri", req.redirect_uri)
            .append_pair("scope", req.scope)
            .append_pair("state", req.state)
            .append_pair("code_challenge", req.code_challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(url)
    }
}

impl Client {
    /// RFC 8414 metadata, or the default Beeper Desktop endpoints when the server does not publish it.
    ///
    /// Endpoints are always rebased on the configured base URL: the server advertises the address it
    /// listens on, which may differ from the one used to reach it, and tokens must never be sent to
    /// another host.
    pub async fn oauth_metadata(&self) -> Result<ServerMetadata> {
        let advertised = match self
            .get::<ServerMetadata>(&[".well-known", "oauth-authorization-server"], Query::new(), false)
            .await
        {
            Ok(meta) => meta,
            Err(Error::NotFound { .. }) => ServerMetadata {
                authorization_endpoint: "/oauth/authorize".into(),
                token_endpoint: "/oauth/token".into(),
                registration_endpoint: Some("/oauth/register".into()),
                revocation_endpoint: Some("/oauth/revoke".into()),
            },
            Err(e) => return Err(e),
        };
        Ok(ServerMetadata {
            authorization_endpoint: self.rebase(&advertised.authorization_endpoint)?,
            token_endpoint: self.rebase(&advertised.token_endpoint)?,
            registration_endpoint: advertised.registration_endpoint.map(|e| self.rebase(&e)).transpose()?,
            revocation_endpoint: advertised.revocation_endpoint.map(|e| self.rebase(&e)).transpose()?,
        })
    }

    /// Keeps the path (and query) of `endpoint`, on the scheme, host and port of the base URL.
    fn rebase(&self, endpoint: &str) -> Result<String> {
        let base = Url::parse(self.base_url()).map_err(|_| Error::InvalidBaseUrl(self.base_url().to_owned()))?;
        let mut url = base
            .join(endpoint)
            .map_err(|_| Error::Authorization(format!("invalid endpoint {endpoint}")))?;
        if url.origin() != base.origin() {
            let path = url.path().to_owned();
            let query = url.query().map(str::to_owned);
            url = base.clone();
            url.set_path(&path);
            url.set_query(query.as_deref());
        }
        Ok(url.into())
    }

    /// Dynamic client registration (RFC 7591).
    pub async fn register_oauth_client(
        &self,
        meta: &ServerMetadata,
        registration: &ClientRegistration,
    ) -> Result<RegisteredClient> {
        let endpoint = meta
            .registration_endpoint
            .as_deref()
            .ok_or_else(|| Error::Authorization("the server does not support client registration".into()))?;
        let req = self.http().post(endpoint).json(registration);
        self.oauth_request(req, "/oauth/register").await
    }

    /// Exchanges an authorization code for an access token.
    pub async fn exchange_code(
        &self,
        meta: &ServerMetadata,
        client_id: &str,
        redirect_uri: &str,
        code: &str,
        verifier: &str,
    ) -> Result<TokenResponse> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", verifier),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
        ];
        let req = self.http().post(&meta.token_endpoint).form(&form);
        self.oauth_request(req, "/oauth/token").await
    }

    /// Revokes an access token (RFC 7009). Revoking an unknown token succeeds.
    pub async fn revoke_token(&self, meta: &ServerMetadata, token: &str) -> Result<()> {
        let endpoint = meta
            .revocation_endpoint
            .as_deref()
            .ok_or_else(|| Error::Authorization("the server does not support token revocation".into()))?;
        let form = [("token", token), ("token_type_hint", "access_token")];
        let req = self.http().post(endpoint).form(&form);
        let _: serde_json::Value = self.oauth_request(req, "/oauth/revoke").await?;
        Ok(())
    }
}

/// HTTP listener on `127.0.0.1` that receives the browser redirect with the authorization code.
pub struct Loopback {
    listener: TcpListener,
    redirect_uri: String,
}

const CALLBACK_PATH: &str = "/callback";

impl Loopback {
    /// Listens on `port` (0 = any free port).
    pub async fn bind(port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}{CALLBACK_PATH}"),
        })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the redirect carrying `state` and returns the authorization code. Requests for other
    /// paths or with another state are answered with an error and ignored.
    pub async fn wait_for_code(&self, state: &str) -> Result<String> {
        loop {
            let Ok((mut stream, _)) = self.listener.accept().await else {
                continue;
            };
            let Ok(Ok(target)) = tokio::time::timeout(Duration::from_secs(5), read_request_target(&mut stream)).await
            else {
                continue;
            };
            match parse_callback(&target, state) {
                Callback::Ignored(status) => {
                    respond(&mut stream, status, "Unexpected request.").await;
                }
                Callback::Denied(error) => {
                    respond(&mut stream, "200 OK", "Authorization denied. You can close this tab.").await;
                    return Err(Error::Authorization(error));
                }
                Callback::Code(code) => {
                    respond(
                        &mut stream,
                        "200 OK",
                        "beepcli is connected to Beeper Desktop. You can close this tab.",
                    )
                    .await;
                    return Ok(code);
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Callback {
    Ignored(&'static str),
    Denied(String),
    Code(String),
}

fn parse_callback(target: &str, state: &str) -> Callback {
    let Ok(url) = Url::parse(&format!("http://localhost{target}")) else {
        return Callback::Ignored("400 Bad Request");
    };
    if url.path() != CALLBACK_PATH {
        return Callback::Ignored("404 Not Found");
    }
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    if param("state").as_deref() != Some(state) {
        return Callback::Ignored("400 Bad Request");
    }
    if let Some(error) = param("error") {
        let message = match param("error_description") {
            Some(description) => format!("{error}: {description}"),
            None if error == "access_denied" => "the request was denied in Beeper Desktop".into(),
            None => error,
        };
        return Callback::Denied(message);
    }
    match param("code").filter(|c| !c.is_empty()) {
        Some(code) => Callback::Code(code),
        None => Callback::Ignored("400 Bad Request"),
    }
}

/// Reads the request head and returns the target of a `GET` (`/callback?code=…`).
async fn read_request_target(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf);
    let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
    match (parts.next(), parts.next()) {
        (Some("GET"), Some(target)) => Ok(target.to_owned()),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a GET request",
        )),
    }
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>beepcli</title></head>\
         <body style=\"font-family: system-ui, sans-serif; display: grid; place-items: center; height: 90vh\">\
         <p>{message}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc_7636_example() {
        let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(pkce.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let random = Pkce::new().unwrap();
        assert_eq!(random.verifier.len(), 43);
        assert_ne!(random.verifier, Pkce::new().unwrap().verifier);
    }

    #[test]
    fn callback_requires_the_right_path_and_state() {
        assert_eq!(
            parse_callback("/callback?code=abc&state=s1", "s1"),
            Callback::Code("abc".into())
        );
        assert_eq!(
            parse_callback("/callback?code=abc&state=s2", "s1"),
            Callback::Ignored("400 Bad Request")
        );
        assert_eq!(
            parse_callback("/callback?code=abc", "s1"),
            Callback::Ignored("400 Bad Request")
        );
        assert_eq!(parse_callback("/favicon.ico", "s1"), Callback::Ignored("404 Not Found"));
        assert_eq!(
            parse_callback("/callback?error=access_denied&state=s1", "s1"),
            Callback::Denied("the request was denied in Beeper Desktop".into())
        );
    }

    #[test]
    fn authorization_url_has_pkce_parameters() {
        let meta = ServerMetadata {
            authorization_endpoint: "http://localhost:23373/oauth/authorize".into(),
            token_endpoint: "http://localhost:23373/oauth/token".into(),
            registration_endpoint: None,
            revocation_endpoint: None,
        };
        let url = meta
            .authorization_url(&AuthorizationRequest {
                client_id: "c1",
                redirect_uri: "http://127.0.0.1:5000/callback",
                scope: "read write",
                state: "st",
                code_challenge: "ch",
            })
            .unwrap();
        assert_eq!(
            url.as_str(),
            "http://localhost:23373/oauth/authorize?response_type=code&client_id=c1\
             &redirect_uri=http%3A%2F%2F127.0.0.1%3A5000%2Fcallback&scope=read+write&state=st\
             &code_challenge=ch&code_challenge_method=S256"
        );
    }

    #[tokio::test]
    async fn loopback_returns_the_code_and_ignores_other_requests() {
        let loopback = Loopback::bind(0).await.unwrap();
        let uri = loopback.redirect_uri().to_owned();
        let browser = tokio::spawn(async move {
            let http = reqwest::Client::new();
            let stray = http.get(format!("{uri}?code=evil&state=wrong")).send().await.unwrap();
            assert_eq!(stray.status(), 400);
            let ok = http.get(format!("{uri}?code=abc&state=s1")).send().await.unwrap();
            assert_eq!(ok.status(), 200);
            assert!(ok.text().await.unwrap().contains("close this tab"));
        });
        assert_eq!(loopback.wait_for_code("s1").await.unwrap(), "abc");
        browser.await.unwrap();
    }
}
