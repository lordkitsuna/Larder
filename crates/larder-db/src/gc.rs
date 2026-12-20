//! The GC sweep's queries (D-005, D-027): file versions nothing refers to,
//! chunks no version uses, chunk files without a row, and libraries deleted
//! long ago.

use larder_core::LibraryId;
use sqlx::Postgres;
use sqlx::Transaction;

use crate::database::Database;
use crate::database::DatabaseError;

/// Chunk rows deleted but not yet committed: remove their files, then
/// [`ChunkDeletion::commit`]. Until then the rows stay locked, so an upload
/// recording one of these chunks waits, and checks the file afterwards.
pub struct ChunkDeletion {
    transaction: Transaction<'static, Postgres>,
    /// The chunks whose rows were deleted.
    pub ids: Vec<[u8; 32]>,
}

impl ChunkDeletion {
    /// Makes the deletion final.
    pub async fn commit(self) -> Result<(), DatabaseError> {
        Ok(self.transaction.commit().await?)
    }
}

impl Database {
    /// Deletes file versions that no live or history row refers to (versions
    /// are shared by copies, D-020); their chunk lists go with them.
    pub async fn delete_unreferenced_versions(&self) -> Result<u64, DatabaseError> {
        Ok(sqlx::query!(
            "DELETE FROM file_versions v
             WHERE NOT EXISTS (SELECT 1 FROM entries e WHERE e.file_version_id = v.id)
               AND NOT EXISTS (SELECT 1 FROM entry_history h WHERE h.file_version_id = v.id)"
        )
        .execute(self.pool())
        .await?
        .rows_affected())
    }

    /// Deletes up to `limit` rows of chunks that no file version uses and
    /// that were recorded more than `grace_seconds` ago (uploads whose file
    /// is not committed yet hold chunks that nothing uses). Rows another
    /// transaction has locked are skipped.
    pub async fn begin_chunk_deletion(
        &self,
        grace_seconds: i64,
        limit: i64,
    ) -> Result<ChunkDeletion, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let rows = sqlx::query_scalar!(
            "DELETE FROM chunks WHERE id IN (
                 SELECT c.id FROM chunks c
                 WHERE c.created_at < now() - make_interval(secs => $1::bigint)
                   AND NOT EXISTS (SELECT 1 FROM file_version_chunks f WHERE f.chunk_id = c.id)
                 LIMIT $2
                 FOR UPDATE SKIP LOCKED)
             RETURNING id",
            grace_seconds,
            limit,
        )
        .fetch_all(&mut *transaction)
        .await?;
        let ids = rows
            .into_iter()
            .filter_map(|id| <[u8; 32]>::try_from(id.as_slice()).ok())
            .collect();
        Ok(ChunkDeletion { transaction, ids })
    }

    /// Which of `ids` have no chunk row (files a crash left behind).
    pub async fn chunks_without_rows(
        &self,
        ids: &[[u8; 32]],
    ) -> Result<Vec<[u8; 32]>, DatabaseError> {
        let ids: Vec<&[u8]> = ids.iter().map(<[u8; 32]>::as_slice).collect();
        let rows = sqlx::query_scalar!(
            r#"SELECT u.id AS "id!" FROM unnest($1::bytea[]) AS u (id)
               WHERE NOT EXISTS (SELECT 1 FROM chunks c WHERE c.id = u.id)"#,
            &ids as &[&[u8]],
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|id| <[u8; 32]>::try_from(id.as_slice()).ok())
            .collect())
    }

    /// Which of `hashes` no file version has (thumbnails to drop, D-030).
    pub async fn content_hashes_without_versions(
        &self,
        hashes: &[[u8; 32]],
    ) -> Result<Vec<[u8; 32]>, DatabaseError> {
        let hashes: Vec<&[u8]> = hashes.iter().map(<[u8; 32]>::as_slice).collect();
        let rows = sqlx::query_scalar!(
            r#"SELECT u.hash AS "hash!" FROM unnest($1::bytea[]) AS u (hash)
               WHERE NOT EXISTS (SELECT 1 FROM file_versions v WHERE v.content_hash = u.hash)"#,
            &hashes as &[&[u8]],
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|hash| <[u8; 32]>::try_from(hash.as_slice()).ok())
            .collect())
    }

    /// Libraries deleted more than `days` days ago, to purge.
    pub async fn libraries_deleted_before(
        &self,
        days: i32,
    ) -> Result<Vec<LibraryId>, DatabaseError> {
        Ok(sqlx::query_scalar!(
            "SELECT id FROM libraries
             WHERE deleted_at IS NOT NULL AND deleted_at < now() - make_interval(days => $1)",
            days,
        )
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(LibraryId::new)
        .collect())
    }
}
