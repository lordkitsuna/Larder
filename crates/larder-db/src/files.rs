//! File contents: chunks known to the store, which libraries hold them, and
//! committing a file version into the tree (D-005, D-006, D-017).

use larder_core::EntryName;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::tree::OnConflict;
use crate::tree::TreeError;
use crate::tree::begin_change;
use crate::tree::free_name;
use crate::tree::live_entry;

/// A file version to commit: its chunks in order. Sizes and offsets come from
/// the `chunks` table, not from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFileVersion {
    pub content_hash: [u8; 32],
    pub chunk_ids: Vec<[u8; 32]>,
}

/// What a commit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedFile {
    pub node_id: NodeId,
    /// The name it got (see [`SaveAs`]).
    pub name: EntryName,
    pub file_version_id: i64,
    pub size: i64,
    /// Whether an existing file got a new version (its old one is in history).
    pub replaced: bool,
}

/// What a commit does when the name is taken by a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveAs {
    /// The file gets a new version (ordinary uploads, and commits without
    /// a base version).
    NewVersion,
    /// The new file takes the first free "name (n).ext" (upload links,
    /// which never replace anything).
    NewFile,
    /// The file gets a new version only if its current one is `base`: a
    /// save from an editor that opened that version. Refused with
    /// [`TreeError::Changed`] if another version landed meanwhile, or the
    /// file is gone.
    IfCurrent {
        /// The file version the save started from.
        base: i64,
    },
}

impl SaveAs {
    /// Whether the commit may replace a file of the name.
    #[must_use]
    pub fn replaces(self) -> bool {
        !matches!(self, SaveAs::NewFile)
    }
}

/// One entry below the folders a zip download starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtreeEntry {
    /// `/`-separated path starting with the starting entry's name.
    pub path: String,
    pub is_folder: bool,
    /// Files only.
    pub file_version_id: Option<i64>,
    pub size: Option<i64>,
    /// Seconds since 1970.
    pub changed_at: i64,
}

/// A chunk of a file version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionChunk {
    pub offset: i64,
    pub chunk_id: [u8; 32],
}

