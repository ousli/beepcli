use serde::Deserialize;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "Beeper Desktop API is not reachable at {base_url}. Is Beeper Desktop running with the API enabled (Settings → Developers)?"
    )]
    Unreachable {
        base_url: String,
        /// Not exposed as `source` so that the user-facing message stays short.
        cause: Box<dyn std::error::Error + Send + Sync>,
    },

    #[error("no access token configured (run `beepcli auth set`)")]
    MissingToken,

    #[error("access token rejected by Beeper Desktop: {message}")]
    Unauthorized { message: String },

    #[error("not found: {message}")]
    NotFound { message: String },

    #[error("Beeper Desktop API error {status} ({code}): {message}")]
    Api { status: u16, code: String, message: String },

    #[error("unexpected response from {path}: {source}")]
    Decode {
        path: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("HTTP error: {0}")]
    Http(#[source] reqwest::Error),

    #[error("live events are not available: {message}")]
    LiveUnsupported { message: String },

    #[error("WebSocket error: {0}")]
    WebSocket(String),

    #[error(
        "read-only mode: refusing to {action} (disable --read-only, BEEPCLI_READ_ONLY or `read_only` in the config file)"
    )]
    ReadOnly { action: String },

    #[error("upload failed: {0}")]
    Upload(String),

    #[error("invalid base URL `{0}` (expected http:// or https://)")]
    InvalidBaseUrl(String),
}

/// Error body returned by the API: `{"message": "...", "code": "..."}`.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct ErrorBody {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub code: String,
}
