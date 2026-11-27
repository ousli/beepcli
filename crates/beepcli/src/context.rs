use std::path::PathBuf;

use beepcli_core::{Client, DEFAULT_BASE_URL};

use crate::config::{self, Config};
use crate::output::Output;
use crate::token::{self, Keychain, ResolvedToken, SecretStore};

/// Everything a command needs: resolved settings, token and API client.
pub struct Context {
    pub output: Output,
    pub config_path: Option<PathBuf>,
    /// Client authenticated with the resolved token, if any.
    pub client: Client,
    /// `Err` holds a keychain failure, reported by `doctor` and `auth status`.
    pub token: Result<Option<ResolvedToken>, String>,
    pub store: Box<dyn SecretStore>,
}

impl Context {
    /// `read_only`: from `--read-only` or `BEEPCLI_READ_ONLY`; the config file can also enable it.
    pub fn load(base_url_flag: Option<&str>, read_only: bool, output: Output) -> anyhow::Result<Self> {
        let env = |name: &str| std::env::var(name).ok();
        let config_path = config::config_dir(env).map(|dir| dir.join("config.toml"));
        let config = match &config_path {
            Some(path) => Config::load(path)?,
            None => Config::default(),
        };
        let base_url = base_url_flag.or(config.base_url.as_deref()).unwrap_or(DEFAULT_BASE_URL);

        let client = Client::new(base_url, None)?;
        let store: Box<dyn SecretStore> = Box::new(Keychain);
        let token = token::resolve(env, store.as_ref(), client.base_url()).map_err(|e| format!("{e:#}"));
        let client = client
            .with_token(token.as_ref().ok().and_then(Option::as_ref).map(|t| t.token.clone()))
            .read_only(read_only || config.read_only);

        Ok(Self {
            output,
            config_path,
            client,
            token,
            store,
        })
    }

    /// Key under which the token for the current base URL is stored.
    pub fn store_key(&self) -> &str {
        self.client.base_url()
    }
}

#[cfg(test)]
impl Context {
    pub fn for_test(base_url: &str, token: Option<ResolvedToken>, store: Box<dyn SecretStore>) -> Self {
        let client = Client::new(base_url, token.as_ref().map(|t| t.token.clone())).unwrap();
        Self {
            output: Output::Human,
            config_path: None,
            client,
            token: Ok(token),
            store,
        }
    }
}
