use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::{Error, ErrorBody, Result};
use crate::models::{Account, Info, TokenInfo};

pub const DEFAULT_BASE_URL: &str = "http://localhost:23373";

/// Client for a Beeper Desktop (or Beeper Server) instance.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base_url: Url,
    token: Option<String>,
}

impl Client {
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self> {
        let base_url = normalize_base_url(base_url)?;
        let http = reqwest::Client::builder()
            .user_agent(concat!("beepcli/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(Error::Http)?;
        Ok(Self {
            http,
            base_url,
            token: token.filter(|t| !t.is_empty()),
        })
    }

    /// Returns a copy of this client that authenticates with `token`.
    pub fn with_token(&self, token: Option<String>) -> Self {
        Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            token: token.filter(|t| !t.is_empty()),
        }
    }

    /// Base URL without trailing slash, e.g. `http://localhost:23373`.
    pub fn base_url(&self) -> &str {
        self.base_url.as_str().trim_end_matches('/')
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// `GET /v1/info`. Does not require a token.
    pub async fn info(&self) -> Result<Info> {
        self.get("v1/info", false).await
    }

    /// `GET /oauth/userinfo`: validates the token and returns its scopes.
    pub async fn token_info(&self) -> Result<TokenInfo> {
        self.get("oauth/userinfo", true).await
    }

    /// `GET /v1/accounts`.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        self.get("v1/accounts", true).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, auth: bool) -> Result<T> {
        self.request(Method::GET, path, auth).await
    }

    async fn request<T: DeserializeOwned>(&self, method: Method, path: &str, auth: bool) -> Result<T> {
        let url = self
            .base_url
            .join(path)
            .map_err(|_| Error::InvalidBaseUrl(self.base_url().to_owned()))?;
        let mut req = self.http.request(method, url);
        if auth {
            let token = self.token.as_deref().ok_or(Error::MissingToken)?;
            req = req.bearer_auth(token);
        }

        let resp = req.send().await.map_err(|e| self.transport_error(e))?;
        let status = resp.status();
        let body = resp.bytes().await.map_err(|e| self.transport_error(e))?;

        if status.is_success() {
            return serde_json::from_slice(&body).map_err(|source| Error::Decode {
                path: format!("/{path}"),
                source,
            });
        }

        let err: ErrorBody = serde_json::from_slice(&body).unwrap_or_default();
        let message = if err.message.is_empty() {
            status.canonical_reason().unwrap_or("unknown error").to_owned()
        } else {
            err.message
        };
        Err(if status == StatusCode::UNAUTHORIZED {
            Error::Unauthorized { message }
        } else {
            Error::Api {
                status: status.as_u16(),
                code: err.code,
                message,
            }
        })
    }

    fn transport_error(&self, e: reqwest::Error) -> Error {
        if e.is_connect() || e.is_timeout() {
            Error::Unreachable {
                base_url: self.base_url().to_owned(),
                source: e,
            }
        } else {
            Error::Http(e)
        }
    }
}

fn normalize_base_url(raw: &str) -> Result<Url> {
    let mut url = Url::parse(raw.trim()).map_err(|_| Error::InvalidBaseUrl(raw.to_owned()))?;
    if !matches!(url.scheme(), "http" | "https") || url.cannot_be_a_base() {
        return Err(Error::InvalidBaseUrl(raw.to_owned()));
    }
    // A trailing slash makes `Url::join` append to the path instead of replacing its last segment.
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_keeps_path_prefix() {
        let client = Client::new("http://example.test:8080/beeper", None).unwrap();
        assert_eq!(client.base_url(), "http://example.test:8080/beeper");
        assert_eq!(
            client.base_url.join("v1/info").unwrap().as_str(),
            "http://example.test:8080/beeper/v1/info"
        );
    }

    #[test]
    fn rejects_non_http_base_url() {
        assert!(matches!(
            Client::new("ws://localhost:23373", None),
            Err(Error::InvalidBaseUrl(_))
        ));
        assert!(matches!(Client::new("localhost", None), Err(Error::InvalidBaseUrl(_))));
    }
}
