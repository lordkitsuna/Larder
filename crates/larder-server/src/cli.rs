//! Command-line interface.

use std::path::PathBuf;

use clap::Parser;
use clap::Subcommand;

/// Larder: self-hosted file sync and share.
#[derive(Debug, Parser)]
#[command(name = "larder", version)]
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
    /// Administrative tasks.
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
    /// Reads a PDF file on standard input and writes its text to standard
    /// output: the search indexer's PDF reader (D-094), not for people.
    #[command(name = "read-pdf-text", hide = true)]
    ReadPdfText {
        /// The memory the reader may map, in bytes.
        #[arg(long, default_value_t = larder_service::ChildPdfReader::MEMORY_LIMIT)]
        memory_limit: u64,
    },
}

/// `larder admin ...` subcommands.
#[derive(Debug, Subcommand)]
pub enum AdminCommand {
    /// Create an account. The password is read from the terminal (asked twice)
    /// or, when piped, from the first line of standard input; never from the
    /// command line, where other users could see it.
    CreateUser {
        /// Login name (lowercased).
        username: String,
        /// Name shown in the interface.
        #[arg(long, default_value = "")]
        display_name: String,
        /// Make the account an administrator.
        #[arg(long)]
        admin: bool,
    },
}
