//! The `larder` server: configuration, HTTP router and embedded site assets.

mod app_state;
mod assets;
mod cli;
mod config;
mod health;
mod router;
mod serve;

pub use cli::Cli;
pub use cli::Command;
pub use config::Config;
pub use config::ConfigError;
pub use router::router;
pub use serve::ServeError;
pub use serve::serve;
