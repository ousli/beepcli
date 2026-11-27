use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::Deserialize;

/// `config.toml` in the config directory. Every field is optional.
#[derive(Debug, Default, Deserialize)]
pub struct Config {
    pub base_url: Option<String>,
    /// Refuse every command that sends or changes something.
    #[serde(default)]
    pub read_only: bool,
}

impl Config {
    /// Loads the config file; a missing file yields the defaults.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("invalid config file {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }
}

/// `$BEEPCLI_CONFIG_DIR`, else `$XDG_CONFIG_HOME/beepcli`, else `~/.config/beepcli`.
pub fn config_dir(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let non_empty = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    non_empty("BEEPCLI_CONFIG_DIR")
        .or_else(|| non_empty("XDG_CONFIG_HOME").map(|p| p.join("beepcli")))
        .or_else(|| {
            non_empty("HOME")
                .or_else(|| non_empty("USERPROFILE"))
                .map(|p| p.join(".config").join("beepcli"))
        })
}

/// `$BEEPCLI_DATA_DIR`, else `$XDG_DATA_HOME/beepcli`, else `~/.local/share/beepcli`.
pub fn data_dir(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let non_empty = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    non_empty("BEEPCLI_DATA_DIR")
        .or_else(|| non_empty("XDG_DATA_HOME").map(|p| p.join("beepcli")))
        .or_else(|| {
            non_empty("HOME")
                .or_else(|| non_empty("USERPROFILE"))
                .map(|p| p.join(".local").join("share").join("beepcli"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |name| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }

    #[test]
    fn config_dir_precedence() {
        assert_eq!(
            config_dir(env_of(&[
                ("BEEPCLI_CONFIG_DIR", "/a"),
                ("XDG_CONFIG_HOME", "/b"),
                ("HOME", "/h")
            ])),
            Some(PathBuf::from("/a"))
        );
        assert_eq!(
            config_dir(env_of(&[("XDG_CONFIG_HOME", "/b"), ("HOME", "/h")])),
            Some(PathBuf::from("/b/beepcli"))
        );
        assert_eq!(
            config_dir(env_of(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.config/beepcli"))
        );
    }

    #[test]
    fn data_dir_precedence() {
        assert_eq!(
            data_dir(env_of(&[("BEEPCLI_DATA_DIR", "/d"), ("XDG_DATA_HOME", "/x")])),
            Some(PathBuf::from("/d"))
        );
        assert_eq!(
            data_dir(env_of(&[("XDG_DATA_HOME", "/x"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/beepcli"))
        );
        assert_eq!(
            data_dir(env_of(&[("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share/beepcli"))
        );
    }

    #[test]
    fn load_missing_and_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(Config::load(&path).unwrap().base_url.is_none());

        std::fs::write(&path, "base_url = \"http://127.0.0.1:9999\"\nfuture_option = true\n").unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.base_url.as_deref(), Some("http://127.0.0.1:9999"));
        assert!(!config.read_only);
        std::fs::write(&path, "read_only = true\n").unwrap();
        assert!(Config::load(&path).unwrap().read_only);

        std::fs::write(&path, "base_url = 3").unwrap();
        assert!(Config::load(&path).is_err());
    }
}
