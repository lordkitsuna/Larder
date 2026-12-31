//! The background job loop (D-027): maintenance a minute after startup, then
//! every hour. A run stopped by shutdown loses nothing: each library's
//! pruning and each batch of chunk deletions is one transaction.

use std::time::Duration;

use std::sync::Arc;

use larder_db::Database;
use larder_service::ChildPdfReader;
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
            run(&database, &store, &thumbnails).await;
        }
    });
}

/// Time between looks at the search queue when it was empty.
const INDEX_IDLE: Duration = Duration::from_secs(2);

/// Time before trying the search queue again after the database failed.
const INDEX_RETRY: Duration = Duration::from_secs(60);

/// Starts the search indexer on the current runtime (D-091): it indexes
/// queued file versions a batch at a time, and looks at the queue again
/// every [`INDEX_IDLE`] once it is empty. PDFs are read by `pdf` (D-094).
pub fn spawn_indexer(database: Database, store: Arc<ChunkStore>, pdf: ChildPdfReader) {
    tokio::spawn(async move {
        loop {
            match larder_service::index_queued(&database, &store, Some(&pdf)).await {
                Ok(report) if report.taken == 0 => tokio::time::sleep(INDEX_IDLE).await,
                // The PDF reader couldn't run: those files wait.
                Ok(report) if report.deferred > 0 => tokio::time::sleep(INDEX_RETRY).await,
                Ok(report) => {
                    if report.failed > 0 {
                        tracing::info!(
                            "search index: {} indexed, {} left out",
                            report.indexed,
                            report.failed
                        );
                    }
                }
                Err(error) => {
                    tracing::error!("search indexing failed: {error}");
                    tokio::time::sleep(INDEX_RETRY).await;
                }
            }
        }
    });
}

/// One run of every job; each logs its own outcome, so one failing does not
/// keep the others from running.
async fn run(database: &Database, store: &Arc<ChunkStore>, thumbnails: &Thumbnails) {
    let started = std::time::Instant::now();
    match larder_service::run_maintenance(database, store, GRACE).await {
        Ok(report) => tracing::info!(
            "maintenance in {:?}: {} trash rows and {} history rows pruned \
             in {} libraries; {} deleted libraries purged; {} file versions, \
             {} indexed texts, {} chunks and {} orphan chunk files deleted",
            started.elapsed(),
            report.pruned.trash_rows,
            report.pruned.history_rows,
            report.libraries,
            report.purged_libraries,
            report.versions,
            report.content_texts,
            report.chunks,
            report.orphan_files
        ),
        Err(error) => tracing::error!("maintenance failed: {error}"),
    }
    match larder_service::sweep_thumbnails(database, thumbnails).await {
        Ok(0) => {}
        Ok(removed) => tracing::info!("{removed} unused thumbnails deleted"),
        Err(error) => tracing::error!("thumbnail sweep failed: {error}"),
    }
    // The session lookup already refuses expired sessions (D-014); this
    // keeps their rows from piling up.
    match database.delete_expired_sessions().await {
        Ok(0) => {}
        Ok(removed) => tracing::info!("{removed} expired sessions deleted"),
        Err(error) => tracing::error!("expired session sweep failed: {error}"),
    }
}

#[cfg(all(test, feature = "db-tests"))]
mod tests {
    use larder_core::Role;
    use larder_core::Username;
    use larder_store::StoreOptions;
    use sqlx::PgPool;

    use super::*;

    #[sqlx::test(migrator = "larder_db::MIGRATOR")]
    async fn a_run_deletes_expired_sessions_only(pool: PgPool) {
        let database = Database::from_pool(pool.clone());
        let username: Username = "alice".parse().unwrap();
        let role = Role::Member;
        let alice = larder_service::create_user(&database, &username, "Alice", "secret12", role)
            .await
            .unwrap();
        database
            .create_session(&[1; 32], alice, Duration::ZERO)
            .await
            .unwrap();
        database
            .create_session(&[2; 32], alice, Duration::from_secs(3600))
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ChunkStore::open(dir.path(), StoreOptions::default()).unwrap());
        let thumbnails = Thumbnails::open(dir.path()).unwrap();

        run(&database, &store, &thumbnails).await;

        let left: Vec<Vec<u8>> = sqlx::query_scalar("SELECT token_hash FROM sessions")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(left, vec![vec![2_u8; 32]], "only the live session is left");
    }
}
