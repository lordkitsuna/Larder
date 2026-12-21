//! A library as it was after any change (D-003, D-025): its list of changes,
//! the tree at a change, and restoring from it.
//!
//! The tree after change `seq` is every row that started at or before it and
//! had not ended by then: live rows with `valid_from <= seq`, and history rows
//! with `valid_from <= seq < valid_to`.

use larder_core::EntryName;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::files::SubtreeEntry;
use crate::tree::EntryRecord;
use crate::tree::OnConflict;
use crate::tree::TreeError;
use crate::tree::begin_change;
use crate::tree::free_name;

/// One change of a library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRecord {
    pub seq: i64,
    /// Seconds since 1970.
    pub created_at: i64,
    /// Display name (or username) of who made it; `None` if the account is gone.
    pub author: Option<String>,
    pub description: String,
}

impl Database {
    /// The library's changes from `since` on, newest first: at most `limit`,
    /// all before change `before` and made before `until` (seconds since
    /// 1970) if given, and with `name` (an `ILIKE` pattern, `\` escaping)
    /// only those that made, changed or removed an entry so named (D-061).
    pub async fn list_changes(
        &self,
        library_id: LibraryId,
        since: i64,
        before: Option<i64>,
        until: Option<i64>,
        name: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ChangeRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT c.seq, c.description,
                      extract(epoch FROM c.created_at)::bigint AS "created_at!",
                      COALESCE(NULLIF(u.display_name, ''), u.username) AS "author?"
               FROM library_changes c
               LEFT JOIN users u ON u.id = c.author_id
               WHERE c.library_id = $1 AND ($2::bigint IS NULL OR c.seq < $2) AND c.seq >= $4
                 AND ($5::bigint IS NULL OR c.created_at < to_timestamp($5))
                 AND ($6::text IS NULL OR c.seq IN (
                     SELECT e.valid_from FROM entries e
                     WHERE e.library_id = $1 AND e.name ILIKE $6 ESCAPE '\'
                     UNION
                     SELECT h.valid_from FROM entry_history h
                     WHERE h.library_id = $1 AND h.name ILIKE $6 ESCAPE '\'
                     UNION
                     SELECT h.valid_to FROM entry_history h
                     WHERE h.library_id = $1 AND h.name ILIKE $6 ESCAPE '\'))
               ORDER BY c.seq DESC
               LIMIT $3"#,
            library_id.get(),
            before,
            limit,
            since,
            until,
            name,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ChangeRecord {
                seq: row.seq,
                created_at: row.created_at,
                author: row.author,
                description: row.description,
            })
            .collect())
    }

