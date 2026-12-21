//! Retention (D-022, D-027): deleted entries leave after 30 days, and history
//! rows that ended more than `history_days` ago are pruned, except the row
//! that keeps a live file's previous version. A library whose
//! `history_days` is NULL keeps everything.

use larder_core::LibraryId;

use crate::database::Database;
use crate::database::DatabaseError;

/// Days deleted entries stay in the trash.
pub const TRASH_DAYS: i32 = 30;

/// What retention removed from one library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pruned {
    /// History rows of entries deleted more than [`TRASH_DAYS`] ago.
    pub trash_rows: u64,
    /// Older history rows of entries that still exist (or are in the trash).
    pub history_rows: u64,
}

impl Database {
    /// Libraries whose history is limited, for the retention job.
    pub async fn libraries_with_retention(&self) -> Result<Vec<LibraryId>, DatabaseError> {
        Ok(sqlx::query_scalar!(
            "SELECT id FROM libraries WHERE history_days IS NOT NULL AND deleted_at IS NULL
             ORDER BY id"
        )
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(LibraryId::new)
        .collect())
    }

    /// The oldest change of the library whose snapshot is still whole: 0 if
    /// it keeps everything or has no change older than its history period.
    pub async fn oldest_snapshot(&self, library_id: LibraryId) -> Result<i64, DatabaseError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT COALESCE(max(c.seq), 0) AS "seq!"
               FROM libraries l
               JOIN library_changes c ON c.library_id = l.id
               WHERE l.id = $1 AND l.history_days IS NOT NULL
                 AND c.created_at <= now() - make_interval(days => l.history_days)"#,
            library_id.get(),
        )
        .fetch_one(self.pool())
        .await?)
    }

    /// Applies the library's retention rules, in one transaction that holds
    /// the library's lock (so no change or restore runs meanwhile).
    pub async fn apply_retention(&self, library_id: LibraryId) -> Result<Pruned, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        // The cutoffs as change numbers: changes at or before them are older
        // than the trash and history periods.
        let Some(cutoffs) = sqlx::query!(
            r#"SELECT
                   COALESCE((SELECT max(seq) FROM library_changes
                             WHERE library_id = l.id
                               AND created_at <= now() - make_interval(days => $2)), 0)
                       AS "trash!",
                   COALESCE((SELECT max(seq) FROM library_changes
                             WHERE library_id = l.id
                               AND created_at <= now() - make_interval(days => l.history_days)), 0)
                       AS "history!"
               FROM libraries l
               WHERE l.id = $1 AND l.history_days IS NOT NULL AND l.deleted_at IS NULL
               FOR UPDATE"#,
            library_id.get(),
            TRASH_DAYS,
        )
        .fetch_optional(&mut *transaction)
        .await?
        else {
            return Ok(Pruned::default());
        };
        // Entries deleted before the trash cutoff: every row of their nodes.
        let trash_rows = sqlx::query!(
            "WITH gone AS (
                 SELECT h.node_id FROM entry_history h
                 WHERE h.library_id = $1
                   AND NOT EXISTS (SELECT 1 FROM entries e
                                   WHERE e.library_id = $1 AND e.node_id = h.node_id)
                 GROUP BY h.node_id
                 HAVING max(h.valid_to) <= $2
             )
             DELETE FROM entry_history h USING gone
             WHERE h.library_id = $1 AND h.node_id = gone.node_id",
            library_id.get(),
            cutoffs.trash,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        // Rows that ended before the history cutoff, except a trash item's
        // last row and the row with a live file's previous version.
        let history_rows = sqlx::query!(
            "DELETE FROM entry_history h
             WHERE h.library_id = $1 AND h.valid_to <= $2
               AND EXISTS (SELECT 1 FROM entry_history later
                           WHERE later.library_id = $1 AND later.node_id = h.node_id
                             AND later.valid_to > h.valid_to
                           UNION ALL
                           SELECT 1 FROM entries e
                           WHERE e.library_id = $1 AND e.node_id = h.node_id)
               AND NOT EXISTS (
                   SELECT 1 FROM entries e
                   WHERE e.library_id = $1 AND e.node_id = h.node_id AND NOT e.is_folder
                     AND h.file_version_id IS DISTINCT FROM e.file_version_id
                     AND NOT EXISTS (
                         SELECT 1 FROM entry_history later
                         WHERE later.library_id = $1 AND later.node_id = h.node_id
                           AND later.valid_to > h.valid_to
                           AND later.file_version_id IS DISTINCT FROM e.file_version_id))",
            library_id.get(),
            cutoffs.history,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await?;
        Ok(Pruned {
            trash_rows,
            history_rows,
        })
    }

    /// Empties the library's trash now (D-057): every history row of its
    /// deleted entries goes, as retention removes them after
    /// [`TRASH_DAYS`], so they leave its snapshots too. Holds the library's
    /// lock, like a change. Returns how many trash items there were.
    pub async fn empty_trash(&self, library_id: LibraryId) -> Result<u64, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let found = sqlx::query_scalar!(
            "SELECT id FROM libraries WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
            library_id.get(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        if found.is_none() {
            return Ok(0);
        }
        let items = sqlx::query_scalar!(
            r#"WITH gone AS (
                   SELECT DISTINCT h.node_id FROM entry_history h
                   WHERE h.library_id = $1
                     AND NOT EXISTS (SELECT 1 FROM entries e
                                     WHERE e.library_id = $1 AND e.node_id = h.node_id)
               ), removed AS (
                   DELETE FROM entry_history h USING gone
                   WHERE h.library_id = $1 AND h.node_id = gone.node_id
                   RETURNING h.node_id
               )
               SELECT count(DISTINCT node_id) AS "count!" FROM removed"#,
            library_id.get(),
        )
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(u64::try_from(items).unwrap_or(0))
    }

    /// Bytes the library's chunk files take: those its current files use,
    /// and those only its history uses. A chunk counts once per library
    /// however many versions use it; chunks recorded before sizes were
    /// stored count at their plain size.
    pub async fn library_space(&self, library_id: LibraryId) -> Result<(i64, i64), DatabaseError> {
        let row = sqlx::query!(
            r#"WITH live AS (
                   SELECT DISTINCT f.chunk_id FROM entries e
                   JOIN file_version_chunks f ON f.file_version_id = e.file_version_id
                   WHERE e.library_id = $1
               ), every AS (
                   SELECT DISTINCT f.chunk_id FROM (
                       SELECT file_version_id FROM entries WHERE library_id = $1
                       UNION
                       SELECT file_version_id FROM entry_history WHERE library_id = $1
                   ) v
                   JOIN file_version_chunks f ON f.file_version_id = v.file_version_id
               )
               SELECT
                   (SELECT COALESCE(sum(COALESCE(c.stored_size, c.size)), 0)::bigint
                    FROM live JOIN chunks c ON c.id = live.chunk_id) AS "current!",
                   (SELECT COALESCE(sum(COALESCE(c.stored_size, c.size)), 0)::bigint
                    FROM every JOIN chunks c ON c.id = every.chunk_id) AS "total!""#,
            library_id.get(),
        )
        .fetch_one(self.pool())
        .await?;
        Ok((row.current, row.total - row.current))
    }

    /// Sets how many days the library keeps history (`None`: everything).
    pub async fn set_history_days(
        &self,
        library_id: LibraryId,
        days: Option<i32>,
    ) -> Result<bool, DatabaseError> {
        Ok(sqlx::query!(
            "UPDATE libraries SET history_days = $2 WHERE id = $1 AND deleted_at IS NULL",
            library_id.get(),
            days,
        )
        .execute(self.pool())
        .await?
        .rows_affected()
            == 1)
    }
}
