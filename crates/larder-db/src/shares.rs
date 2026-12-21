//! Libraries shared with users (D-031), and the access check every library
//! operation starts with, which also counts shares with the user's groups
//! (D-032).

use larder_core::Access;
use larder_core::LibraryId;
use larder_core::Permission;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::libraries::LibraryRecord;
use crate::libraries::library_record;
use crate::users::UserRecord;
use crate::users::user_record;

/// A user a library is shared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareRecord {
    pub user: UserRecord,
    pub permission: Permission,
}

/// A library shared with the user asking, and who shared it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedLibrary {
    pub library: LibraryRecord,
    pub owner: UserRecord,
    pub permission: Permission,
}

/// The stored permission; the CHECK constraint admits only these.
fn permission(text: &str) -> Permission {
    Permission::parse(text).expect("the permission CHECK constraint admits only r and rw")
}

impl Database {
    /// The live library `id` and what `user` may do with it; `None` if they
    /// may not see it at all.
    pub async fn library_access(
        &self,
        id: LibraryId,
        user: UserId,
    ) -> Result<Option<(LibraryRecord, Access)>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT l.id, l.owner_id, l.name, l.head_seq, l.root_node_id, l.history_days,
                      extract(epoch FROM l.updated_at)::bigint AS "updated_at!",
                      -- The best of the user's own share, their groups' and
                      -- the one with everyone ('rw' sorts after 'r').
                      (SELECT max(p.permission) FROM (
                           SELECT s.permission FROM library_shares s
                           WHERE s.library_id = l.id AND s.user_id = $2
                           UNION ALL
                           SELECT g.permission FROM group_library_shares g
                           JOIN group_members m ON m.group_id = g.group_id AND m.user_id = $2
                           WHERE g.library_id = l.id
                           UNION ALL
                           SELECT a.permission FROM library_public_shares a
                           WHERE a.library_id = l.id
                       ) p) AS "permission?"
               FROM libraries l
               WHERE l.id = $1 AND l.deleted_at IS NULL"#,
            id.get(),
            user.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.and_then(|row| {
            let access = if row.owner_id == user.get() {
                Access::Owner
            } else {
                permission(row.permission.as_deref()?).access()
            };
            let library = library_record(
                row.id,
                row.owner_id,
                &row.name,
                row.head_seq,
                row.root_node_id,
                row.updated_at,
                row.history_days,
            );
            Some((library, access))
        }))
    }

    /// Shares the library with `user`, or changes the permission of its
    /// share.
    pub async fn share_library(
        &self,
        library: LibraryId,
        user: UserId,
        permission: Permission,
    ) -> Result<(), DatabaseError> {
        sqlx::query!(
            "INSERT INTO library_shares (library_id, user_id, permission) VALUES ($1, $2, $3)
             ON CONFLICT (library_id, user_id) DO UPDATE SET permission = EXCLUDED.permission",
            library.get(),
            user.get(),
            permission.as_str(),
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Ends the library's share with `user`; whether there was one.
    pub async fn unshare_library(
        &self,
        library: LibraryId,
        user: UserId,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "DELETE FROM library_shares WHERE library_id = $1 AND user_id = $2",
            library.get(),
            user.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// The users the library is shared with, by username.
    pub async fn library_shares(
        &self,
        library: LibraryId,
    ) -> Result<Vec<ShareRecord>, DatabaseError> {
        let rows = sqlx::query!(
            "SELECT u.id, u.username, u.display_name, u.is_admin, s.permission
             FROM library_shares s JOIN users u ON u.id = s.user_id
             WHERE s.library_id = $1
             ORDER BY u.username",
            library.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ShareRecord {
                user: user_record(row.id, &row.username, row.display_name, row.is_admin),
                permission: permission(&row.permission),
            })
            .collect())
    }

    /// The live libraries shared with `user`, by name.
    pub async fn libraries_shared_with(
        &self,
        user: UserId,
    ) -> Result<Vec<SharedLibrary>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT l.id, l.owner_id, l.name, l.head_seq, l.root_node_id, l.history_days,
                      extract(epoch FROM l.updated_at)::bigint AS "updated_at!",
                      s.permission, u.username, u.display_name, u.is_admin
               FROM library_shares s
               JOIN libraries l ON l.id = s.library_id
               JOIN users u ON u.id = l.owner_id
               WHERE s.user_id = $1 AND l.deleted_at IS NULL
               ORDER BY l.name, u.username"#,
            user.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SharedLibrary {
                library: library_record(
                    row.id,
                    row.owner_id,
                    &row.name,
                    row.head_seq,
                    row.root_node_id,
                    row.updated_at,
                    row.history_days,
                ),
                owner: user_record(row.owner_id, &row.username, row.display_name, row.is_admin),
                permission: permission(&row.permission),
            })
            .collect())
    }

    /// Up to `limit` users other than `except` whose username or display
    /// name starts with `prefix` (any case), by username: for choosing whom
    /// to share with.
    pub async fn find_users(
        &self,
        prefix: &str,
        except: UserId,
        limit: i64,
    ) -> Result<Vec<UserRecord>, DatabaseError> {
        let escaped: String = prefix
            .chars()
            .flat_map(|c| match c {
                '\\' | '%' | '_' => vec!['\\', c],
                c => vec![c],
            })
            .collect();
        let pattern = format!("{escaped}%");
        let rows = sqlx::query!(
            r"SELECT id, username, display_name, is_admin FROM users
              WHERE id <> $1 AND (username ILIKE $2 OR display_name ILIKE $2)
              ORDER BY username LIMIT $3",
            except.get(),
            pattern,
            limit,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| user_record(row.id, &row.username, row.display_name, row.is_admin))
            .collect())
    }
}