    /// The change `seq` of the library, if it has one.
    pub async fn change(
        &self,
        library_id: LibraryId,
        seq: i64,
    ) -> Result<Option<ChangeRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT c.seq, c.description,
                      extract(epoch FROM c.created_at)::bigint AS "created_at!",
                      COALESCE(NULLIF(u.display_name, ''), u.username) AS "author?"
               FROM library_changes c
               LEFT JOIN users u ON u.id = c.author_id
               WHERE c.library_id = $1 AND c.seq = $2"#,
            library_id.get(),
            seq,
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| ChangeRecord {
            seq: row.seq,
            created_at: row.created_at,
            author: row.author,
            description: row.description,
        }))
    }

    /// The entry at `path` in the tree after change `seq`, if every step
    /// existed then.
    pub async fn resolve_path_at(
        &self,
        library_id: LibraryId,
        seq: i64,
        path: &[EntryName],
    ) -> Result<Option<EntryRecord>, DatabaseError> {
        let names: Vec<&str> = path.iter().map(EntryName::as_str).collect();
        let row = sqlx::query!(
            r#"WITH RECURSIVE walk (node_id, is_folder, name, valid_from, file_version_id, depth) AS (
                   SELECT r.node_id, true, ''::text, r.valid_from, NULL::bigint, 0
                   FROM entries r JOIN libraries l ON l.id = r.library_id
                   WHERE r.library_id = $1 AND r.node_id = l.root_node_id
                     AND l.deleted_at IS NULL AND l.head_seq >= $2
                   UNION ALL
                   SELECT s.node_id, s.is_folder, s.name, s.valid_from, s.file_version_id,
                          w.depth + 1
                   FROM walk w CROSS JOIN LATERAL (
                       SELECT e.node_id, e.is_folder, e.name, e.valid_from, e.file_version_id
                       FROM entries e
                       WHERE e.library_id = $1 AND e.parent_node_id = w.node_id
                         AND e.name = ($3::text[])[w.depth + 1] AND e.valid_from <= $2
                       UNION ALL
                       SELECT h.node_id, h.is_folder, h.name, h.valid_from, h.file_version_id
                       FROM entry_history h
                       WHERE h.library_id = $1 AND h.parent_node_id = w.node_id
                         AND h.name = ($3::text[])[w.depth + 1]
                         AND h.valid_from <= $2 AND h.valid_to > $2
                   ) s
                   WHERE w.depth < cardinality($3::text[]) AND w.is_folder
               )
               SELECT w.node_id AS "node_id!", w.name AS "name!", w.is_folder AS "is_folder!",
                      w.valid_from AS "valid_from!", w.file_version_id,
                      extract(epoch FROM c.created_at)::bigint AS "changed_at!",
                      v.size AS "size?"
               FROM walk w
               JOIN library_changes c ON c.library_id = $1 AND c.seq = w.valid_from
               LEFT JOIN file_versions v ON v.id = w.file_version_id
               WHERE w.depth = cardinality($3::text[])"#,
            library_id.get(),
            seq,
            &names as &[&str],
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| EntryRecord {
            node_id: NodeId::new(row.node_id),
            name: row.name,
            is_folder: row.is_folder,
            changed_seq: row.valid_from,
            changed_at: row.changed_at,
            file_version_id: row.file_version_id,
            size: row.size,
        }))
    }

    /// The children of the folder `folder` after change `seq`, by name.
    pub async fn list_folder_at(
        &self,
        library_id: LibraryId,
        seq: i64,
        folder: NodeId,
    ) -> Result<Vec<EntryRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"WITH children AS (
                   SELECT node_id, name, is_folder, valid_from, file_version_id FROM entries
                   WHERE library_id = $1 AND parent_node_id = $3 AND valid_from <= $2
                   UNION ALL
                   SELECT node_id, name, is_folder, valid_from, file_version_id FROM entry_history
                   WHERE library_id = $1 AND parent_node_id = $3
                     AND valid_from <= $2 AND valid_to > $2
               )
               SELECT s.node_id AS "node_id!", s.name AS "name!", s.is_folder AS "is_folder!",
                      s.valid_from AS "valid_from!", s.file_version_id,
                      extract(epoch FROM c.created_at)::bigint AS "changed_at!",
                      v.size AS "size?"
               FROM children s
               JOIN library_changes c ON c.library_id = $1 AND c.seq = s.valid_from
               LEFT JOIN file_versions v ON v.id = s.file_version_id
               ORDER BY s.name"#,
            library_id.get(),
            seq,
            folder.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| EntryRecord {
                node_id: NodeId::new(row.node_id),
                name: row.name,
                is_folder: row.is_folder,
                changed_seq: row.valid_from,
                changed_at: row.changed_at,
                file_version_id: row.file_version_id,
                size: row.size,
            })
            .collect())
    }

    /// The entries `roots` and everything below them after change `seq`,
    /// parents before their children (like [`Database::subtree`]).
    pub async fn subtree_at(
        &self,
        library_id: LibraryId,
        seq: i64,
        roots: &[NodeId],
    ) -> Result<Vec<SubtreeEntry>, DatabaseError> {
        let roots: Vec<i64> = roots.iter().map(|node| node.get()).collect();
        let rows = sqlx::query!(
            r#"WITH RECURSIVE tree (node_id, path, is_folder, file_version_id, valid_from) AS (
                   SELECT s.node_id, s.name, s.is_folder, s.file_version_id, s.valid_from
                   FROM (
                       SELECT node_id, name, is_folder, file_version_id, valid_from FROM entries
                       WHERE library_id = $1 AND node_id = ANY($3) AND parent_node_id IS NOT NULL
                         AND valid_from <= $2
                       UNION ALL
                       SELECT node_id, name, is_folder, file_version_id, valid_from
                       FROM entry_history
                       WHERE library_id = $1 AND node_id = ANY($3) AND parent_node_id IS NOT NULL
                         AND valid_from <= $2 AND valid_to > $2
                   ) s
                   UNION ALL
                   SELECT s.node_id, t.path || '/' || s.name, s.is_folder, s.file_version_id,
                          s.valid_from
                   FROM tree t CROSS JOIN LATERAL (
                       SELECT node_id, name, is_folder, file_version_id, valid_from FROM entries
                       WHERE library_id = $1 AND parent_node_id = t.node_id AND valid_from <= $2
                       UNION ALL
                       SELECT node_id, name, is_folder, file_version_id, valid_from
                       FROM entry_history
                       WHERE library_id = $1 AND parent_node_id = t.node_id
                         AND valid_from <= $2 AND valid_to > $2
                   ) s
                   WHERE t.is_folder
               )
               SELECT t.path AS "path!", t.is_folder AS "is_folder!", t.file_version_id,
                      v.size AS "size?",
                      extract(epoch FROM ch.created_at)::bigint AS "changed_at!"
               FROM tree t
               JOIN library_changes ch ON ch.library_id = $1 AND ch.seq = t.valid_from
               LEFT JOIN file_versions v ON v.id = t.file_version_id
               ORDER BY t.path COLLATE "C""#,
            library_id.get(),
            seq,
            &roots,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SubtreeEntry {
                path: row.path,
                is_folder: row.is_folder,
                file_version_id: row.file_version_id,
                size: row.size,
                changed_at: row.changed_at,
            })
            .collect())
    }

    /// Restores the entry `node_id` as it was after change `seq`, as one
    /// change. A file that is live now gets that content back where it is now
    /// (nothing happens if it is unchanged). Anything else is copied from the
    /// snapshot, with everything below it, into the folder it was in if that
    /// is live now, else into the root, under a numbered name if its own is
    /// taken; a file that is not live keeps its node, so its history goes on,
    /// and a folder's copy gets new nodes. Returns the folder the entry is in
    /// and its name there.
    pub async fn restore_from_snapshot(
        &self,
        library_id: LibraryId,
        seq: i64,
        node_id: NodeId,
        author_id: UserId,
    ) -> Result<(NodeId, EntryName), TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        // Lock the library first; the description is set once the name is known.
        let change = begin_change(&mut transaction, library_id, author_id, "Restored").await?;
        let item = sqlx::query!(
            r#"WITH item AS (
                   SELECT parent_node_id, name, is_folder, file_version_id FROM entries
                   WHERE library_id = $1 AND node_id = $2 AND valid_from <= $3
                   UNION ALL
                   SELECT parent_node_id, name, is_folder, file_version_id FROM entry_history
                   WHERE library_id = $1 AND node_id = $2 AND valid_from <= $3 AND valid_to > $3
               )
               SELECT i.parent_node_id AS "parent!", i.name AS "name!", i.is_folder AS "is_folder!",
                      i.file_version_id,
                      live.parent_node_id AS "live_parent?", live.name AS "live_name?",
                      live.file_version_id AS "live_version?",
                      live.node_id IS NOT NULL AS "is_live!",
                      EXISTS (SELECT 1 FROM entries p WHERE p.library_id = $1
                              AND p.node_id = i.parent_node_id AND p.is_folder) AS "parent_live!",
                      (SELECT node_id FROM entries r WHERE r.library_id = $1
                       AND r.parent_node_id IS NULL) AS "root!"
               FROM item i
               LEFT JOIN entries live ON live.library_id = $1 AND live.node_id = $2
               WHERE i.parent_node_id IS NOT NULL AND $3 < $4"#,
            library_id.get(),
            node_id.get(),
            seq,
            change,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(TreeError::NotFound)?;
        let wanted: EntryName = item.name.parse().map_err(|_| TreeError::NotFound)?;

        // A live file: its content as it was, in place.
        if let (false, true, Some(parent), Some(name)) = (
            item.is_folder,
            item.is_live,
            item.live_parent,
            item.live_name,
        ) {
            let name: EntryName = name.parse().map_err(|_| TreeError::NotFound)?;
            if item.live_version == item.file_version_id {
                // Nothing to do: the change taken above is not kept.
                return Ok((NodeId::new(parent), name));
            }
            describe(
                &mut transaction,
                library_id,
                change,
                &format!("Restored \"{name}\" from a snapshot"),
            )
            .await?;
            sqlx::query!(
                "WITH old AS (
                     SELECT * FROM entries WHERE library_id = $1 AND node_id = $2
                 ), history AS (
                     INSERT INTO entry_history (library_id, node_id, parent_node_id, name,
                                                is_folder, file_version_id, valid_from, valid_to)
                     SELECT library_id, node_id, parent_node_id, name, is_folder,
                            file_version_id, valid_from, $4
                     FROM old
                 )
                 UPDATE entries SET file_version_id = $3, valid_from = $4
                 WHERE library_id = $1 AND node_id = $2",
                library_id.get(),
                node_id.get(),
                item.file_version_id,
                change,
            )
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await.map_err(DatabaseError::from)?;
            return Ok((NodeId::new(parent), name));
        }

        let target = NodeId::new(if item.parent_live {
            item.parent
        } else {
            item.root
        });
        let name = free_name(
            &mut transaction,
            library_id,
            target,
            &wanted,
            item.is_folder,
            OnConflict::Number,
        )
        .await?;
        describe(
            &mut transaction,
            library_id,
            change,
            &format!("Restored \"{name}\" from a snapshot"),
        )
        .await?;
        if item.is_folder {
            // As `copy_entries` does, from the snapshot's rows.
            sqlx::query!(
                "WITH RECURSIVE tree (node_id, parent_node_id, name, is_folder, file_version_id) AS (
                     SELECT $2::bigint, NULL::bigint, ''::text, true, NULL::bigint
                     UNION ALL
                     SELECT s.node_id, s.parent_node_id, s.name, s.is_folder, s.file_version_id
                     FROM tree t CROSS JOIN LATERAL (
                         SELECT node_id, parent_node_id, name, is_folder, file_version_id
                         FROM entries
                         WHERE library_id = $1 AND parent_node_id = t.node_id AND valid_from <= $3
                         UNION ALL
                         SELECT node_id, parent_node_id, name, is_folder, file_version_id
                         FROM entry_history
                         WHERE library_id = $1 AND parent_node_id = t.node_id
                           AND valid_from <= $3 AND valid_to > $3
                     ) s
                     WHERE t.is_folder
                 ), mapped AS MATERIALIZED (
                     SELECT tree.*, nextval('node_ids') AS new_id FROM tree
                 )
                 INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder,
                                      file_version_id, valid_from)
                 SELECT $1, m.new_id,
                        CASE WHEN m.node_id = $2 THEN $4::bigint ELSE p.new_id END,
                        CASE WHEN m.node_id = $2 THEN $5::text ELSE m.name END,
                        m.is_folder, m.file_version_id, $6
                 FROM mapped m LEFT JOIN mapped p ON p.node_id = m.parent_node_id",
                library_id.get(),
                node_id.get(),
                seq,
                target.get(),
                name.as_str(),
                change,
            )
            .execute(&mut *transaction)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder,
                                      file_version_id, valid_from)
                 VALUES ($1, $2, $3, $4, false, $5, $6)",
                library_id.get(),
                node_id.get(),
                target.get(),
                name.as_str(),
                item.file_version_id,
                change,
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok((target, name))
    }

    /// Makes the whole library as it was after change `seq`, as one new
    /// change: entries made or changed since go to history (made ones show in
    /// the trash), and the rows that were live then come back with their
    /// nodes; entries that are as they were stay untouched. Returns whether anything changed; if not, no change is made.
    pub async fn restore_library(
        &self,
        library_id: LibraryId,
        seq: i64,
        author_id: UserId,
    ) -> Result<bool, TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        let change = begin_change(&mut transaction, library_id, author_id, "Restored").await?;
        let description = sqlx::query_scalar!(
            "SELECT description FROM library_changes
             WHERE library_id = $1 AND seq = $2 AND seq < $3",
            library_id.get(),
            seq,
            change,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(TreeError::NotFound)?;
        // A live row that started at or before `seq` was live then too. Of
        // the others, those that differ from the node's row then (or whose
        // node did not exist then) go to history first; they started after
        // `seq`, so they are not part of the snapshot. That leaves only
        // snapshot rows live, so the inserts never meet a taken name.
        let removed = sqlx::query!(
            "WITH moved AS (
                 DELETE FROM entries e
                 WHERE e.library_id = $1 AND e.valid_from > $2 AND NOT EXISTS (
                     SELECT 1 FROM entry_history h
                     WHERE h.library_id = $1 AND h.node_id = e.node_id
                       AND h.valid_from <= $2 AND h.valid_to > $2
                       AND h.parent_node_id IS NOT DISTINCT FROM e.parent_node_id
                       AND h.name = e.name AND h.is_folder = e.is_folder
                       AND h.file_version_id IS NOT DISTINCT FROM e.file_version_id)
                 RETURNING e.*
             )
             INSERT INTO entry_history (library_id, node_id, parent_node_id, name, is_folder,
                                        file_version_id, valid_from, valid_to)
             SELECT library_id, node_id, parent_node_id, name, is_folder, file_version_id,
                    valid_from, $3
             FROM moved",
            library_id.get(),
            seq,
            change,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        let added = sqlx::query!(
            "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder,
                                  file_version_id, valid_from)
             SELECT h.library_id, h.node_id, h.parent_node_id, h.name, h.is_folder,
                    h.file_version_id, $3
             FROM entry_history h
             WHERE h.library_id = $1 AND h.valid_from <= $2 AND h.valid_to > $2
               AND NOT EXISTS (SELECT 1 FROM entries e
                               WHERE e.library_id = $1 AND e.node_id = h.node_id)",
            library_id.get(),
            seq,
            change,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if removed == 0 && added == 0 {
            // Already as it was: the change taken above is not kept.
            return Ok(false);
        }
        describe(
            &mut transaction,
            library_id,
            change,
            &format!("Restored the library to how it was after \"{description}\""),
        )
        .await?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(true)
    }
}

