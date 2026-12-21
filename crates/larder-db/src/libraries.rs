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
    /// Whether its contents and names are encrypted in the browser (D-039).
    pub encrypted: bool,
}

/// What turns an encrypted library's password into its key (D-039).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryKeyRecord {
    /// Argon2id salt, 16 bytes.
    pub salt: Vec<u8>,
    pub kdf_memory_kib: i32,
    pub kdf_iterations: i32,
    pub kdf_parallelism: i32,
    /// The library key sealed under the password's key, 72 bytes.
    pub wrapped_key: Vec<u8>,
    /// The library key's fingerprint, 32 bytes.
    pub key_check: Vec<u8>,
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

/// Builds a [`LibraryRecord`] from a query row with the columns `id`,
/// `owner_id`, `name`, `head_seq`, `root_node_id`, `updated_at`,
/// `history_days` and `encrypted`.
macro_rules! library_record {
    ($row:expr) => {
        $crate::libraries::LibraryRecord {
            id: larder_core::LibraryId::new($row.id),
            owner_id: larder_core::UserId::new($row.owner_id),
            name: $row
                .name
                .parse()
                .expect("the libraries.name CHECK constraint only admits valid names"),
            head_seq: $row.head_seq,
            root_node_id: larder_core::NodeId::new($row.root_node_id),
            updated_at: $row.updated_at,
            history_days: $row.history_days,
            encrypted: $row.encrypted,
        }
    };
}
pub(crate) use library_record;

impl Database {
    /// Creates an empty library: its row, change 1 and the root folder, in one
    /// transaction.
    pub async fn create_library(
        &self,
        owner_id: UserId,
        name: &EntryName,
    ) -> Result<LibraryRecord, LibraryError> {
        self.create_library_with(owner_id, name, None).await
    }

    /// Creates an empty library, encrypted when `key` is given (D-039).
    pub async fn create_library_with(
        &self,
        owner_id: UserId,
        name: &EntryName,
        key: Option<&LibraryKeyRecord>,
    ) -> Result<LibraryRecord, LibraryError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        let row = sqlx::query!(
            r#"INSERT INTO libraries (owner_id, name, head_seq, root_node_id, encrypted)
               VALUES ($1, $2, 1, nextval('node_ids'), $3)
               RETURNING id, root_node_id, history_days,
                         extract(epoch FROM updated_at)::bigint AS "updated_at!""#,
            owner_id.get(),
            name.as_str(),
            key.is_some(),
        )
        .fetch_one(&mut *transaction)
        .await?;
        if let Some(key) = key {
            sqlx::query!(
                "INSERT INTO library_keys (library_id, salt, kdf_memory_kib, kdf_iterations,
                                           kdf_parallelism, wrapped_key, key_check)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
                row.id,
                key.salt,
                key.kdf_memory_kib,
                key.kdf_iterations,
                key.kdf_parallelism,
                key.wrapped_key,
                key.key_check,
            )
            .execute(&mut *transaction)
            .await?;
        }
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
        Ok(LibraryRecord {
            id: LibraryId::new(row.id),
            owner_id,
            name: name.clone(),
            head_seq: 1,
            root_node_id: NodeId::new(row.root_node_id),
            updated_at: row.updated_at,
            history_days: row.history_days,
            encrypted: key.is_some(),
        })
    }

    /// An encrypted library's key record.
    pub async fn library_key(
        &self,
        id: LibraryId,
    ) -> Result<Option<LibraryKeyRecord>, DatabaseError> {
        let row = sqlx::query!(
            "SELECT salt, kdf_memory_kib, kdf_iterations, kdf_parallelism, wrapped_key,
                    key_check
             FROM library_keys WHERE library_id = $1",
            id.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| LibraryKeyRecord {
            salt: row.salt,
            kdf_memory_kib: row.kdf_memory_kib,
            kdf_iterations: row.kdf_iterations,
            kdf_parallelism: row.kdf_parallelism,
            wrapped_key: row.wrapped_key,
            key_check: row.key_check,
        }))
    }

    /// Replaces an encrypted library's key record when its key check
    /// matches (a new password wraps the same library key); whether it
    /// did.
    pub async fn set_library_key(
        &self,
        id: LibraryId,
        key: &LibraryKeyRecord,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "UPDATE library_keys
             SET salt = $2, kdf_memory_kib = $3, kdf_iterations = $4, kdf_parallelism = $5,
                 wrapped_key = $6, updated_at = now()
             WHERE library_id = $1 AND key_check = $7",
            id.get(),
            key.salt,
            key.kdf_memory_kib,
            key.kdf_iterations,
            key.kdf_parallelism,
            key.wrapped_key,
            key.key_check,
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Stores sealed names of an encrypted library by name hash; a hash
    /// already known keeps its sealed name (D-040).
    pub async fn add_sealed_names(
        &self,
        id: LibraryId,
        names: &[(String, Vec<u8>)],
    ) -> Result<(), DatabaseError> {
        let (hashes, sealed): (Vec<String>, Vec<Vec<u8>>) = names.iter().cloned().unzip();
        sqlx::query!(
            "INSERT INTO sealed_names (library_id, name_hash, sealed)
             SELECT $1, hash, sealed FROM UNNEST($2::text[], $3::bytea[]) AS n (hash, sealed)
             ON CONFLICT DO NOTHING",
            id.get(),
            &hashes,
            &sealed,
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The sealed names of the name hashes given, as far as known.
    pub async fn sealed_names(
        &self,
        id: LibraryId,
        hashes: &[String],
    ) -> Result<Vec<(String, Vec<u8>)>, DatabaseError> {
        let rows = sqlx::query!(
            "SELECT name_hash, sealed FROM sealed_names
             WHERE library_id = $1 AND name_hash = ANY($2)",
            id.get(),
            hashes,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.name_hash, row.sealed))
            .collect())
    }

    /// A live library by id.
    pub async fn library(&self, id: LibraryId) -> Result<Option<LibraryRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT id, owner_id, name, head_seq, root_node_id, history_days, encrypted,
                      extract(epoch FROM updated_at)::bigint AS "updated_at!"
               FROM libraries WHERE id = $1 AND deleted_at IS NULL"#,
            id.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| library_record!(row)))
    }

    /// The live libraries a user owns, by name.
    pub async fn libraries_owned_by(
        &self,
        owner_id: UserId,
    ) -> Result<Vec<LibraryRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT id, owner_id, name, head_seq, root_node_id, history_days, encrypted,
                      extract(epoch FROM updated_at)::bigint AS "updated_at!"
               FROM libraries WHERE owner_id = $1 AND deleted_at IS NULL
               ORDER BY name"#,
            owner_id.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows.into_iter().map(|row| library_record!(row)).collect())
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
