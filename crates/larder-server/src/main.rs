//! `larder`: a self-hosted file sync-and-share server.

use std::process::ExitCode;

use larder_core::Role;
use larder_server::AdminCommand;
use larder_server::Cli;
use larder_server::Command;
use larder_server::Config;
use tracing_subscriber::EnvFilter;

/// musl's allocator is slow under many threads; the static build uses
/// mimalloc (D-054).
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    use clap::Parser;

    let cli = Cli::parse();
    // The PDF reader runs before the runtime, whose threads and their
    // allocator arenas would count against its limits; and before logging
    // starts, which writes to standard output, where the text goes.
    if let Command::ReadPdfText { memory_limit } = cli.command {
        return larder_server::read_pdf_text(memory_limit);
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("starting the runtime failed: {error}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run(cli))
}

/// Runs the commands other than the PDF reader.
async fn run(cli: Cli) -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = match Config::load(cli.config.as_deref()) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let result = match cli.command {
        Command::ReadPdfText { .. } => Ok(()),
        Command::Serve => larder_server::serve(config)
            .await
            .map_err(|error| error.to_string()),
        Command::Admin {
            command:
                AdminCommand::CreateUser {
                    username,
                    display_name,
                    admin,
                },
        } => {
            let role = if admin { Role::Admin } else { Role::Member };
            larder_server::create_user(&config, &username, &display_name, role)
                .await
                .map_err(|error| error.to_string())
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
