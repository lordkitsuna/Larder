//! What administrators see and change about users (D-047).

use std::collections::HashMap;

use larder_core::LibraryId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::users::UserRecord;
use crate::users::user_record;

/// A user as the admin pages list them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminUserRecord {
    pub user: UserRecord,
    /// Seconds since 1970.
    pub created_at: i64,
    /// Bytes; `None` for no quota.
    pub quota: Option<i64>,
    /// Whether two-factor sign-in is on (D-063).
    pub two_factor: bool,
    /// How many groups they own (D-068).
    pub groups_owned: i64,
}

/// A live library as the admin pages list it (D-049).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminLibraryRecord {
    pub id: LibraryId,
    pub name: String,
    pub owner: UserRecord,
    pub encrypted: bool,
    /// Current files.
    pub files: i64,
    /// Bytes of current files, at listed sizes.
    pub size: i64,
    /// Seconds since 1970.
    pub updated_at: i64,
}

/// What the store holds, for the admin pages (D-049).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StorageStats {
    pub users: i64,
    /// Live libraries.
    pub libraries: i64,
    /// Current files in live libraries; copies count each.
    pub files: i64,
    /// Bytes of those files.
    pub file_bytes: i64,
    /// File versions kept, history and trash included; each once.
    pub versions: i64,
    /// Bytes of those versions: what the store would hold without
    /// deduplication.
    pub version_bytes: i64,
    pub chunks: i64,
    /// Bytes of the chunks, each once, before compression.
    pub chunk_bytes: i64,
    /// Bytes of the chunk files.
    pub stored_bytes: i64,
}

/// Bytes sealing adds to each chunk of an encrypted library: listings show
/// sizes without it (D-042), and so does usage.
const SEALING_OVERHEAD: i64 = 40;

