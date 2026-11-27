use std::fmt;

/// Environment variables checked before the keychain, in order.
pub const ENV_VARS: [&str; 2] = ["BEEPCLI_TOKEN", "BEEPER_ACCESS_TOKEN"];

const KEYCHAIN_SERVICE: &str = "beepcli";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    Env(&'static str),
    Keychain,
}

impl fmt::Display for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env(name) => write!(f, "environment variable {name}"),
            Self::Keychain => f.write_str("system keychain"),
        }
    }
}

impl TokenSource {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Env(_) => "env",
            Self::Keychain => "keychain",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedToken {
    pub token: String,
    pub source: TokenSource,
}

/// Secret storage, keyed by API base URL so each Beeper instance has its own token.
pub trait SecretStore {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>>;
    fn set(&self, key: &str, secret: &str) -> anyhow::Result<()>;
    /// Returns `false` when there was nothing to delete.
    fn delete(&self, key: &str) -> anyhow::Result<bool>;
}

/// macOS Keychain, Windows Credential Manager or Linux kernel keyring.
pub struct Keychain;

impl Keychain {
    fn entry(key: &str) -> anyhow::Result<keyring::Entry> {
        Ok(keyring::Entry::new(KEYCHAIN_SERVICE, key)?)
    }
}

impl SecretStore for Keychain {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        match Self::entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(anyhow::anyhow!("cannot read the system keychain: {e}")),
        }
    }

    fn set(&self, key: &str, secret: &str) -> anyhow::Result<()> {
        Self::entry(key)?
            .set_password(secret)
            .map_err(|e| anyhow::anyhow!("cannot write to the system keychain: {e}"))
    }

    fn delete(&self, key: &str) -> anyhow::Result<bool> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(anyhow::anyhow!("cannot write to the system keychain: {e}")),
        }
    }
}

/// Environment variables win over the keychain so scripts and CI can inject a token.
pub fn resolve(
    env: impl Fn(&str) -> Option<String>,
    store: &dyn SecretStore,
    key: &str,
) -> anyhow::Result<Option<ResolvedToken>> {
    for name in ENV_VARS {
        if let Some(token) = env(name).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
            return Ok(Some(ResolvedToken {
                token,
                source: TokenSource::Env(name),
            }));
        }
    }
    Ok(store.get(key)?.map(|token| ResolvedToken {
        token,
        source: TokenSource::Keychain,
    }))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct MemoryStore(pub Mutex<HashMap<String, String>>);

    impl SecretStore for MemoryStore {
        fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, secret: &str) -> anyhow::Result<()> {
            self.0.lock().unwrap().insert(key.into(), secret.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> anyhow::Result<bool> {
            Ok(self.0.lock().unwrap().remove(key).is_some())
        }
    }

    #[test]
    fn env_overrides_keychain_and_is_trimmed() {
        let store = MemoryStore::default();
        store.set("http://localhost:23373", "from-keychain").unwrap();

        let env = |name: &str| (name == "BEEPER_ACCESS_TOKEN").then(|| " from-env \n".to_owned());
        let resolved = resolve(env, &store, "http://localhost:23373").unwrap().unwrap();
        assert_eq!(resolved.token, "from-env");
        assert_eq!(resolved.source, TokenSource::Env("BEEPER_ACCESS_TOKEN"));

        let resolved = resolve(|_| None, &store, "http://localhost:23373").unwrap().unwrap();
        assert_eq!(resolved.token, "from-keychain");
        assert_eq!(resolved.source, TokenSource::Keychain);
    }

    #[test]
    fn tokens_are_scoped_by_base_url() {
        let store = MemoryStore::default();
        store.set("http://localhost:23373", "local").unwrap();

        assert!(
            resolve(|_| Some(String::new()), &store, "http://other:23373")
                .unwrap()
                .is_none()
        );
    }
}
