//! Groups, their members and libraries shared with them (D-032).

use larder_core::GroupRole;
use larder_core::LibraryId;
use larder_core::Permission;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::database::is_unique_violation;
use crate::libraries::library_record;
use crate::shares::SharedLibrary;
use crate::users::UserRecord;
use crate::users::user_record;

/// A group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRecord {
    pub id: i64,
    pub name: String,
}

/// A group a user is in, with their role and how many members it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSummary {
    pub group: GroupRecord,
    pub role: GroupRole,
    pub members: i64,
}

/// A member of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberRecord {
    pub user: UserRecord,
    pub role: GroupRole,
}

/// A group a library is shared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupShareRecord {
    pub group: GroupRecord,
    pub permission: Permission,
}

/// Why a group could not be created or renamed.
#[derive(Debug, thiserror::Error)]
pub enum GroupNameError {
    #[error("a group with this name already exists")]
    Taken,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl From<sqlx::Error> for GroupNameError {
    fn from(error: sqlx::Error) -> Self {
        if is_unique_violation(&error) {
            Self::Taken
        } else {
            Self::Database(error.into())
        }
    }
}

fn role(text: &str) -> GroupRole {
    GroupRole::parse(text).expect("the role CHECK constraint admits only known roles")
}

fn permission(text: &str) -> Permission {
    Permission::parse(text).expect("the permission CHECK constraint admits only r and rw")
}

impl Database {
    /// Creates a group owned by `owner`.
    pub async fn create_group(
        &self,
        name: &str,
        owner: UserId,
    ) -> Result<GroupRecord, GroupNameError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        let id = sqlx::query_scalar!("INSERT INTO groups (name) VALUES ($1) RETURNING id", name)
            .fetch_one(&mut *transaction)
            .await?;
        sqlx::query!(
            "INSERT INTO group_members (group_id, user_id, role) VALUES ($1, $2, 'owner')",
            id,
            owner.get(),
        )
        .execute(&mut *transaction)
        .await
        .map_err(DatabaseError::from)?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(GroupRecord {
            id,
            name: name.to_owned(),
        })
    }

    /// The groups `user` is in, by name.
    pub async fn groups_of(&self, user: UserId) -> Result<Vec<GroupSummary>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT g.id, g.name, m.role,
                      (SELECT count(*) FROM group_members c WHERE c.group_id = g.id) AS "members!"
               FROM group_members m JOIN groups g ON g.id = m.group_id
               WHERE m.user_id = $1
               ORDER BY lower(g.name)"#,
            user.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| GroupSummary {
                group: GroupRecord {
                    id: row.id,
                    name: row.name,
                },
                role: role(&row.role),
                members: row.members,
            })
            .collect())
    }

    /// The group and `user`'s role in it, if they are a member.
    pub async fn group_role(
        &self,
        group: i64,
        user: UserId,
    ) -> Result<Option<(GroupRecord, GroupRole)>, DatabaseError> {
        let row = sqlx::query!(
            "SELECT g.id, g.name, m.role FROM groups g
             JOIN group_members m ON m.group_id = g.id AND m.user_id = $2
             WHERE g.id = $1",
            group,
            user.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| {
            (
                GroupRecord {
                    id: row.id,
                    name: row.name,
                },
                role(&row.role),
            )
        }))
    }

    /// The group's members: the owner, admins, then members, by username.
    pub async fn group_members(&self, group: i64) -> Result<Vec<MemberRecord>, DatabaseError> {
        let rows = sqlx::query!(
            "SELECT u.id, u.username, u.display_name, u.is_admin, m.role
             FROM group_members m JOIN users u ON u.id = m.user_id
             WHERE m.group_id = $1
             ORDER BY CASE m.role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 ELSE 2 END, u.username",
            group,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| MemberRecord {
                user: user_record(row.id, &row.username, row.display_name, row.is_admin),
                role: role(&row.role),
            })
            .collect())
    }

    /// Adds `user` as a plain member; `false` if they already are one.
    pub async fn add_group_member(&self, group: i64, user: UserId) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "INSERT INTO group_members (group_id, user_id, role) VALUES ($1, $2, 'member')
             ON CONFLICT (group_id, user_id) DO NOTHING",
            group,
            user.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// The role of `user` in the group, if they are a member.
    pub async fn member_role(
        &self,
        group: i64,
        user: UserId,
    ) -> Result<Option<GroupRole>, DatabaseError> {
        let role_text = sqlx::query_scalar!(
            "SELECT role FROM group_members WHERE group_id = $1 AND user_id = $2",
            group,
            user.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(role_text.as_deref().map(role))
    }

    /// Removes `user` from the group, unless they own it; whether they were
    /// removed.
    pub async fn remove_group_member(
        &self,
        group: i64,
        user: UserId,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "DELETE FROM group_members WHERE group_id = $1 AND user_id = $2 AND role <> 'owner'",
            group,
            user.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Makes a member an admin or a plain member again (never the owner);
    /// whether it changed anything.
    pub async fn set_group_admin(
        &self,
        group: i64,
        user: UserId,
        admin: bool,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "UPDATE group_members SET role = $3
             WHERE group_id = $1 AND user_id = $2 AND role <> 'owner'",
            group,
            user.get(),
            if admin { "admin" } else { "member" },
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Renames the group.
    pub async fn rename_group(&self, group: i64, name: &str) -> Result<(), GroupNameError> {
        sqlx::query!("UPDATE groups SET name = $2 WHERE id = $1", group, name)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Deletes the group; its memberships and shares go with it.
    pub async fn delete_group(&self, group: i64) -> Result<(), DatabaseError> {
        sqlx::query!("DELETE FROM groups WHERE id = $1", group)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Shares the library with the group, or changes the permission.
    pub async fn share_library_with_group(
        &self,
        library: LibraryId,
        group: i64,
        permission: Permission,
    ) -> Result<(), DatabaseError> {
        sqlx::query!(
            "INSERT INTO group_library_shares (library_id, group_id, permission) VALUES ($1, $2, $3)
             ON CONFLICT (library_id, group_id) DO UPDATE SET permission = EXCLUDED.permission",
            library.get(),
            group,
            permission.as_str(),
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Ends the library's share with the group.
    pub async fn unshare_library_group(
        &self,
        library: LibraryId,
        group: i64,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "DELETE FROM group_library_shares WHERE library_id = $1 AND group_id = $2",
            library.get(),
            group,
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// The groups the library is shared with, by name.
    pub async fn library_group_shares(
        &self,
        library: LibraryId,
    ) -> Result<Vec<GroupShareRecord>, DatabaseError> {
        let rows = sqlx::query!(
            "SELECT g.id, g.name, s.permission
             FROM group_library_shares s JOIN groups g ON g.id = s.group_id
             WHERE s.library_id = $1
             ORDER BY lower(g.name)",
            library.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| GroupShareRecord {
                group: GroupRecord {
                    id: row.id,
                    name: row.name,
                },
                permission: permission(&row.permission),
            })
            .collect())
    }

    /// The live libraries shared with the group, by name.
    pub async fn group_libraries(&self, group: i64) -> Result<Vec<SharedLibrary>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT l.id, l.owner_id, l.name, l.head_seq, l.root_node_id, l.history_days,
                      extract(epoch FROM l.updated_at)::bigint AS "updated_at!",
                      s.permission, u.username, u.display_name, u.is_admin
               FROM group_library_shares s
               JOIN libraries l ON l.id = s.library_id
               JOIN users u ON u.id = l.owner_id
               WHERE s.group_id = $1 AND l.deleted_at IS NULL
               ORDER BY l.name, u.username"#,
            group,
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
}
