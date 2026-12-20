//! Command-line interface.

use std::path::PathBuf;

use clap::Parser;
use clap::Subcommand;

/// Larder: self-hosted file sync and share.
#[derive(Debug, Parser)]
#[command(version)]
pub struct Cli {
    /// Configuration file. Without it, `larder.toml` in the working directory is
    /// used if present, otherwise built-in defaults; `LARDER_*` environment
    /// variables override either.
    #[arg(long, global = true, env = "LARDER_CONFIG")]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

/// What `larder` should do.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the web server.
    Serve,
}
