//! A file's versions over time (D-003): its live row and its history rows.

use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::tree::TreeError;
use crate::tree::begin_change;
use crate::tree::lock_library;

/// One version of a file, from the change that made it current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRecord {
    pub file_version_id: i64,
    pub size: i64,
    /// The change that made it current, when, and who made it (display name
    /// or username; `None` if the account is gone).
    pub seq: i64,
    pub changed_at: i64,
    pub changed_by: Option<String>,
    /// The file's name then.
    pub name: String,
    /// Whether it is the file's version now.
    pub current: bool,
}

impl Database {
    /// The versions of the live file `node_id`, newest first. Renames and
    /// moves keep the version, so rows in a row with the same version are one
    /// entry; a version restored later shows again as of its restore.
    pub async fn file_history(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
    ) -> Result<Vec<VersionRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"WITH rows AS (
                   SELECT file_version_id, valid_from, name, true AS current FROM entries
                   WHERE library_id = $1 AND node_id = $2 AND NOT is_folder
                   UNION ALL
                   SELECT file_version_id, valid_from, name, false FROM entry_history
                   WHERE library_id = $1 AND node_id = $2 AND NOT is_folder
                     AND EXISTS (SELECT 1 FROM entries
                                 WHERE library_id = $1 AND node_id = $2 AND NOT is_folder)
               ), runs AS (
                   SELECT *, file_version_id IS DISTINCT FROM
                                 lag(file_version_id) OVER (ORDER BY valid_from) AS starts
                   FROM rows
               ), numbered AS (
                   SELECT *, sum(starts::int) OVER (ORDER BY valid_from) AS run FROM runs
               )
               SELECT (array_agg(n.file_version_id))[1] AS "file_version_id!",
                      min(n.valid_from) AS "seq!",
                      (array_agg(n.name ORDER BY n.valid_from DESC))[1] AS "name!",
                      bool_or(n.current) AS "current!"
               FROM numbered n GROUP BY n.run ORDER BY min(n.valid_from) DESC"#,
            library_id.get(),
            node_id.get(),
        )
        .fetch_all(self.pool())
        .await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = rows.iter().map(|row| row.file_version_id).collect();
        let seqs: Vec<i64> = rows.iter().map(|row| row.seq).collect();
        let details = sqlx::query!(
            r#"SELECT u.ord AS "ord!", v.size,
                      extract(epoch FROM c.created_at)::bigint AS "changed_at!",
                      COALESCE(NULLIF(a.display_name, ''), a.username) AS "changed_by?"
               FROM unnest($2::bigint[], $3::bigint[]) WITH ORDINALITY AS u (version, seq, ord)
               JOIN file_versions v ON v.id = u.version
               JOIN library_changes c ON c.library_id = $1 AND c.seq = u.seq
               LEFT JOIN users a ON a.id = c.author_id
               ORDER BY u.ord"#,
            library_id.get(),
            &ids,
            &seqs,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .zip(details)
            .map(|(row, detail)| VersionRecord {
                file_version_id: row.file_version_id,
                size: detail.size,
                seq: row.seq,
                changed_at: detail.changed_at,
                changed_by: detail.changed_by,
                name: row.name,
                current: row.current,
            })
            .collect())
    }

    /// Whether `file_version_id` is a version the file `node_id` has had.
    pub async fn had_version(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
        file_version_id: i64,
    ) -> Result<bool, DatabaseError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM entries
                   WHERE library_id = $1 AND node_id = $2 AND file_version_id = $3
                   UNION ALL
                   SELECT 1 FROM entry_history
                   WHERE library_id = $1 AND node_id = $2 AND file_version_id = $3
               ) AS "had!""#,
            library_id.get(),
            node_id.get(),
            file_version_id,
        )
        .fetch_one(self.pool())
        .await?)
    }

    /// Makes an earlier version of the live file `node_id` its current one,
    /// as one change; the version it replaces goes to history. Does nothing if
    /// it already is current.
    pub async fn restore_version(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
        file_version_id: i64,
        author_id: UserId,
    ) -> Result<(), TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        lock_library(&mut transaction, library_id).await?;
        let live = sqlx::query!(
            "SELECT name, file_version_id FROM entries
             WHERE library_id = $1 AND node_id = $2 AND NOT is_folder",
            library_id.get(),
            node_id.get(),
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(TreeError::NotFound)?;
        if live.file_version_id == Some(file_version_id) {
            return Ok(());
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM entry_history
                              WHERE library_id = $1 AND node_id = $2 AND file_version_id = $3)
               AS "known!""#,
            library_id.get(),
            node_id.get(),
            file_version_id,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if !known {
            return Err(TreeError::NotFound);
        }
        let seq = begin_change(
            &mut transaction,
            library_id,
            author_id,
            &format!("Restored an earlier version of \"{}\"", live.name),
        )
        .await?;
        sqlx::query!(
            "WITH old AS (
                 SELECT * FROM entries WHERE library_id = $1 AND node_id = $2
             ), history AS (
                 INSERT INTO entry_history (library_id, node_id, parent_node_id, name, is_folder,
                                            file_version_id, valid_from, valid_to)
                 SELECT library_id, node_id, parent_node_id, name, is_folder, file_version_id,
                        valid_from, $4
                 FROM old
             )
             UPDATE entries SET file_version_id = $3, valid_from = $4
             WHERE library_id = $1 AND node_id = $2",
            library_id.get(),
            node_id.get(),
            file_version_id,
            seq,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(())
    }
}
