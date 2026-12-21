//! Name search across what a user can open (D-058).

use larder_core::LibraryId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;

/// An entry whose name matched, as the user reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// The library, or the folder share, it is reached through.
    pub scope: LibraryId,
    /// The library's name, or the shared folder's.
    pub scope_name: String,
    /// Reached through a folder share, not a whole library.
    pub folder_share: bool,
    /// The names from the scope's top folder down to the entry.
    pub path: Vec<String>,
    pub is_folder: bool,
    pub size: Option<i64>,
    /// When it last changed, in seconds since 1970.
    pub changed_at: i64,
}

impl Database {
    /// Entries `user` can open whose names match `pattern` (an `ILIKE`
    /// pattern, `\` escaping), at most `limit`; names equal to `exact`
    /// first, then shorter names first. Encrypted libraries are left out:
    /// their names are sealed. Through a library shared whole and a folder
    /// share at once, an entry is found through the library.
    pub async fn search_names(
        &self,
        user: UserId,
        pattern: &str,
        exact: &str,
        limit: i64,
    ) -> Result<Vec<SearchHit>, DatabaseError> {
        let rows = sqlx::query!(
            r#"WITH RECURSIVE scopes AS (
                   SELECT l.id AS scope_id, l.id AS library_id, l.root_node_id AS top,
                          l.name AS scope_name, true AS whole
                   FROM libraries l
                   WHERE l.deleted_at IS NULL AND NOT l.encrypted
                     AND (l.owner_id = $1
                          OR EXISTS (SELECT 1 FROM library_shares s
                                     WHERE s.library_id = l.id AND s.user_id = $1)
                          OR EXISTS (SELECT 1 FROM group_library_shares g
                                     JOIN group_members m ON m.group_id = g.group_id AND m.user_id = $1
                                     WHERE g.library_id = l.id)
                          OR EXISTS (SELECT 1 FROM library_public_shares a WHERE a.library_id = l.id))
                   UNION ALL
                   SELECT s.id, s.library_id, s.node_id, f.name, false
                   FROM folder_shares s
                   JOIN libraries l ON l.id = s.library_id AND l.deleted_at IS NULL AND NOT l.encrypted
                   JOIN entries f ON f.library_id = s.library_id AND f.node_id = s.node_id
                   WHERE s.user_id = $1
                      OR s.group_id IN (SELECT m.group_id FROM group_members m WHERE m.user_id = $1)
               ), hits AS (
                   SELECT e.library_id, e.node_id, e.parent_node_id, e.name, e.is_folder,
                          e.file_version_id, e.valid_from
                   FROM entries e
                   WHERE e.name ILIKE $2 ESCAPE '\' AND e.parent_node_id IS NOT NULL
                     AND e.library_id IN (SELECT library_id FROM scopes)
                   ORDER BY lower(e.name) = lower($3) DESC, length(e.name), lower(e.name)
                   LIMIT $4
               ), up AS (
                   -- Each hit's ancestors: `at` is the folder above `names`.
                   SELECT h.library_id, h.node_id AS hit, h.parent_node_id AS at, ARRAY[h.name] AS names
                   FROM hits h
                   UNION ALL
                   SELECT u.library_id, u.hit, p.parent_node_id, p.name || u.names
                   FROM up u
                   JOIN entries p ON p.library_id = u.library_id AND p.node_id = u.at
                   WHERE p.parent_node_id IS NOT NULL
               ), found AS (
                   SELECT DISTINCT ON (u.library_id, u.hit)
                          s.scope_id, s.scope_name, s.whole, u.library_id, u.hit, u.names
                   FROM up u
                   JOIN scopes s ON s.library_id = u.library_id AND s.top = u.at
                   ORDER BY u.library_id, u.hit, s.whole DESC
               )
               SELECT f.scope_id AS "scope_id!", f.scope_name AS "scope_name!", f.whole AS "whole!",
                      f.names AS "names!", h.is_folder AS "is_folder!", v.size AS "size?",
                      extract(epoch FROM c.created_at)::bigint AS "changed_at!"
               FROM found f
               JOIN hits h ON h.library_id = f.library_id AND h.node_id = f.hit
               JOIN library_changes c ON c.library_id = h.library_id AND c.seq = h.valid_from
               LEFT JOIN file_versions v ON v.id = h.file_version_id
               ORDER BY lower(h.name) = lower($3) DESC, length(h.name), lower(h.name), f.names"#,
            user.get(),
            pattern,
            exact,
            limit,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SearchHit {
                scope: LibraryId::new(row.scope_id),
                scope_name: row.scope_name,
                folder_share: !row.whole,
                path: row.names,
                is_folder: row.is_folder,
                size: row.size,
                changed_at: row.changed_at,
            })
            .collect())
    }
}
