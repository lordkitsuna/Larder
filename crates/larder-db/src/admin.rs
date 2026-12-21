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
}

/// Bytes sealing adds to each chunk of an encrypted library: listings show
/// sizes without it (D-042), and so does usage.
const SEALING_OVERHEAD: i64 = 40;

impl Database {
    /// Every user, by username.
    pub async fn all_users(&self) -> Result<Vec<AdminUserRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT id, username, display_name, is_admin, quota_bytes,
                      extract(epoch FROM created_at)::bigint AS "created_at!"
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
    /// to `heir` go, as `heir` owns them now. Refused (`Ok(false)`) for an
    /// unknown user or the last administrator.
    pub async fn delete_user_giving_libraries(
        &self,
        id: UserId,
        heir: UserId,
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let Some(user) = lock_deletable_user(&mut transaction, id).await? else {
            return Ok(false);
        };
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
    /// purged). Refused (`Ok(false)`) for an unknown user, the last
    /// administrator, or one who still owns libraries.
    pub async fn delete_user(&self, id: UserId) -> Result<bool, DatabaseError> {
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
        sqlx::query!("DELETE FROM users WHERE id = $1", id.get())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }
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
