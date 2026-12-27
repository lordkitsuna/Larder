//! A library's trash: entries whose last change deleted them (D-003), and
//! putting them back.

use larder_core::EntryName;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::tree::OnConflict;
use crate::tree::TreeError;
use crate::tree::begin_change;
use crate::tree::free_name;

/// A deleted entry, the top of what one delete removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashRecord {
    pub node_id: NodeId,
    pub name: String,
    pub is_folder: bool,
    /// Files only: size in bytes.
    pub size: Option<i64>,
    /// The change that deleted it; with `node_id` it names the trash item.
    pub deleted_seq: i64,
    /// Seconds since 1970.
    pub deleted_at: i64,
    /// Display name (or username) of who deleted it; `None` if the account
    /// is gone.
    pub deleted_by: Option<String>,
    /// The folder it was in when it was deleted: names from the root down.
    pub folder: Vec<String>,
}

impl Database {
    /// The library's trash, newest deletes first.
    ///
    /// An item is a history row whose node is not live, from the node's
    /// latest change, whose parent was not deleted by the same change.
    pub async fn list_trash(
        &self,
        library_id: LibraryId,
    ) -> Result<Vec<TrashRecord>, DatabaseError> {
        // The folder path is walked up through the tree as it was just before
        // the delete: rows that started before it and ended with it or later.
        let rows = sqlx::query!(
            r#"WITH RECURSIVE items AS (
                   SELECT h.node_id, h.name, h.is_folder, h.parent_node_id, h.valid_to AS seq,
                          h.file_version_id
                   FROM entry_history h
                   WHERE h.library_id = $1
                     AND NOT EXISTS (SELECT 1 FROM entries e
                                     WHERE e.library_id = $1 AND e.node_id = h.node_id)
                     AND NOT EXISTS (SELECT 1 FROM entry_history later
                                     WHERE later.library_id = $1 AND later.node_id = h.node_id
                                       AND later.valid_to > h.valid_to)
                     -- Restoring the library can end the parent's row and
                     -- start a new one in the same change: that parent stayed.
                     AND NOT EXISTS (SELECT 1 FROM entry_history p
                                     WHERE p.library_id = $1 AND p.node_id = h.parent_node_id
                                       AND p.valid_to = h.valid_to
                                       AND NOT EXISTS (SELECT 1 FROM entries pe
                                                       WHERE pe.library_id = $1
                                                         AND pe.node_id = p.node_id
                                                         AND pe.valid_from = h.valid_to)
                                       AND NOT EXISTS (SELECT 1 FROM entry_history ph
                                                       WHERE ph.library_id = $1
                                                         AND ph.node_id = p.node_id
                                                         AND ph.valid_from = h.valid_to))
               ), up (node_id, seq, at_node, depth, name) AS (
                   SELECT node_id, seq, parent_node_id, 0, NULL::text FROM items
                   UNION ALL
                   SELECT up.node_id, up.seq, s.parent_node_id, up.depth + 1, s.name
                   FROM up CROSS JOIN LATERAL (
                       SELECT e.parent_node_id, e.name FROM entries e
                       WHERE e.library_id = $1 AND e.node_id = up.at_node AND e.valid_from < up.seq
                       UNION ALL
                       SELECT h.parent_node_id, h.name FROM entry_history h
                       WHERE h.library_id = $1 AND h.node_id = up.at_node
                         AND h.valid_from < up.seq AND h.valid_to >= up.seq
                   ) s
                   WHERE up.at_node IS NOT NULL
               ), folders AS (
                   SELECT node_id, seq,
                          array_agg(name ORDER BY depth DESC)
                              FILTER (WHERE name IS NOT NULL AND name <> '') AS names
                   FROM up GROUP BY node_id, seq
               )
               SELECT i.node_id AS "node_id!", i.name AS "name!", i.is_folder AS "is_folder!",
                      i.seq AS "seq!", v.size AS "size?",
                      extract(epoch FROM c.created_at)::bigint AS "deleted_at!",
                      COALESCE(NULLIF(u.display_name, ''), u.username) AS "deleted_by?",
                      f.names AS "folder?"
               FROM items i
               JOIN library_changes c ON c.library_id = $1 AND c.seq = i.seq
               LEFT JOIN users u ON u.id = c.author_id
               LEFT JOIN file_versions v ON v.id = i.file_version_id
               LEFT JOIN folders f ON f.node_id = i.node_id AND f.seq = i.seq
               ORDER BY i.seq DESC, i.name"#,
            library_id.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| TrashRecord {
                node_id: NodeId::new(row.node_id),
                name: row.name,
                is_folder: row.is_folder,
                size: row.size,
                deleted_seq: row.seq,
                deleted_at: row.deleted_at,
                deleted_by: row.deleted_by,
                folder: row.folder.unwrap_or_default(),
            })
            .collect())
    }

    /// Puts the trash item (`node_id` deleted by change `deleted_seq`) back
    /// with everything that delete removed below it: into its old folder if
    /// that is still there, else into the root, under a numbered name if its
    /// own is taken. Returns the folder it went to and the name it got.
    pub async fn restore_from_trash(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
        deleted_seq: i64,
        author_id: UserId,
    ) -> Result<(NodeId, EntryName), TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        // Lock the library first: nothing can restore or recreate the node
        // between the checks and the insert.
        let seq = begin_change(&mut transaction, library_id, author_id, "Restored").await?;
        let item = sqlx::query!(
            r#"SELECT h.name, h.is_folder, h.parent_node_id AS "parent!",
                      EXISTS (SELECT 1 FROM entries p WHERE p.library_id = $1
                              AND p.node_id = h.parent_node_id AND p.is_folder) AS "parent_live!",
                      (SELECT node_id FROM entries r WHERE r.library_id = $1
                       AND r.parent_node_id IS NULL) AS "root!"
               FROM entry_history h
               WHERE h.library_id = $1 AND h.node_id = $2 AND h.valid_to = $3
                 AND h.parent_node_id IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM entries e WHERE e.library_id = $1 AND e.node_id = $2)
                 AND NOT EXISTS (SELECT 1 FROM entry_history later WHERE later.library_id = $1
                                 AND later.node_id = $2 AND later.valid_to > $3)"#,
            library_id.get(),
            node_id.get(),
            deleted_seq,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(TreeError::NotFound)?;
        let target = NodeId::new(if item.parent_live {
            item.parent
        } else {
            item.root
        });
        let wanted: EntryName = item.name.parse().map_err(|_| TreeError::NotFound)?;
        let name = free_name(
            &mut transaction,
            library_id,
            target,
            &wanted,
            item.is_folder,
            OnConflict::Number,
        )
        .await?;
        sqlx::query!(
            "UPDATE library_changes SET description = $3 WHERE library_id = $1 AND seq = $2",
            library_id.get(),
            seq,
            format!("Restored \"{name}\""),
        )
        .execute(&mut *transaction)
        .await?;
        // Everything the same delete removed below the item, with the same
        // node ids; the history rows stay as the record of the past.
        sqlx::query!(
            "WITH RECURSIVE tree AS (
                 SELECT node_id, parent_node_id, name, is_folder, file_version_id
                 FROM entry_history WHERE library_id = $1 AND node_id = $2 AND valid_to = $3
                 UNION ALL
                 SELECT h.node_id, h.parent_node_id, h.name, h.is_folder, h.file_version_id
                 FROM entry_history h JOIN tree t
                   ON h.library_id = $1 AND h.parent_node_id = t.node_id AND h.valid_to = $3
                 WHERE t.is_folder
             )
             INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder,
                                  file_version_id, valid_from)
             SELECT $1, node_id,
                    CASE WHEN node_id = $2 THEN $4 ELSE parent_node_id END,
                    CASE WHEN node_id = $2 THEN $5 ELSE name END,
                    is_folder, file_version_id, $6
             FROM tree",
            library_id.get(),
            node_id.get(),
            deleted_seq,
            target.get(),
            name.as_str(),
            seq,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok((target, name))
    }

    /// The names from the root down to the live entry `node_id` (empty for
    /// the root), if it is live.
    pub async fn path_of(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
    ) -> Result<Option<Vec<String>>, DatabaseError> {
        let names = sqlx::query_scalar!(
            r#"WITH RECURSIVE up (at_node, depth, name) AS (
                   SELECT parent_node_id, 0, name FROM entries
                   WHERE library_id = $1 AND node_id = $2
                   UNION ALL
                   SELECT e.parent_node_id, up.depth + 1, e.name
                   FROM up JOIN entries e ON e.library_id = $1 AND e.node_id = up.at_node
               )
               SELECT array_agg(name ORDER BY depth DESC) FILTER (WHERE name <> '') AS "names?"
               FROM up HAVING count(*) > 0"#,
            library_id.get(),
            node_id.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(names.map(Option::unwrap_or_default))
    }
}
