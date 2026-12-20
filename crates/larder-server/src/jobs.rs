//! The background job loop (D-027): maintenance a minute after startup, then
//! every hour. A run stopped by shutdown loses nothing: each library's
//! pruning is one transaction.

use std::time::Duration;

use larder_db::Database;

/// Delay before the first run, so startup and the first requests come first.
const FIRST_RUN: Duration = Duration::from_secs(60);

/// Time between the starts of two runs.
const EVERY: Duration = Duration::from_secs(60 * 60);

/// Starts the loop on the current runtime.
pub fn spawn(database: Database) {
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_RUN).await;
        let mut interval = tokio::time::interval(EVERY);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            let started = std::time::Instant::now();
            match larder_service::run_maintenance(&database).await {
                Ok(report) => tracing::info!(
                    "maintenance: {} libraries, {} trash rows and {} history rows pruned in {:?}",
                    report.libraries,
                    report.pruned.trash_rows,
                    report.pruned.history_rows,
                    started.elapsed()
                ),
                Err(error) => tracing::error!("maintenance failed: {error}"),
            }
        }
    });
}