impl Database {
    /// Whether the store already holds chunk `id` (it has a `chunks` row).
    pub async fn chunk_exists(&self, id: &[u8; 32]) -> Result<bool, DatabaseError> {
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM chunks WHERE id = $1) AS "exists!""#,
            id.as_slice(),
        )
        .fetch_one(self.pool())
        .await?;
        Ok(exists)
    }

    /// Records that chunk `id` is durable in the store and that its bytes were
    /// uploaded into `library_id`. Call only after the chunk file is durable.
    /// `stored_size` is what the file takes, if this upload wrote it. An
    /// existing row gets a fresh `created_at`, which keeps the GC sweep away
    /// from it for its grace period (D-027).
    ///
    /// # Panics
    /// If a size exceeds `i32::MAX`; chunks are at most 16 MiB.
    pub async fn record_chunk(
        &self,
        library_id: LibraryId,
        id: &[u8; 32],
        size: u32,
        stored_size: Option<usize>,
    ) -> Result<(), DatabaseError> {
        let size = i32::try_from(size).expect("chunks are at most 16 MiB");
        let stored_size =
            stored_size.map(|bytes| i32::try_from(bytes).expect("chunks are at most 16 MiB"));
        let mut transaction = self.pool().begin().await?;
        sqlx::query!(
            "INSERT INTO chunks (id, size, stored_size) VALUES ($1, $2, $3)
             ON CONFLICT (id) DO UPDATE
             SET created_at = now(),
                 stored_size = COALESCE(EXCLUDED.stored_size, chunks.stored_size)",
            id.as_slice(),
            size,
            stored_size,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "INSERT INTO library_chunks (library_id, chunk_id) VALUES ($1, $2)
             ON CONFLICT DO NOTHING",
            library_id.get(),
            id.as_slice(),
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Which of `ids` were uploaded into `library_id` before (and so need not
    /// be uploaded again). Chunks held only by other libraries are not
    /// reported (D-006).
    pub async fn chunks_in_library(
        &self,
        library_id: LibraryId,
        ids: &[[u8; 32]],
    ) -> Result<Vec<[u8; 32]>, DatabaseError> {
        let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
        let rows = sqlx::query_scalar!(
            "SELECT chunk_id FROM library_chunks
             WHERE library_id = $1 AND chunk_id = ANY($2::bytea[])",
            library_id.get(),
            &ids,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|id| <[u8; 32]>::try_from(id).ok())
            .collect())
    }

    /// Puts a new file version at `name` in the folder `parent`: a new file,
    /// or a new version of an existing one (the old row moves to history).
    /// Every chunk must have been uploaded into this library. Commits of one library and author made at the same
    /// time are committed together, as one change and one transaction
    /// (D-052): the first goes at once, those that come meanwhile follow
    /// together.
    pub async fn commit_file(
        &self,
        library_id: LibraryId,
        parent: NodeId,
        name: &EntryName,
        version: &NewFileVersion,
        author_id: UserId,
        save_as: SaveAs,
    ) -> Result<CommittedFile, TreeError> {
        let commit = FileCommit {
            parent,
            name: name.clone(),
            version: version.clone(),
            save_as,
        };
        crate::commit_queue::commit(self, library_id, author_id, commit).await
    }

    /// Commits `commits` as one change by `author_id` in one transaction,
    /// each in a savepoint: one that fails (a folder has its name, say) is
    /// left out with its error, the others go in. Nothing is committed if
    /// none succeeds. `Err` only if the transaction itself fails.
    pub(crate) async fn commit_files_now(
        &self,
        library_id: LibraryId,
        author_id: UserId,
        commits: &[&FileCommit],
    ) -> Result<Vec<Result<CommittedFile, TreeError>>, TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        let seq = begin_change(&mut transaction, library_id, author_id, "").await?;
        let mut results = Vec::with_capacity(commits.len());
        let mut saved = Vec::new();
        for commit in commits {
            let mut savepoint = sqlx::Connection::begin(&mut *transaction)
                .await
                .map_err(DatabaseError::from)?;
            match commit_in(&mut savepoint, library_id, seq, author_id, commit).await {
                Ok(committed) => {
                    savepoint.commit().await.map_err(DatabaseError::from)?;
                    saved.push(committed.name.clone());
                    results.push(Ok(committed));
                }
                // The connection or the transaction failed: give up.
                Err(TreeError::Database(error)) => return Err(TreeError::Database(error)),
                Err(error) => {
                    savepoint.rollback().await.map_err(DatabaseError::from)?;
                    results.push(Err(error));
                }
            }
        }
        let Some(first) = saved.first() else {
            return Ok(results);
        };
        let description = match saved.len() {
            1 => format!("Saved \"{first}\""),
            2 => format!("Saved \"{first}\" and 1 more file"),
            count => format!("Saved \"{first}\" and {} more files", count - 1),
        };
        sqlx::query!(
            "UPDATE library_changes SET description = $3 WHERE library_id = $1 AND seq = $2",
            library_id.get(),
            seq,
            description,
        )
        .execute(&mut *transaction)
        .await
        .map_err(DatabaseError::from)?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(results)
    }

    /// The chunks of a file version, in order.
    /// How many chunks each of the file versions has.
    pub async fn chunk_counts(
        &self,
        versions: &[i64],
    ) -> Result<std::collections::HashMap<i64, i64>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT file_version_id, count(*) AS "chunks!"
               FROM file_version_chunks WHERE file_version_id = ANY($1)
               GROUP BY file_version_id"#,
            versions,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.file_version_id, row.chunks))
            .collect())
    }

    pub async fn version_chunks(
        &self,
        file_version_id: i64,
    ) -> Result<Vec<VersionChunk>, DatabaseError> {
        let rows = sqlx::query!(
            "SELECT chunk_offset, chunk_id FROM file_version_chunks
             WHERE file_version_id = $1 ORDER BY chunk_offset",
            file_version_id,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                Some(VersionChunk {
                    offset: row.chunk_offset,
                    chunk_id: row.chunk_id.try_into().ok()?,
                })
            })
            .collect())
    }

    /// The BLAKE3 content hash of a file version (D-017).
    ///
    /// # Panics
    /// If the column holds something other than 32 bytes, which its CHECK
    /// constraint rules out.
    pub async fn content_hash(&self, file_version_id: i64) -> Result<[u8; 32], DatabaseError> {
        let hash = sqlx::query_scalar!(
            "SELECT content_hash FROM file_versions WHERE id = $1",
            file_version_id,
        )
        .fetch_one(self.pool())
        .await?;
        Ok(hash
            .try_into()
            .expect("the content_hash column is 32 bytes (CHECK)"))
    }

    /// The live entries `roots` and everything below them, parents before
    /// their children.
    pub async fn subtree(
        &self,
        library_id: LibraryId,
        roots: &[NodeId],
    ) -> Result<Vec<SubtreeEntry>, DatabaseError> {
        let roots: Vec<i64> = roots.iter().map(|node| node.get()).collect();
        let rows = sqlx::query!(
            r#"WITH RECURSIVE tree AS (
                   SELECT e.node_id, e.name AS path, e.is_folder, e.file_version_id, e.valid_from
                   FROM entries e
                   WHERE e.library_id = $1 AND e.node_id = ANY($2) AND e.parent_node_id IS NOT NULL
                   UNION ALL
                   SELECT c.node_id, t.path || '/' || c.name, c.is_folder, c.file_version_id,
                          c.valid_from
                   FROM tree t
                   JOIN entries c ON c.library_id = $1 AND c.parent_node_id = t.node_id
                   WHERE t.is_folder
               )
               SELECT t.path AS "path!", t.is_folder AS "is_folder!", t.file_version_id,
                      v.size AS "size?",
                      extract(epoch FROM ch.created_at)::bigint AS "changed_at!"
               FROM tree t
               JOIN library_changes ch ON ch.library_id = $1 AND ch.seq = t.valid_from
               LEFT JOIN file_versions v ON v.id = t.file_version_id
               ORDER BY t.path COLLATE "C""#,
            library_id.get(),
            &roots,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SubtreeEntry {
                path: row.path,
                is_folder: row.is_folder,
                file_version_id: row.file_version_id,
                size: row.size,
                changed_at: row.changed_at,
            })
            .collect())
    }
}