async fn describe(
    connection: &mut sqlx::PgConnection,
    library_id: LibraryId,
    seq: i64,
    description: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE library_changes SET description = $3 WHERE library_id = $1 AND seq = $2",
        library_id.get(),
        seq,
        description,
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// What a change did to one entry (D-061).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemChange {
    Added,
    Deleted,
    /// Same place, new name.
    Renamed,
    /// Another folder (maybe a new name too).
    Moved,
    /// New content.
    Changed,
}

/// An entry a change made, changed or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedItem {
    pub change: ItemChange,
    /// Its name after the change; before it for deletions.
    pub name: String,
    /// Its name before, when renamed or moved.
    pub old_name: Option<String>,
    pub is_folder: bool,
}

impl Database {
    /// The entries change `seq` added, deleted, renamed, moved or changed,
    /// folders first then by name, at most `limit`: what is inside an
    /// added or deleted folder is left out (it came or went with it).
    pub async fn change_items(
        &self,
        library_id: LibraryId,
        seq: i64,
        limit: i64,
    ) -> Result<Vec<ChangedItem>, DatabaseError> {
        let rows = sqlx::query!(
            r#"WITH new AS (
                   SELECT node_id, parent_node_id, name, is_folder, file_version_id
                   FROM entries WHERE library_id = $1 AND valid_from = $2
                   UNION ALL
                   SELECT node_id, parent_node_id, name, is_folder, file_version_id
                   FROM entry_history WHERE library_id = $1 AND valid_from = $2
               ), old AS (
                   SELECT node_id, parent_node_id, name, is_folder, file_version_id
                   FROM entry_history WHERE library_id = $1 AND valid_to = $2
               ), items AS (
                   SELECT coalesce(n.node_id, o.node_id) AS node,
                          coalesce(n.parent_node_id, o.parent_node_id) AS parent,
                          n.node_id IS NOT NULL AS is_new, o.node_id IS NOT NULL AS was,
                          coalesce(n.name, o.name) AS name, o.name AS old_name,
                          coalesce(n.is_folder, o.is_folder) AS is_folder,
                          n.parent_node_id IS DISTINCT FROM o.parent_node_id AS moved,
                          n.file_version_id IS DISTINCT FROM o.file_version_id AS rewritten
                   FROM new n FULL JOIN old o ON o.node_id = n.node_id
               )
               SELECT i.is_new AS "is_new!", i.was AS "was!", i.name AS "name!",
                      i.old_name AS "old_name?", i.is_folder AS "is_folder!", i.moved AS "moved!",
                      i.rewritten AS "rewritten!"
               FROM items i
               WHERE i.parent IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM items p
                                 WHERE p.node = i.parent AND p.is_new <> p.was)
                 AND (i.is_new <> i.was OR i.moved OR i.rewritten OR i.name <> i.old_name)
               ORDER BY i.is_folder DESC, lower(i.name), i.name
               LIMIT $3"#,
            library_id.get(),
            seq,
            limit,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let change = match (row.was, row.is_new) {
                    (false, _) => ItemChange::Added,
                    (_, false) => ItemChange::Deleted,
                    _ if row.moved => ItemChange::Moved,
                    _ if row.old_name.as_deref() != Some(row.name.as_str()) => ItemChange::Renamed,
                    _ => ItemChange::Changed,
                };
                let renamed = matches!(change, ItemChange::Moved | ItemChange::Renamed)
                    && row.old_name.as_deref() != Some(row.name.as_str());
                ChangedItem {
                    change,
                    old_name: row.old_name.filter(|_| renamed),
                    name: row.name,
                    is_folder: row.is_folder,
                }
            })
            .collect())
    }
}
