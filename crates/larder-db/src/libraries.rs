//! The `libraries` table: creating, listing, renaming and deleting libraries.

use larder_core::EntryName;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::database::is_unique_violation;

/// A live (not deleted) library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRecord {
    pub id: LibraryId,
    pub owner_id: UserId,
    pub name: EntryName,
    /// Sequence number of the latest change.
    pub head_seq: i64,
    pub root_node_id: NodeId,
    /// Last change to the library's tree or name, in seconds since 1970.
    pub updated_at: i64,
    /// Days history is kept; `None` keeps everything (D-027).
    pub history_days: Option<i32>,
}

/// Why a library operation failed.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("the library does not exist")]
    NotFound,
    #[error("you already have a library with this name")]
    NameTaken,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl From<sqlx::Error> for LibraryError {
    fn from(error: sqlx::Error) -> Self {
        if is_unique_violation(&error) {
            Self::NameTaken
        } else {
            Self::Database(error.into())
        }
    }
}

/// Builds a [`LibraryRecord`] from column values.
pub(crate) fn library_record(
    id: uuid::Uuid,
    owner_id: i64,
    name: &str,
    head_seq: i64,
    root_node_id: i64,
    updated_at: i64,
    history_days: Option<i32>,
) -> LibraryRecord {
    LibraryRecord {
        id: LibraryId::new(id),
        owner_id: UserId::new(owner_id),
        name: name
            .parse()
            .expect("the libraries.name CHECK constraint only admits valid names"),
        head_seq,
        root_node_id: NodeId::new(root_node_id),
        updated_at,
        history_days,
    }
}

impl Database {
    /// Creates an empty library: its row, change 1 and the root folder, in one
    /// transaction.
    pub async fn create_library(
        &self,
        owner_id: UserId,
        name: &EntryName,
    ) -> Result<LibraryRecord, LibraryError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        let row = sqlx::query!(
            r#"INSERT INTO libraries (owner_id, name, head_seq, root_node_id)
               VALUES ($1, $2, 1, nextval('node_ids'))
               RETURNING id, root_node_id, history_days,
                         extract(epoch FROM updated_at)::bigint AS "updated_at!""#,
            owner_id.get(),
            name.as_str(),
        )
        .fetch_one(&mut *transaction)
        .await?;
        sqlx::query!(
            "INSERT INTO library_changes (library_id, seq, author_id, description)
             VALUES ($1, 1, $2, 'Created the library')",
            row.id,
            owner_id.get(),
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, valid_from)
             VALUES ($1, $2, NULL, '', true, 1)",
            row.id,
            row.root_node_id,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(library_record(
            row.id,
            owner_id.get(),
            name.as_str(),
            1,
            row.root_node_id,
            row.updated_at,
            row.history_days,
        ))
    }

    /// A live library by id.
    pub async fn library(&self, id: LibraryId) -> Result<Option<LibraryRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT id, owner_id, name, head_seq, root_node_id, history_days,
                      extract(epoch FROM updated_at)::bigint AS "updated_at!"
               FROM libraries WHERE id = $1 AND deleted_at IS NULL"#,
            id.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| {
            library_record(
                row.id,
                row.owner_id,
                &row.name,
                row.head_seq,
                row.root_node_id,
                row.updated_at,
                row.history_days,
            )
        }))
    }

    /// The live libraries a user owns, by name.
    pub async fn libraries_owned_by(
        &self,
        owner_id: UserId,
    ) -> Result<Vec<LibraryRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT id, owner_id, name, head_seq, root_node_id, history_days,
                      extract(epoch FROM updated_at)::bigint AS "updated_at!"
               FROM libraries WHERE owner_id = $1 AND deleted_at IS NULL
               ORDER BY name"#,
            owner_id.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                library_record(
                    row.id,
                    row.owner_id,
                    &row.name,
                    row.head_seq,
                    row.root_node_id,
                    row.updated_at,
                    row.history_days,
                )
            })
            .collect())
    }

    /// Renames a live library.
    pub async fn rename_library(
        &self,
        id: LibraryId,
        name: &EntryName,
    ) -> Result<(), LibraryError> {
        let result = sqlx::query!(
            "UPDATE libraries SET name = $2, updated_at = now()
             WHERE id = $1 AND deleted_at IS NULL",
            id.get(),
            name.as_str(),
        )
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(LibraryError::NotFound);
        }
        Ok(())
    }

    /// Marks a live library deleted: it disappears at once, and
    /// [`Database::purge_library`] removes its rows later.
    pub async fn delete_library(&self, id: LibraryId) -> Result<(), LibraryError> {
        let result = sqlx::query!(
            "UPDATE libraries SET deleted_at = now() WHERE id = $1 AND deleted_at IS NULL",
            id.get(),
        )
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(LibraryError::NotFound);
        }
        Ok(())
    }

    /// Removes every row of a library deleted with [`Database::delete_library`].
    /// Returns whether there was such a library. One transaction for now;
    /// a background job will purge large libraries in batches.
    pub async fn purge_library(&self, id: LibraryId) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let deleted = sqlx::query_scalar!(
            "SELECT id FROM libraries WHERE id = $1 AND deleted_at IS NOT NULL FOR UPDATE",
            id.get(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        if deleted.is_none() {
            return Ok(false);
        }
        // entry_history has no foreign key to libraries (D-015); the other
        // tables go with the library row (ON DELETE CASCADE).
        sqlx::query!("DELETE FROM entry_history WHERE library_id = $1", id.get())
            .execute(&mut *transaction)
            .await?;
        sqlx::query!("DELETE FROM libraries WHERE id = $1", id.get())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }
}
