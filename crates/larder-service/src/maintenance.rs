//! Background maintenance (D-027): retention, then the GC sweep. The server
//! runs it periodically; tests call it directly.

use std::io;
use std::sync::Arc;
use std::time::Duration;
use std::time::SystemTime;

use larder_chunk::ChunkId;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::Pruned;
use larder_db::TRASH_DAYS;
use larder_store::ChunkStore;

/// Chunk rows deleted, or files checked, per transaction or query.
const BATCH: usize = 1000;

/// What one maintenance run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaintenanceReport {
    /// Libraries whose retention rules were applied.
    pub libraries: u64,
    pub pruned: Pruned,
    /// Libraries deleted more than 30 days ago, now purged.
    pub purged_libraries: u64,
    pub versions: u64,
    /// Indexed texts no live file has any more (D-091).
    pub content_texts: u64,
    /// Chunks whose rows and files were deleted.
    pub chunks: u64,
    /// Chunk files without a row (left by a crash), deleted.
    pub orphan_files: u64,
}

/// Why maintenance stopped.
#[derive(Debug, thiserror::Error)]
pub enum MaintenanceError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("chunk store: {0}")]
    Store(#[from] io::Error),
}

/// Applies retention, purges long-deleted libraries, then deletes file
/// versions, chunks and chunk files nothing uses. Chunks recorded and chunk
/// files written within `grace` are kept: uploads in progress hold them
/// before their file is committed.
pub async fn run_maintenance(
    database: &Database,
    store: &Arc<ChunkStore>,
    grace: Duration,
) -> Result<MaintenanceReport, MaintenanceError> {
    let mut report = MaintenanceReport::default();
    for library in database.libraries_with_retention().await? {
        let pruned = database.apply_retention(library).await?;
        report.libraries += 1;
        report.pruned.trash_rows += pruned.trash_rows;
        report.pruned.history_rows += pruned.history_rows;
    }
    for library in database.libraries_deleted_before(TRASH_DAYS).await? {
        if database.purge_library(library).await? {
            report.purged_libraries += 1;
        }
    }
    report.versions = database.delete_unreferenced_versions().await?;
    report.content_texts = database.delete_unused_content_text().await?;
    let grace_seconds = i64::try_from(grace.as_secs()).unwrap_or(i64::MAX);
    let limit = i64::try_from(BATCH).unwrap_or(i64::MAX);
    loop {
        // The rows stay locked until their files are gone (see
        // `uploads::store_chunk` for the other side).
        let deletion = database.begin_chunk_deletion(grace_seconds, limit).await?;
        let ids: Vec<ChunkId> = deletion
            .ids
            .iter()
            .map(|id| ChunkId::from_bytes(*id))
            .collect();
        let count = ids.len();
        let removed = blocking(store, move |store| {
            ids.iter().try_for_each(|id| store.remove(id).map(drop))
        })
        .await;
        // Commit even when a file could not be removed: rolling back would
        // bring back rows of files already gone, and uploads trust a row to
        // mean the file is there (D-005). A file left without its row is an
        // orphan the sweep below removes later.
        deletion.commit().await?;
        removed?;
        report.chunks += count as u64;
        if count < BATCH {
            break;
        }
    }
    report.orphan_files = remove_orphan_files(database, store, grace).await?;
    Ok(report)
}

/// Deletes chunk files that have no row and were written before `grace`.
async fn remove_orphan_files(
    database: &Database,
    store: &Arc<ChunkStore>,
    grace: Duration,
) -> Result<u64, MaintenanceError> {
    let ids = blocking(store, |store| store.ids()).await?;
    let cutoff = SystemTime::now()
        .checked_sub(grace)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut removed = 0;
    for batch in ids.chunks(BATCH) {
        let bytes: Vec<[u8; 32]> = batch.iter().map(|id| *id.as_bytes()).collect();
        let orphans: Vec<ChunkId> = database
            .chunks_without_rows(&bytes)
            .await?
            .into_iter()
            .map(ChunkId::from_bytes)
            .collect();
        removed += blocking(store, move |store| {
            let mut removed = 0;
            for id in &orphans {
                match store.modified(id) {
                    Ok(time) if time < cutoff => {
                        if store.remove(id)? {
                            removed += 1;
                        }
                    }
                    // Written recently, or gone already.
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(removed)
        })
        .await?;
    }
    Ok(removed)
}

/// Runs store work on a blocking thread.
async fn blocking<T: Send + 'static>(
    store: &Arc<ChunkStore>,
    work: impl FnOnce(&ChunkStore) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || work(&store))
        .await
        .map_err(io::Error::other)?
}