impl Database {
    /// Every user, by username.
    pub async fn all_users(&self) -> Result<Vec<AdminUserRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT id, username, display_name, is_admin, quota_bytes,
                      extract(epoch FROM created_at)::bigint AS "created_at!",
                      EXISTS (SELECT 1 FROM user_totp t
                              WHERE t.user_id = users.id AND t.enabled_at IS NOT NULL) AS "two_factor!",
                      (SELECT count(*) FROM group_members g
                       WHERE g.user_id = users.id AND g.role = 'owner') AS "groups_owned!"
               FROM users ORDER BY username"#
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| AdminUserRecord {
                user: user_record(row.id, &row.username, row.display_name, row.is_admin),
                created_at: row.created_at,
                quota: row.quota_bytes,
                two_factor: row.two_factor,
                groups_owned: row.groups_owned,
            })
            .collect())
    }

    /// Bytes of current files in the live libraries each user owns, at the
    /// sizes listings show; users without files are left out.
    pub async fn usage_by_owner(&self) -> Result<HashMap<UserId, i64>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT l.owner_id,
                      coalesce(sum(v.size - CASE WHEN l.encrypted
                          THEN $1 * (SELECT count(*) FROM file_version_chunks c
                                     WHERE c.file_version_id = v.id)
                          ELSE 0 END), 0)::bigint AS "bytes!"
               FROM libraries l
               JOIN entries e ON e.library_id = l.id
               JOIN file_versions v ON v.id = e.file_version_id
               WHERE l.deleted_at IS NULL
               GROUP BY l.owner_id"#,
            SEALING_OVERHEAD,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (UserId::new(row.owner_id), row.bytes))
            .collect())
    }

    /// A user's quota in bytes, if they have one.
    pub async fn quota_of(&self, id: UserId) -> Result<Option<i64>, DatabaseError> {
        Ok(
            sqlx::query_scalar!("SELECT quota_bytes FROM users WHERE id = $1", id.get())
                .fetch_optional(self.pool())
                .await?
                .flatten(),
        )
    }

    /// [`Database::usage_by_owner`] for one owner.
    pub async fn usage_of(&self, owner: UserId) -> Result<i64, DatabaseError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT coalesce(sum(v.size - CASE WHEN l.encrypted
                          THEN $2 * (SELECT count(*) FROM file_version_chunks c
                                     WHERE c.file_version_id = v.id)
                          ELSE 0 END), 0)::bigint AS "bytes!"
               FROM libraries l
               JOIN entries e ON e.library_id = l.id
               JOIN file_versions v ON v.id = e.file_version_id
               WHERE l.owner_id = $1 AND l.deleted_at IS NULL"#,
            owner.get(),
            SEALING_OVERHEAD,
        )
        .fetch_one(self.pool())
        .await?)
    }

    /// Listed bytes of the current files of each live library `owner`
    /// owns; empty libraries are left out.
    pub async fn library_sizes(
        &self,
        owner: UserId,
    ) -> Result<HashMap<LibraryId, i64>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT l.id,
                      coalesce(sum(v.size - CASE WHEN l.encrypted
                          THEN $2 * (SELECT count(*) FROM file_version_chunks c
                                     WHERE c.file_version_id = v.id)
                          ELSE 0 END), 0)::bigint AS "bytes!"
               FROM libraries l
               JOIN entries e ON e.library_id = l.id
               JOIN file_versions v ON v.id = e.file_version_id
               WHERE l.owner_id = $1 AND l.deleted_at IS NULL
               GROUP BY l.id"#,
            owner.get(),
            SEALING_OVERHEAD,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (LibraryId::new(row.id), row.bytes))
            .collect())
    }

    /// Stored bytes of the chunks `ids`, each counted as often as it is
    /// listed; unknown chunks count nothing.
    pub async fn chunks_size(&self, ids: &[[u8; 32]]) -> Result<i64, DatabaseError> {
        let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
        Ok(sqlx::query_scalar!(
            r#"SELECT coalesce(sum(c.size), 0)::bigint AS "bytes!"
               FROM unnest($1::bytea[]) AS u(id) JOIN chunks c ON c.id = u.id"#,
            &ids,
        )
        .fetch_one(self.pool())
        .await?)
    }

    /// Every live library with owner, file count and size, by name.
    pub async fn all_libraries(&self) -> Result<Vec<AdminLibraryRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT l.id, l.name, l.encrypted,
                      extract(epoch FROM l.updated_at)::bigint AS "updated_at!",
                      u.id AS owner_id, u.username, u.display_name, u.is_admin,
                      f.files AS "files!", f.bytes AS "bytes!"
               FROM libraries l
               JOIN users u ON u.id = l.owner_id
               CROSS JOIN LATERAL (
                   SELECT count(*)::bigint AS files,
                          coalesce(sum(v.size - CASE WHEN l.encrypted
                              THEN $1 * (SELECT count(*) FROM file_version_chunks c
                                         WHERE c.file_version_id = v.id)
                              ELSE 0 END), 0)::bigint AS bytes
                   FROM entries e JOIN file_versions v ON v.id = e.file_version_id
                   WHERE e.library_id = l.id) f
               WHERE l.deleted_at IS NULL
               ORDER BY lower(l.name), l.name, u.username"#,
            SEALING_OVERHEAD,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| AdminLibraryRecord {
                id: LibraryId::new(row.id),
                name: row.name,
                owner: user_record(row.owner_id, &row.username, row.display_name, row.is_admin),
                encrypted: row.encrypted,
                files: row.files,
                size: row.bytes,
                updated_at: row.updated_at,
            })
            .collect())
    }

    /// Gives the live library `id` to user `to`: its name if `to` already
    /// has a library of that name becomes "Name (from <former owner>)";
    /// `to`'s shares of it and the former owner's links to it go (links act
    /// as their maker, who no longer has the library). Returns the name it
    /// has now, or `None` if there is no such live library.
    pub async fn transfer_library(
        &self,
        id: LibraryId,
        to: UserId,
    ) -> Result<Option<String>, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let Some(library) = sqlx::query!(
            "SELECT l.name, l.owner_id, u.username FROM libraries l
             JOIN users u ON u.id = l.owner_id
             WHERE l.id = $1 AND l.deleted_at IS NULL FOR UPDATE OF l",
            id.get(),
        )
        .fetch_optional(&mut *transaction)
        .await?
        else {
            return Ok(None);
        };
        if library.owner_id == to.get() {
            return Ok(Some(library.name));
        }
        let taken: std::collections::HashSet<String> = sqlx::query_scalar!(
            "SELECT name FROM libraries WHERE owner_id = $1 AND deleted_at IS NULL",
            to.get(),
        )
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .collect();
        let name = free_library_name(&library.name, &library.username, &taken);
        sqlx::query!(
            "UPDATE libraries SET owner_id = $2, name = $3 WHERE id = $1",
            id.get(),
            to.get(),
            name,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM library_shares WHERE library_id = $1 AND user_id = $2",
            id.get(),
            to.get(),
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM folder_shares WHERE library_id = $1 AND user_id = $2",
            id.get(),
            to.get(),
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM share_links WHERE library_id = $1 AND maker_id = $2",
            id.get(),
            library.owner_id,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Some(name))
    }

    /// Counts and bytes of what the store holds.
    pub async fn storage_stats(&self) -> Result<StorageStats, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT
                 (SELECT count(*) FROM users) AS "users!",
                 (SELECT count(*) FROM libraries WHERE deleted_at IS NULL) AS "libraries!",
                 f.files AS "files!", f.bytes AS "file_bytes!",
                 v.versions AS "versions!", v.bytes AS "version_bytes!",
                 c.chunks AS "chunks!", c.bytes AS "chunk_bytes!", c.stored AS "stored_bytes!"
               FROM (SELECT count(*) AS files, coalesce(sum(fv.size), 0)::bigint AS bytes
                     FROM entries e
                     JOIN libraries l ON l.id = e.library_id AND l.deleted_at IS NULL
                     JOIN file_versions fv ON fv.id = e.file_version_id) f,
                    (SELECT count(*) AS versions, coalesce(sum(size), 0)::bigint AS bytes
                     FROM file_versions) v,
                    (SELECT count(*) AS chunks, coalesce(sum(size), 0)::bigint AS bytes,
                            coalesce(sum(coalesce(stored_size, size)), 0)::bigint AS stored
                     FROM chunks) c"#
        )
        .fetch_one(self.pool())
        .await?;
        Ok(StorageStats {
            users: row.users,
            libraries: row.libraries,
            files: row.files,
            file_bytes: row.file_bytes,
            versions: row.versions,
            version_bytes: row.version_bytes,
            chunks: row.chunks,
            chunk_bytes: row.chunk_bytes,
            stored_bytes: row.stored_bytes,
        })
    }

    /// Sets a user's quota; whether the user exists.
    pub async fn set_quota(&self, id: UserId, quota: Option<i64>) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "UPDATE users SET quota_bytes = $2 WHERE id = $1",
            id.get(),
            quota,
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Makes a user an administrator or a member. Making the last
    /// administrator a member is refused: `Ok(false)`, as is an unknown
    /// user. Administrators are locked while checking, so two demotions
    /// can't both pass.
    pub async fn set_admin(&self, id: UserId, admin: bool) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let admins = sqlx::query_scalar!("SELECT id FROM users WHERE is_admin FOR UPDATE")
            .fetch_all(&mut *transaction)
            .await?;
        if !admin && admins == [id.get()] {
            return Ok(false);
        }
        let result = sqlx::query!(
            "UPDATE users SET is_admin = $2 WHERE id = $1",
            id.get(),
            admin,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(result.rows_affected() == 1)
    }

    /// Every library `owner` owns, deleted ones included.
    pub async fn libraries_of_owner(&self, owner: UserId) -> Result<Vec<LibraryId>, DatabaseError> {
        Ok(
            sqlx::query_scalar!("SELECT id FROM libraries WHERE owner_id = $1", owner.get())
                .fetch_all(self.pool())
                .await?
                .into_iter()
                .map(LibraryId::new)
                .collect(),
        )
    }

    /// Deletes user `id`, giving every library they own to `heir`, in one
    /// transaction. A live library whose name `heir` already uses gets
    /// " (from <username>)" (numbered if needed); shares of the libraries
    /// to `heir` go, as `heir` owns them now. The groups they own go to
    /// `group_heir`, or are deleted with `None` (D-068). Refused
    /// (`Ok(false)`) for an unknown user or the last administrator.
    pub async fn delete_user_giving_libraries(
        &self,
        id: UserId,
        heir: UserId,
        group_heir: Option<UserId>,
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let Some(user) = lock_deletable_user(&mut transaction, id).await? else {
            return Ok(false);
        };
        settle_owned_groups(&mut transaction, id, group_heir).await?;
        let libraries = sqlx::query!(
            "SELECT id, name, deleted_at IS NULL AS \"live!\" FROM libraries
             WHERE owner_id = $1 FOR UPDATE",
            id.get(),
        )
        .fetch_all(&mut *transaction)
        .await?;
        let mut taken: std::collections::HashSet<String> = sqlx::query_scalar!(
            "SELECT name FROM libraries WHERE owner_id = $1 AND deleted_at IS NULL",
            heir.get(),
        )
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .collect();
        for library in &libraries {
            let name = if library.live {
                let name = free_library_name(&library.name, &user, &taken);
                taken.insert(name.clone());
                name
            } else {
                library.name.clone()
            };
            sqlx::query!(
                "UPDATE libraries SET owner_id = $2, name = $3 WHERE id = $1",
                library.id,
                heir.get(),
                name,
            )
            .execute(&mut *transaction)
            .await?;
        }
        let ids: Vec<uuid::Uuid> = libraries.iter().map(|library| library.id).collect();
        sqlx::query!(
            "DELETE FROM library_shares WHERE user_id = $1 AND library_id = ANY($2)",
            heir.get(),
            &ids,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM folder_shares WHERE user_id = $1 AND library_id = ANY($2)",
            heir.get(),
            &ids,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!("DELETE FROM users WHERE id = $1", id.get())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Deletes user `id`, who must own no libraries any more (deleted ones
    /// purged). The groups they own go to `group_heir`, or are deleted with
    /// `None` (D-068). Refused (`Ok(false)`) for an unknown user, the last
    /// administrator, or one who still owns libraries.
    pub async fn delete_user(
        &self,
        id: UserId,
        group_heir: Option<UserId>,
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        if lock_deletable_user(&mut transaction, id).await?.is_none() {
            return Ok(false);
        }
        let owned = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM libraries WHERE owner_id = $1"#,
            id.get()
        )
        .fetch_one(&mut *transaction)
        .await?;
        if owned > 0 {
            return Ok(false);
        }
        settle_owned_groups(&mut transaction, id, group_heir).await?;
        sqlx::query!("DELETE FROM users WHERE id = $1", id.get())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }
}

/// Settles the groups user `id` owns before they are deleted, which would
/// otherwise leave the groups without an owner (D-068): each goes to
/// `heir`, who becomes its owner (a member is promoted), or with `None` is
/// deleted.
async fn settle_owned_groups(
    transaction: &mut sqlx::PgConnection,
    id: UserId,
    heir: Option<UserId>,
) -> Result<(), DatabaseError> {
    let groups = sqlx::query_scalar!(
        "SELECT group_id FROM group_members WHERE user_id = $1 AND role = 'owner' FOR UPDATE",
        id.get(),
    )
    .fetch_all(&mut *transaction)
    .await?;
    let Some(heir) = heir else {
        sqlx::query!("DELETE FROM groups WHERE id = ANY($1)", &groups)
            .execute(&mut *transaction)
            .await?;
        return Ok(());
    };
    // One owner per group: the old owner's row goes before the new one.
    sqlx::query!(
        "DELETE FROM group_members WHERE user_id = $1 AND group_id = ANY($2)",
        id.get(),
        &groups,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "INSERT INTO group_members (group_id, user_id, role)
         SELECT group_id, $2, 'owner' FROM unnest($1::bigint[]) AS g(group_id)
         ON CONFLICT (group_id, user_id) DO UPDATE SET role = 'owner'",
        &groups,
        heir.get(),
    )
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

/// Locks user `id` (and the administrators) for deletion: their username,
/// unless they don't exist or are the last administrator.
async fn lock_deletable_user(
    transaction: &mut sqlx::PgConnection,
    id: UserId,
) -> Result<Option<String>, DatabaseError> {
    let admins = sqlx::query_scalar!("SELECT id FROM users WHERE is_admin FOR UPDATE")
        .fetch_all(&mut *transaction)
        .await?;
    if admins == [id.get()] {
        return Ok(None);
    }
    Ok(sqlx::query_scalar!(
        "SELECT username FROM users WHERE id = $1 FOR UPDATE",
        id.get()
    )
    .fetch_optional(&mut *transaction)
    .await?)
}

/// `name`, or `name (from <username>)`, numbered, where `taken` has it.
fn free_library_name(
    name: &str,
    username: &str,
    taken: &std::collections::HashSet<String>,
) -> String {
    if !taken.contains(name) {
        return name.to_owned();
    }
    (1..)
        .map(|number| {
            let suffix = if number == 1 {
                format!(" (from {username})")
            } else {
                format!(" (from {username} {number})")
            };
            // Names are at most 255 bytes: shorten the original if needed.
            let mut stem = name.to_owned();
            while stem.len() + suffix.len() > 255 {
                stem.pop();
            }
            format!("{stem}{suffix}")
        })
        .find(|candidate| !taken.contains(candidate))
        .expect("some number is free")
}

#[cfg(test)]
mod tests {
    use super::free_library_name;

    #[test]
    fn taken_names_get_where_they_came_from() {
        let taken = ["Files".to_owned(), "Files (from alice)".to_owned()].into();
        assert_eq!(free_library_name("Photos", "alice", &taken), "Photos");
        assert_eq!(
            free_library_name("Files", "alice", &taken),
            "Files (from alice 2)"
        );
        let long = "x".repeat(255);
        let taken = [long.clone()].into();
        let free = free_library_name(&long, "alice", &taken);
        assert_eq!(free.len(), 255);
        assert!(free.ends_with(" (from alice)"));
    }
}
