//! Libraries shared with everyone, and everything a user has shared (D-034).

use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::Permission;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::groups::GroupRecord;
use crate::libraries::library_record;
use crate::shares::SharedLibrary;
use crate::users::UserRecord;
use crate::users::user_record;

/// Whom something is shared with, as Share Admin lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareTarget {
    User(UserRecord),
    Group(GroupRecord),
    Everyone,
}

/// One share a user has made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingShare {
    pub library: LibraryId,
    pub library_name: String,
    /// For a folder share: the share's id and the folder's node.
    pub folder: Option<(LibraryId, NodeId)>,
    pub target: ShareTarget,
    pub permission: Permission,
}

fn permission(text: &str) -> Permission {
    Permission::parse(text).expect("the permission CHECK constraint admits only r and rw")
}

impl Database {
    /// Shares the library with everyone (`Some`) or stops (`None`).
    pub async fn share_with_all(
        &self,
        library: LibraryId,
        permission: Option<Permission>,
    ) -> Result<(), DatabaseError> {
        match permission {
            Some(permission) => {
                sqlx::query!(
                    "INSERT INTO library_public_shares (library_id, permission) VALUES ($1, $2)
                     ON CONFLICT (library_id) DO UPDATE SET permission = EXCLUDED.permission",
                    library.get(),
                    permission.as_str(),
                )
                .execute(self.pool())
                .await?;
            }
            None => {
                sqlx::query!(
                    "DELETE FROM library_public_shares WHERE library_id = $1",
                    library.get(),
                )
                .execute(self.pool())
                .await?;
            }
        }
        Ok(())
    }

    /// The permission everyone has to the library, if it is shared with all.
    pub async fn public_share(
        &self,
        library: LibraryId,
    ) -> Result<Option<Permission>, DatabaseError> {
        let found = sqlx::query_scalar!(
            "SELECT permission FROM library_public_shares WHERE library_id = $1",
            library.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(found.as_deref().map(permission))
    }

    /// The live libraries shared with everyone, other than `except`'s own,
    /// by name.
    pub async fn libraries_shared_with_all(
        &self,
        except: UserId,
    ) -> Result<Vec<SharedLibrary>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT l.id, l.owner_id, l.name, l.head_seq, l.root_node_id, l.history_days,
                      extract(epoch FROM l.updated_at)::bigint AS "updated_at!",
                      a.permission, u.username, u.display_name, u.is_admin
               FROM library_public_shares a
               JOIN libraries l ON l.id = a.library_id
               JOIN users u ON u.id = l.owner_id
               WHERE l.deleted_at IS NULL AND l.owner_id <> $1
               ORDER BY l.name, u.username"#,
            except.get(),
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

    /// Every share of `owner`'s live libraries and their folders: by library
    /// name, the library's own shares first.
    pub async fn outgoing_shares(
        &self,
        owner: UserId,
    ) -> Result<Vec<OutgoingShare>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT x.library_id AS "library_id!", l.name AS library_name,
                      x.share_id, x.node_id, x.permission AS "permission!",
                      u.id AS "user_id?", u.username AS "username?",
                      u.display_name AS "display_name?", u.is_admin AS "is_admin?",
                      g.id AS "group_id?", g.name AS "group_name?"
               FROM (
                   SELECT library_id, NULL::uuid AS share_id, NULL::bigint AS node_id,
                          user_id, NULL::bigint AS group_id, permission
                   FROM library_shares
                   UNION ALL
                   SELECT library_id, NULL, NULL, NULL, group_id, permission
                   FROM group_library_shares
                   UNION ALL
                   SELECT library_id, NULL, NULL, NULL, NULL, permission
                   FROM library_public_shares
                   UNION ALL
                   SELECT library_id, id, node_id, user_id, group_id, permission
                   FROM folder_shares
               ) x
               JOIN libraries l ON l.id = x.library_id
               LEFT JOIN users u ON u.id = x.user_id
               LEFT JOIN groups g ON g.id = x.group_id
               WHERE l.owner_id = $1 AND l.deleted_at IS NULL
               ORDER BY lower(l.name), l.id, x.node_id NULLS FIRST, x.node_id,
                        x.user_id IS NULL, x.group_id IS NULL, u.username, lower(g.name)"#,
            owner.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let target = match (row.user_id, row.username, row.display_name, row.is_admin) {
                    (Some(id), Some(username), Some(display_name), Some(is_admin)) => {
                        ShareTarget::User(user_record(id, &username, display_name, is_admin))
                    }
                    _ => match (row.group_id, row.group_name) {
                        (Some(id), Some(name)) => ShareTarget::Group(GroupRecord { id, name }),
                        _ => ShareTarget::Everyone,
                    },
                };
                OutgoingShare {
                    library: LibraryId::new(row.library_id),
                    library_name: row.library_name,
                    folder: row
                        .share_id
                        .zip(row.node_id)
                        .map(|(share, node)| (LibraryId::new(share), NodeId::new(node))),
                    target,
                    permission: permission(&row.permission),
                }
            })
            .collect())
    }
}
