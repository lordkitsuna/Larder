//! The `larder` server: configuration, HTTP router and embedded site assets.

mod admin;
mod api;
mod app_state;
mod assets;
mod cli;
mod config;
mod download_headers;
mod health;
mod jobs;
mod live;
mod origin_check;
mod pdf_text;
mod router;
mod security_headers;
mod serve;
mod session;

pub use admin::AdminError;
pub use admin::create_user;
pub use cli::AdminCommand;
pub use cli::Cli;
pub use cli::Command;
pub use config::ChunkSync;
pub use config::Config;
pub use config::ConfigError;
pub use pdf_text::read_pdf_text;
pub use router::SERVER_FN_BODY_LIMIT;
pub use router::router;
pub use serve::ServeError;
pub use serve::serve;
