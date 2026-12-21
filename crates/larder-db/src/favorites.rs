//! Favorites (D-050): files, folders and libraries a user starred.

use std::collections::HashSet;

use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;

/// A starred item: `node` of `library`, reached through `scope` (the
/// library or a folder share of it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FavoriteRecord {
    pub scope: LibraryId,
    pub library: LibraryId,
    pub node: NodeId,
    /// Seconds since 1970.
    pub created_at: i64,
}

impl Database {
    /// Stars an item for `user`; starring it again changes nothing.
    pub async fn add_favorite(
        &self,
        user: UserId,
        scope: LibraryId,
        library: LibraryId,
        node: NodeId,
    ) -> Result<(), DatabaseError> {
        sqlx::query!(
            "INSERT INTO favorites (user_id, scope_id, library_id, node_id)
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            user.get(),
            scope.get(),
            library.get(),
            node.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Unstars an item.
    pub async fn remove_favorite(
        &self,
        user: UserId,
        scope: LibraryId,
        node: NodeId,
    ) -> Result<(), DatabaseError> {
        sqlx::query!(
            "DELETE FROM favorites WHERE user_id = $1 AND scope_id = $2 AND node_id = $3",
            user.get(),
            scope.get(),
            node.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Everything `user` starred, newest first, in live libraries.
    pub async fn favorites_of(&self, user: UserId) -> Result<Vec<FavoriteRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT f.scope_id, f.library_id, f.node_id,
                      extract(epoch FROM f.created_at)::bigint AS "created_at!"
               FROM favorites f JOIN libraries l ON l.id = f.library_id
               WHERE f.user_id = $1 AND l.deleted_at IS NULL
               ORDER BY f.created_at DESC, f.node_id"#,
            user.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| FavoriteRecord {
                scope: LibraryId::new(row.scope_id),
                library: LibraryId::new(row.library_id),
                node: NodeId::new(row.node_id),
                created_at: row.created_at,
            })
            .collect())
    }

    /// The nodes `user` starred through `scope`.
    pub async fn favorite_nodes(
        &self,
        user: UserId,
        scope: LibraryId,
    ) -> Result<HashSet<NodeId>, DatabaseError> {
        Ok(sqlx::query_scalar!(
            "SELECT node_id FROM favorites WHERE user_id = $1 AND scope_id = $2",
            user.get(),
            scope.get(),
        )
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(NodeId::new)
        .collect())
    }

    /// The libraries and folder shares whose root `user` starred.
    pub async fn starred_scopes(&self, user: UserId) -> Result<HashSet<LibraryId>, DatabaseError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT f.scope_id AS "scope_id!" FROM favorites f
               LEFT JOIN libraries l ON l.id = f.scope_id
               LEFT JOIN folder_shares s ON s.id = f.scope_id
               WHERE f.user_id = $1 AND f.node_id = coalesce(l.root_node_id, s.node_id)"#,
            user.get(),
        )
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(LibraryId::new)
        .collect())
    }
}