/// A file version waiting to be committed (see [`Database::commit_file`]).
#[derive(Debug, Clone)]
pub(crate) struct FileCommit {
    pub parent: NodeId,
    pub name: EntryName,
    pub version: NewFileVersion,
    pub save_as: SaveAs,
}

/// Adds `commit` to change `seq` inside `transaction`, which holds the
/// library's row lock (`begin_change`).
async fn commit_in(
    transaction: &mut sqlx::PgConnection,
    library_id: LibraryId,
    seq: i64,
    author_id: UserId,
    commit: &FileCommit,
) -> Result<CommittedFile, TreeError> {
    let FileCommit {
        parent,
        name,
        version,
        save_as,
    } = commit;
    let (parent, save_as) = (*parent, *save_as);
    match live_entry(&mut *transaction, library_id, parent).await? {
        None => return Err(TreeError::NotFound),
        Some((_, false, _)) => return Err(TreeError::NotAFolder),
        Some(_) => {}
    }

    if let SaveAs::IfCurrent { base } = save_as {
        // The library row lock taken by `begin_change` keeps this true
        // until the commit.
        let current = sqlx::query!(
            "SELECT is_folder, file_version_id FROM entries
                 WHERE library_id = $1 AND parent_node_id = $2 AND name = $3",
            library_id.get(),
            parent.get(),
            name.as_str(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        match current {
            // A folder in the way is the same error as for any commit.
            Some(row) if row.is_folder => return Err(TreeError::IsAFolder),
            Some(row) if row.file_version_id == Some(base) => {}
            _ => return Err(TreeError::Changed),
        }
    }

    let chunk_ids: Vec<Vec<u8>> = version.chunk_ids.iter().map(|id| id.to_vec()).collect();
    let all_uploaded = sqlx::query_scalar!(
        r#"SELECT count(*) = (SELECT count(DISTINCT id) FROM unnest($2::bytea[]) id) AS "ok!"
               FROM library_chunks
               WHERE library_id = $1 AND chunk_id = ANY($2::bytea[])"#,
        library_id.get(),
        &chunk_ids,
    )
    .fetch_one(&mut *transaction)
    .await?;
    if !all_uploaded {
        return Err(TreeError::ChunksMissing);
    }

    let version_row = sqlx::query!(
        r#"INSERT INTO file_versions (library_id, size, content_hash, author_id)
               VALUES ($1,
                       (SELECT coalesce(sum(c.size), 0)
                        FROM unnest($2::bytea[]) AS u (id) JOIN chunks c ON c.id = u.id),
                       $3, $4)
               RETURNING id, size"#,
        library_id.get(),
        &chunk_ids,
        version.content_hash.as_slice(),
        author_id.get(),
    )
    .fetch_one(&mut *transaction)
    .await?;
    let file_version_id = version_row.id;
    // Each chunk's offset is the sum of the sizes before it.
    sqlx::query!(
        r#"INSERT INTO file_version_chunks (file_version_id, chunk_offset, chunk_id)
               SELECT $1,
                      coalesce(sum(c.size) OVER (ORDER BY u.ord
                               ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING), 0),
                      u.id
               FROM unnest($2::bytea[]) WITH ORDINALITY AS u (id, ord)
               JOIN chunks c ON c.id = u.id"#,
        file_version_id,
        &chunk_ids,
    )
    .execute(&mut *transaction)
    .await?;

    // The library row lock taken by `begin_change` keeps the free name
    // free until the commit.
    let name = match save_as {
        SaveAs::NewVersion | SaveAs::IfCurrent { .. } => name.clone(),
        SaveAs::NewFile => {
            free_name(
                &mut *transaction,
                library_id,
                parent,
                name,
                false,
                OnConflict::Number,
            )
            .await?
        }
    };
    let existing = sqlx::query!(
        "SELECT node_id, is_folder FROM entries
             WHERE library_id = $1 AND parent_node_id = $2 AND name = $3",
        library_id.get(),
        parent.get(),
        name.as_str(),
    )
    .fetch_optional(&mut *transaction)
    .await?;
    let (node_id, replaced) = match existing {
        Some(row) if row.is_folder => return Err(TreeError::IsAFolder),
        Some(row) => {
            sqlx::query!(
                "WITH old AS (
                         DELETE FROM entries WHERE library_id = $1 AND node_id = $2 RETURNING *
                     )
                     INSERT INTO entry_history (library_id, node_id, parent_node_id, name,
                                                is_folder, file_version_id, valid_from, valid_to)
                     SELECT library_id, node_id, parent_node_id, name, is_folder,
                            file_version_id, valid_from, $3
                     FROM old",
                library_id.get(),
                row.node_id,
                seq,
            )
            .execute(&mut *transaction)
            .await?;
            (row.node_id, true)
        }
        None => {
            let id = sqlx::query_scalar!(r#"SELECT nextval('node_ids') AS "id!""#)
                .fetch_one(&mut *transaction)
                .await?;
            (id, false)
        }
    };
    sqlx::query!(
        "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder,
                                  file_version_id, valid_from)
             VALUES ($1, $2, $3, $4, false, $5, $6)",
        library_id.get(),
        node_id,
        parent.get(),
        name.as_str(),
        file_version_id,
        seq,
    )
    .execute(&mut *transaction)
    .await?;
    Ok(CommittedFile {
        node_id: NodeId::new(node_id),
        name,
        file_version_id,
        size: version_row.size,
        replaced,
    })
}
