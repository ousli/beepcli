//! Response models. Unknown fields are kept in `extra` so JSON output stays lossless
//! even when Beeper Desktop adds fields.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `GET /v1/info`: server discovery, available without a token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Info {
    pub app: AppInfo,
    pub platform: PlatformInfo,
    pub server: ServerInfo,
    #[serde(default)]
    pub endpoints: Endpoints,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub bundle_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformInfo {
    pub os: String,
    pub arch: String,
    #[serde(default)]
    pub release: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub status: String,
    pub base_url: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub remote_access: bool,
    #[serde(default)]
    pub mcp_enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Endpoints {
    #[serde(default)]
    pub oauth: Option<Value>,
    #[serde(default)]
    pub spec: Option<String>,
    #[serde(default)]
    pub mcp: Option<String>,
    #[serde(default)]
    pub ws_events: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `GET /oauth/userinfo`: metadata about the token in use.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenInfo {
    pub sub: String,
    pub scope: String,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub aud: Option<String>,
    #[serde(default)]
    pub exp: Option<f64>,
    #[serde(default)]
    pub iat: Option<f64>,
    #[serde(default)]
    pub token_use: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl TokenInfo {
    pub fn scopes(&self) -> impl Iterator<Item = &str> {
        self.scope.split_whitespace()
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes().any(|s| s == scope)
    }
}

/// A chat account connected in Beeper (WhatsApp, Telegram, iMessage…).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    #[serde(rename = "accountID")]
    pub account_id: String,
    #[serde(rename = "loginID", default, skip_serializing_if = "Option::is_none")]
    pub login_id: Option<String>,
    pub bridge: AccountBridge,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    pub user: User,
    pub status: String,
    #[serde(rename = "statusText", default, skip_serializing_if = "Option::is_none")]
    pub status_text: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Account {
    pub fn is_connected(&self) -> bool {
        self.status == "connected"
    }

    /// Human-friendly network name, falling back to the bridge type.
    pub fn network_name(&self) -> &str {
        self.network.as_deref().unwrap_or(&self.bridge.kind)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountBridge {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_name: Option<String>,
    #[serde(rename = "imgURL", default, skip_serializing_if = "Option::is_none")]
    pub img_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_self: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
