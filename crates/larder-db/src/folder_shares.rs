//! Folders shared with users or groups (D-033).

use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::Permission;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::groups::GroupRecord;
use crate::libraries::LibraryRecord;
use crate::libraries::library_record;
use crate::users::UserRecord;
use crate::users::user_record;

/// Whom a folder is shared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recipient {
    User(UserId),
    Group(i64),
}

/// One share of a folder, as its library's owner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderShareRecord {
    /// A share's id stands in for a library id, so it has that type.
    pub id: LibraryId,
    /// Exactly one of `user` and `group` is set.
    pub user: Option<UserRecord>,
    pub group: Option<GroupRecord>,
    pub permission: Permission,
}

/// A folder shared with the user asking (or one of their groups).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFolder {
    /// What the recipient uses in place of a library id.
    pub share_id: LibraryId,
    pub library: LibraryRecord,
    pub node: NodeId,
    pub owner: UserRecord,
    pub permission: Permission,
}

fn permission(text: &str) -> Permission {
    Permission::parse(text).expect("the permission CHECK constraint admits only r and rw")
}

impl Database {
    /// The library, permission and folder of the share `share` if it is
    /// shared with `user` or one of their groups and the library is live.
    pub async fn folder_share_access(
        &self,
        share: LibraryId,
        user: UserId,
    ) -> Result<Option<(LibraryRecord, Permission, NodeId)>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT l.id, l.owner_id, l.name, l.head_seq, l.root_node_id, l.history_days,
                      extract(epoch FROM l.updated_at)::bigint AS "updated_at!",
                      s.permission, s.node_id
               FROM folder_shares s JOIN libraries l ON l.id = s.library_id
               WHERE s.id = $1 AND l.deleted_at IS NULL
                 AND (s.user_id = $2 OR s.group_id IN
                      (SELECT m.group_id FROM group_members m WHERE m.user_id = $2))"#,
            share.get(),
            user.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| {
            (
                library_record(
                    row.id,
                    row.owner_id,
                    &row.name,
                    row.head_seq,
                    row.root_node_id,
                    row.updated_at,
                    row.history_days,
                ),
                permission(&row.permission),
                NodeId::new(row.node_id),
            )
        }))
    }

    /// Shares the folder `node` with `recipient`, or changes the permission;
    /// returns the share's id.
    pub async fn share_folder(
        &self,
        library: LibraryId,
        node: NodeId,
        recipient: Recipient,
        permission: Permission,
    ) -> Result<LibraryId, DatabaseError> {
        let (user, group) = match recipient {
            Recipient::User(user) => (Some(user.get()), None),
            Recipient::Group(group) => (None, Some(group)),
        };
        // Two partial unique indexes, so look first, then insert; the
        // indexes still stop a duplicate a racing request might add.
        let existing = sqlx::query_scalar!(
            "UPDATE folder_shares SET permission = $5
             WHERE library_id = $1 AND node_id = $2
               AND user_id IS NOT DISTINCT FROM $3 AND group_id IS NOT DISTINCT FROM $4
             RETURNING id",
            library.get(),
            node.get(),
            user,
            group,
            permission.as_str(),
        )
        .fetch_optional(self.pool())
        .await?;
        if let Some(id) = existing {
            return Ok(LibraryId::new(id));
        }
        Ok(LibraryId::new(
            sqlx::query_scalar!(
                "INSERT INTO folder_shares (library_id, node_id, user_id, group_id, permission)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
                library.get(),
                node.get(),
                user,
                group,
                permission.as_str(),
            )
            .fetch_one(self.pool())
            .await?,
        ))
    }

    /// Ends the folder share `share` of the library; whether there was one.
    pub async fn unshare_folder(
        &self,
        library: LibraryId,
        share: LibraryId,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "DELETE FROM folder_shares WHERE id = $1 AND library_id = $2",
            share.get(),
            library.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// The shares of the folder `node`: users by username, then groups by
    /// name.
    pub async fn folder_shares(
        &self,
        library: LibraryId,
        node: NodeId,
    ) -> Result<Vec<FolderShareRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT s.id, s.permission,
                      u.id AS "user_id?", u.username AS "username?",
                      u.display_name AS "display_name?", u.is_admin AS "is_admin?",
                      g.id AS "group_id?", g.name AS "group_name?"
               FROM folder_shares s
               LEFT JOIN users u ON u.id = s.user_id
               LEFT JOIN groups g ON g.id = s.group_id
               WHERE s.library_id = $1 AND s.node_id = $2
               ORDER BY s.group_id IS NOT NULL, u.username, lower(g.name)"#,
            library.get(),
            node.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| FolderShareRecord {
                id: LibraryId::new(row.id),
                user: match (row.user_id, row.username, row.display_name, row.is_admin) {
                    (Some(id), Some(username), Some(display_name), Some(is_admin)) => {
                        Some(user_record(id, &username, display_name, is_admin))
                    }
                    _ => None,
                },
                group: match (row.group_id, row.group_name) {
                    (Some(id), Some(name)) => Some(GroupRecord { id, name }),
                    _ => None,
                },
                permission: permission(&row.permission),
            })
            .collect())
    }

    /// Folders shared with `user` themselves (not through groups).
    pub async fn folders_shared_with(
        &self,
        user: UserId,
    ) -> Result<Vec<SharedFolder>, DatabaseError> {
        self.shared_folders(Recipient::User(user)).await
    }

    /// Folders shared with the group `group`.
    pub async fn group_folders(&self, group: i64) -> Result<Vec<SharedFolder>, DatabaseError> {
        self.shared_folders(Recipient::Group(group)).await
    }

    async fn shared_folders(
        &self,
        recipient: Recipient,
    ) -> Result<Vec<SharedFolder>, DatabaseError> {
        let (user, group) = match recipient {
            Recipient::User(user) => (Some(user.get()), None),
            Recipient::Group(group) => (None, Some(group)),
        };
        let rows = sqlx::query!(
            r#"SELECT s.id AS share_id, s.node_id, s.permission,
                      l.id, l.owner_id, l.name, l.head_seq, l.root_node_id, l.history_days,
                      extract(epoch FROM l.updated_at)::bigint AS "updated_at!",
                      u.username, u.display_name, u.is_admin
               FROM folder_shares s
               JOIN libraries l ON l.id = s.library_id
               JOIN users u ON u.id = l.owner_id
               WHERE l.deleted_at IS NULL
                 AND (($1::bigint IS NOT NULL AND s.user_id = $1)
                      OR ($2::bigint IS NOT NULL AND s.group_id = $2))
               ORDER BY s.created_at"#,
            user,
            group,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SharedFolder {
                share_id: LibraryId::new(row.share_id),
                library: library_record(
                    row.id,
                    row.owner_id,
                    &row.name,
                    row.head_seq,
                    row.root_node_id,
                    row.updated_at,
                    row.history_days,
                ),
                node: NodeId::new(row.node_id),
                owner: user_record(row.owner_id, &row.username, row.display_name, row.is_admin),
                permission: permission(&row.permission),
            })
            .collect())
    }
}
