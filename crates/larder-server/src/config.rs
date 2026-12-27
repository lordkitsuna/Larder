//! Server configuration: a TOML file, overridden by `LARDER_*` environment
//! variables.

use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;

use larder_db::DatabaseUrl;
use larder_service::CookieScheme;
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
    /// Address users reach Larder at, e.g. `https://files.example.com`
    /// (`LARDER_PUBLIC_URL`). Decides the cookies' `Secure` flag and is
    /// accepted as request origin; links in share links use it later.
    pub public_url: Option<String>,
    /// How chunk writes are made durable (`LARDER_CHUNK_SYNC`, D-013).
    pub chunk_sync: ChunkSync,
    /// Whether a reverse proxy in front sets `X-Forwarded-For`
    /// (`LARDER_TRUST_PROXY`, D-038): then the client's address is the last
    /// one in it. Leave off when clients reach Larder directly, or they could
    /// claim any address.
    pub trust_proxy: bool,
}

/// How chunk writes are made durable (D-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkSync {
    /// Two `syncfs` calls per batch: fastest, but flushes the whole
    /// filesystem, so best on a volume of its own.
    #[default]
    Filesystem,
    /// `fsync` each file and folder: slower for many small files, but touches
    /// nothing else on a shared filesystem.
    PerFile,
}

impl ChunkSync {
    /// The store's setting.
    pub fn sync_mode(self) -> larder_store::SyncMode {
        match self {
            Self::Filesystem => larder_store::SyncMode::Filesystem,
            Self::PerFile => larder_store::SyncMode::PerFile,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 3000)),
            data_dir: PathBuf::from("data"),
            database_url: None,
            database_max_connections: 16,
            public_url: None,
            chunk_sync: ChunkSync::Filesystem,
            trust_proxy: false,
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
    #[error("public_url must look like https://host[:port] with no path, got {0:?}")]
    PublicUrl(String),
    #[error("database_max_connections must be at least 1")]
    NoConnections,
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
        config.validate()?;
        Ok(config)
    }

    /// The origin (`scheme://host[:port]`) of `public_url`, if set.
    pub fn public_origin(&self) -> Option<&str> {
        self.public_url
            .as_deref()
            .map(|url| url.trim_end_matches('/'))
    }

    /// HTTPS when `public_url` says so.
    pub fn cookie_scheme(&self) -> CookieScheme {
        match self.public_origin() {
            Some(origin) if origin.starts_with("https://") => CookieScheme::Https,
            _ => CookieScheme::Http,
        }
    }

    fn validate(&self) -> Result<(), ConfigError> {
        // A pool of zero connections can never serve. `LARDER_*` values are
        // checked as they are read, the file's here.
        if self.database_max_connections == 0 {
            return Err(ConfigError::NoConnections);
        }
        if let Some(url) = &self.public_url {
            let rest = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"));
            let valid = rest.is_some_and(|host| {
                let host = host.trim_end_matches('/');
                !host.is_empty() && !host.contains(['/', '?', '#', '@', ' '])
            });
            if !valid {
                return Err(ConfigError::PublicUrl(url.clone()));
            }
        }
        Ok(())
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
        if let Some(value) = lookup("LARDER_CHUNK_SYNC") {
            self.chunk_sync = match value.as_str() {
                "filesystem" => ChunkSync::Filesystem,
                "per_file" => ChunkSync::PerFile,
                _ => {
                    return Err(ConfigError::Env {
                        variable: "LARDER_CHUNK_SYNC",
                        value,
                    });
                }
            };
        }
        if let Some(value) = lookup("LARDER_TRUST_PROXY") {
            self.trust_proxy = match value.as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => {
                    return Err(ConfigError::Env {
                        variable: "LARDER_TRUST_PROXY",
                        value,
                    });
                }
            };
        }
        if let Some(value) = lookup("LARDER_PUBLIC_URL") {
            self.public_url = Some(value);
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
    fn public_url_decides_cookie_scheme_and_origin() {
        let mut config = Config::default();
        assert_eq!(config.cookie_scheme(), CookieScheme::Http);
        config.public_url = Some("https://files.example.com/".to_owned());
        config.validate().unwrap();
        assert_eq!(config.cookie_scheme(), CookieScheme::Https);
        assert_eq!(config.public_origin(), Some("https://files.example.com"));
    }

    #[test]
    fn bad_public_urls_are_rejected() {
        for bad in [
            "files.example.com",
            "ftp://x",
            "https://",
            "https://x/sub",
            "https://u@x",
        ] {
            let config = Config {
                public_url: Some(bad.to_owned()),
                ..Config::default()
            };
            assert!(config.validate().is_err(), "{bad:?} must be rejected");
        }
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
    fn zero_max_connections_in_the_file_is_an_error() {
        let config: Config = toml::from_str("database_max_connections = 0\n").unwrap();
        assert!(
            matches!(config.validate(), Err(ConfigError::NoConnections)),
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
