//! The background job loop (D-027): maintenance a minute after startup, then
//! every hour. A run stopped by shutdown loses nothing: each library's
//! pruning and each batch of chunk deletions is one transaction.

use std::time::Duration;

use std::sync::Arc;

use larder_db::Database;
use larder_service::Thumbnails;
use larder_store::ChunkStore;

/// Delay before the first run, so startup and the first requests come first.
const FIRST_RUN: Duration = Duration::from_secs(60);

/// Time between the starts of two runs.
const EVERY: Duration = Duration::from_secs(60 * 60);

/// Chunks recorded and chunk files written this recently are kept even if
/// nothing uses them: an upload may still be sending the rest of its file.
const GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Starts the loop on the current runtime.
pub fn spawn(database: Database, store: Arc<ChunkStore>, thumbnails: Thumbnails) {
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_RUN).await;
        let mut interval = tokio::time::interval(EVERY);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            let started = std::time::Instant::now();
            match larder_service::run_maintenance(&database, &store, GRACE).await {
                Ok(report) => tracing::info!(
                    "maintenance in {:?}: {} trash rows and {} history rows pruned \
                     in {} libraries; {} deleted libraries purged; {} file versions, \
                     {} chunks and {} orphan chunk files deleted",
                    started.elapsed(),
                    report.pruned.trash_rows,
                    report.pruned.history_rows,
                    report.libraries,
                    report.purged_libraries,
                    report.versions,
                    report.chunks,
                    report.orphan_files
                ),
                Err(error) => tracing::error!("maintenance failed: {error}"),
            }
            match larder_service::sweep_thumbnails(&database, &thumbnails).await {
                Ok(0) => {}
                Ok(removed) => tracing::info!("{removed} unused thumbnails deleted"),
                Err(error) => tracing::error!("thumbnail sweep failed: {error}"),
            }
        }
    });
}
