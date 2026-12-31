//! Running the HTTP server until it is told to stop.

use std::io;
use std::net::SocketAddr;

use larder_db::Database;
use larder_db::DatabaseError;
use larder_service::ChunkWriter;
use larder_service::Services;
use larder_service::Thumbnails;
use larder_store::ChunkStore;
use larder_store::StoreOptions;
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::signal::unix::SignalKind;

use crate::assets;
use crate::config::Config;
use crate::router::router;

/// Why the server stopped with an error.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("no database configured: set `database_url` in the config file or LARDER_DATABASE_URL")]
    NoDatabase,
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("cannot listen on {address}: {source}")]
    Bind {
        address: SocketAddr,
        source: io::Error,
    },
    #[error("cannot open the chunk store in {path}: {source}")]
    Store {
        path: std::path::PathBuf,
        source: io::Error,
    },
    #[error("server failed: {0}")]
    Run(#[from] io::Error),
}

/// Connects to the database and applies pending migrations, then listens on
/// `config.listen` and serves until Ctrl-C or SIGTERM.
pub async fn serve(config: Config) -> Result<(), ServeError> {
    let database = connect(&config).await?;
    tracing::info!("database ready");
    let store = ChunkStore::open(
        &config.data_dir,
        StoreOptions {
            sync: config.chunk_sync.sync_mode(),
        },
    )
    .map_err(|source| ServeError::Store {
        path: config.data_dir.clone(),
        source,
    })?;
    tracing::info!("chunk store ready in {}", config.data_dir.display());
    let services = Services {
        database,
        cookie_scheme: config.cookie_scheme(),
        chunks: ChunkWriter::start(store),
        thumbnails: Thumbnails::open(&config.data_dir).map_err(|source| ServeError::Store {
            path: config.data_dir.join("thumbnails"),
            source,
        })?,
        attempts: larder_service::Attempts::default(),
    };
    crate::jobs::spawn(
        services.database.clone(),
        std::sync::Arc::clone(services.chunks.store()),
        services.thumbnails.clone(),
    );
    // PDFs are read by this same executable in a process of its own
    // (D-094); /proc/self/exe is it even once an upgrade replaced its file.
    crate::jobs::spawn_indexer(
        services.database.clone(),
        std::sync::Arc::clone(services.chunks.store()),
        larder_service::ChildPdfReader::new("/proc/self/exe".into()),
    );

    let listener = TcpListener::bind(config.listen)
        .await
        .map_err(|source| ServeError::Bind {
            address: config.listen,
            source,
        })?;
    if !assets::has_bundle() {
        tracing::warn!(
            "the browser bundle is missing, so pages will not be interactive; \
             build with `cargo leptos build`"
        );
    }
    tracing::info!("listening on http://{}", config.listen);
    // The peer's address feeds the wrong-password limits (D-038).
    let app =
        router(&config, services).into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

/// Connects to the configured database and applies pending migrations.
pub(crate) async fn connect(config: &Config) -> Result<Database, ServeError> {
    let url = config.database_url.as_ref().ok_or(ServeError::NoDatabase)?;
    let database = Database::connect(url, config.database_max_connections).await?;
    database.migrate().await?;
    Ok(database)
}

/// Resolves on Ctrl-C or, on Unix, SIGTERM (what systemd and podman send).
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!("cannot listen for Ctrl-C: {error}");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!("cannot listen for SIGTERM: {error}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutting down");
}
