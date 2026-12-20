//! Server configuration: a TOML file, overridden by `LARDER_*` environment
//! variables.

use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;

use larder_db::DatabaseUrl;
use serde::Deserialize;

/// File read when no `--config` is given, if it exists.
const DEFAULT_CONFIG_FILE: &str = "larder.toml";

/// Settings for one `larder` instance.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Address the HTTP server listens on (`LARDER_LISTEN`).
    pub listen: SocketAddr,
    /// Directory for file contents (`LARDER_DATA_DIR`).
    pub data_dir: PathBuf,
    /// PostgreSQL connection URL (`LARDER_DATABASE_URL`). Required to serve.
    pub database_url: Option<DatabaseUrl>,
    /// Upper bound of the connection pool (`LARDER_DATABASE_MAX_CONNECTIONS`).
    pub database_max_connections: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 3000)),
            data_dir: PathBuf::from("data"),
            database_url: None,
            database_max_connections: 16,
        }
    }
}

/// Why the configuration could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config file {path}: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("invalid config file {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("invalid value for {variable}: {value:?}")]
    Env {
        variable: &'static str,
        value: String,
    },
}

impl Config {
    /// Loads the configuration from `path` (which must exist), or from
    /// `larder.toml` in the working directory if present, then applies
    /// `LARDER_*` environment variables.
    pub fn load(path: Option<&Path>) -> Result<Self, ConfigError> {
        let mut config = match path {
            Some(path) => Self::from_file(path)?,
            None if Path::new(DEFAULT_CONFIG_FILE).exists() => {
                Self::from_file(Path::new(DEFAULT_CONFIG_FILE))?
            }
            None => Self::default(),
        };
        config.apply_env(|name| std::env::var(name).ok())?;
        Ok(config)
    }

    fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
    }

    /// Overrides fields from environment variables, looked up through `lookup`
    /// so tests don't touch the process environment.
    fn apply_env(&mut self, lookup: impl Fn(&str) -> Option<String>) -> Result<(), ConfigError> {
        if let Some(value) = lookup("LARDER_LISTEN") {
            self.listen = value.parse().map_err(|_| ConfigError::Env {
                variable: "LARDER_LISTEN",
                value,
            })?;
        }
        if let Some(value) = lookup("LARDER_DATA_DIR") {
            self.data_dir = PathBuf::from(value);
        }
        if let Some(value) = lookup("LARDER_DATABASE_URL") {
            self.database_url = Some(DatabaseUrl::new(value));
        }
        if let Some(value) = lookup("LARDER_DATABASE_MAX_CONNECTIONS") {
            self.database_max_connections = match value.parse() {
                Ok(count) if count > 0 => count,
                _ => {
                    return Err(ConfigError::Env {
                        variable: "LARDER_DATABASE_MAX_CONNECTIONS",
                        value,
                    });
                }
            };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn file_values_are_read() {
        let config: Config =
            toml::from_str("listen = \"0.0.0.0:8080\"\ndata_dir = \"/srv/larder\"\n").unwrap();
        assert_eq!(config.listen, SocketAddr::from(([0, 0, 0, 0], 8080)));
        assert_eq!(config.data_dir, PathBuf::from("/srv/larder"));
    }

    #[test]
    fn example_config_file_parses() {
        let config: Config = toml::from_str(include_str!("../../../larder.example.toml")).unwrap();
        assert_eq!(
            config,
            Config::default(),
            "the example documents the defaults"
        );
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let result: Result<Config, _> = toml::from_str("listne = \"0.0.0.0:8080\"\n");
        assert!(
            result.is_err(),
            "a misspelt key must not be ignored silently"
        );
    }

    #[test]
    fn env_overrides_file() {
        let mut config = Config::default();
        config
            .apply_env(|name| match name {
                "LARDER_LISTEN" => Some("[::1]:9000".to_owned()),
                "LARDER_DATA_DIR" => Some("/tmp/larder".to_owned()),
                "LARDER_DATABASE_URL" => Some("postgres://larder@db/larder".to_owned()),
                "LARDER_DATABASE_MAX_CONNECTIONS" => Some("4".to_owned()),
                _ => None,
            })
            .unwrap();
        assert_eq!(config.listen, "[::1]:9000".parse::<SocketAddr>().unwrap());
        assert_eq!(config.data_dir, PathBuf::from("/tmp/larder"));
        assert_eq!(
            config.database_url,
            Some(DatabaseUrl::new("postgres://larder@db/larder".to_owned()))
        );
        assert_eq!(config.database_max_connections, 4);
    }

    #[test]
    fn zero_max_connections_is_an_error() {
        let mut config = Config::default();
        let result = config
            .apply_env(|name| (name == "LARDER_DATABASE_MAX_CONNECTIONS").then(|| "0".to_owned()));
        assert!(
            result.is_err(),
            "a pool of zero connections can never serve"
        );
    }

    #[test]
    fn database_password_is_not_in_debug_output() {
        let config: Config =
            toml::from_str("database_url = \"postgres://larder:hunter2@db/larder\"\n").unwrap();
        let output = format!("{config:?}");
        assert!(!output.contains("hunter2"), "password leaked: {output}");
    }

    #[test]
    fn bad_env_value_is_an_error() {
        let mut config = Config::default();
        let result =
            config.apply_env(|name| (name == "LARDER_LISTEN").then(|| "not an address".to_owned()));
        assert!(
            matches!(
                result,
                Err(ConfigError::Env {
                    variable: "LARDER_LISTEN",
                    ..
                })
            ),
            "expected an Env error, got {result:?}"
        );
    }
}
