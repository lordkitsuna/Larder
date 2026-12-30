//! A library's file tree: listing folders, resolving paths, and changes that
//! take the next change sequence number (D-003, D-015).

use larder_core::EntryName;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;
use sqlx::PgConnection;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::database::is_unique_violation;

/// A live file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRecord {
    pub node_id: NodeId,
    /// Empty for the root folder.
    pub name: String,
    pub is_folder: bool,
    /// Change that last wrote this entry.
    pub changed_seq: i64,
    /// When that change happened, in seconds since 1970.
    pub changed_at: i64,
    /// Files only: the current version's id and size in bytes.
    pub file_version_id: Option<i64>,
    pub size: Option<i64>,
}

/// What a move or copy does when the name is taken in the target folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    /// Fail with [`TreeError::NameTaken`] (renaming).
    Fail,
    /// Use the first free "name (n).ext" (moving and copying).
    Number,
}

/// Why a tree operation failed.
#[derive(Debug, thiserror::Error)]
pub enum TreeError {
    #[error("the library does not exist")]
    LibraryNotFound,
    #[error("the file or folder does not exist")]
    NotFound,
    #[error("not a folder")]
    NotAFolder,
    #[error("an item with this name already exists here")]
    NameTaken,
    #[error("this cannot be done to the library's root folder")]
    IsRoot,
    #[error("a folder with this name already exists here")]
    IsAFolder,
    #[error("some chunks of the file have not been uploaded to this library")]
    ChunksMissing,
    #[error("a folder cannot be moved or copied into itself")]
    IntoItself,
    #[error("the file changed since it was opened")]
    Changed,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl From<sqlx::Error> for TreeError {
    fn from(error: sqlx::Error) -> Self {
        if is_unique_violation(&error) {
            Self::NameTaken
        } else {
            Self::Database(error.into())
        }
    }
}

/// Takes the library's next change sequence number and records the change.
/// Updating the library row locks it until the transaction ends, so changes to
/// one library are serialised and their numbers follow commit order (D-015).
pub(crate) async fn begin_change(
    connection: &mut PgConnection,
    library_id: LibraryId,
    author_id: UserId,
    description: &str,
) -> Result<i64, TreeError> {
    let seq = sqlx::query_scalar!(
        "UPDATE libraries SET head_seq = head_seq + 1, updated_at = now()
         WHERE id = $1 AND deleted_at IS NULL
         RETURNING head_seq",
        library_id.get(),
    )
    .fetch_optional(&mut *connection)
    .await?
    .ok_or(TreeError::LibraryNotFound)?;
    sqlx::query!(
        "INSERT INTO library_changes (library_id, seq, author_id, description)
         VALUES ($1, $2, $3, $4)",
        library_id.get(),
        seq,
        author_id.get(),
        description,
    )
    .execute(&mut *connection)
    .await?;
    Ok(seq)
}

/// Locks the live library's row until the transaction ends, as
/// `begin_change` does. Operations that look at the tree before they can
/// describe their change take it first, so nothing changes the tree between
/// their checks and their writes.
pub(crate) async fn lock_library(
    connection: &mut PgConnection,
    library_id: LibraryId,
) -> Result<(), TreeError> {
    sqlx::query_scalar!(
        "SELECT id FROM libraries WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        library_id.get(),
    )
    .fetch_optional(connection)
    .await?
    .ok_or(TreeError::LibraryNotFound)?;
    Ok(())
}

/// The live entry `node_id`, if any.
pub(crate) async fn live_entry(
    connection: &mut PgConnection,
    library_id: LibraryId,
    node_id: NodeId,
) -> Result<Option<(String, bool, bool)>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT name, is_folder, parent_node_id IS NULL AS "is_root!"
           FROM entries WHERE library_id = $1 AND node_id = $2"#,
        library_id.get(),
        node_id.get(),
    )
    .fetch_optional(connection)
    .await?;
    Ok(row.map(|row| (row.name, row.is_folder, row.is_root)))
}

impl Database {
    /// The live entry at `path` (names from the root down; empty for the
    /// root), if every step exists.
    pub async fn resolve_path(
        &self,
        library_id: LibraryId,
        path: &[EntryName],
    ) -> Result<Option<EntryRecord>, DatabaseError> {
        let names: Vec<&str> = path.iter().map(EntryName::as_str).collect();
        let row = sqlx::query!(
            r#"WITH RECURSIVE walk (node_id, depth) AS (
                   SELECT root_node_id, 0 FROM libraries
                   WHERE id = $1 AND deleted_at IS NULL
                   UNION ALL
                   SELECT e.node_id, w.depth + 1
                   FROM walk w JOIN entries e
                     ON e.library_id = $1 AND e.parent_node_id = w.node_id
                    AND e.name = ($2::text[])[w.depth + 1]
                   WHERE w.depth < cardinality($2::text[])
               )
               SELECT e.node_id, e.name, e.is_folder, e.valid_from, e.file_version_id,
                      extract(epoch FROM c.created_at)::bigint AS "changed_at!",
                      v.size AS "size?"
               FROM walk w
               JOIN entries e ON e.library_id = $1 AND e.node_id = w.node_id
               JOIN library_changes c ON c.library_id = $1 AND c.seq = e.valid_from
               LEFT JOIN file_versions v ON v.id = e.file_version_id
               WHERE w.depth = cardinality($2::text[])"#,
            library_id.get(),
            &names as &[&str],
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| EntryRecord {
            node_id: NodeId::new(row.node_id),
            name: row.name,
            is_folder: row.is_folder,
            changed_seq: row.valid_from,
            changed_at: row.changed_at,
            file_version_id: row.file_version_id,
            size: row.size,
        }))
    }

    /// The live children of a folder, by name.
    pub async fn list_folder(
        &self,
        library_id: LibraryId,
        folder: NodeId,
    ) -> Result<Vec<EntryRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT e.node_id, e.name, e.is_folder, e.valid_from, e.file_version_id,
                      extract(epoch FROM c.created_at)::bigint AS "changed_at!",
                      v.size AS "size?"
               FROM entries e
               JOIN library_changes c ON c.library_id = e.library_id AND c.seq = e.valid_from
               LEFT JOIN file_versions v ON v.id = e.file_version_id
               WHERE e.library_id = $1 AND e.parent_node_id = $2
               ORDER BY e.name"#,
            library_id.get(),
            folder.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| EntryRecord {
                node_id: NodeId::new(row.node_id),
                name: row.name,
                is_folder: row.is_folder,
                changed_seq: row.valid_from,
                changed_at: row.changed_at,
                file_version_id: row.file_version_id,
                size: row.size,
            })
            .collect())
    }

    /// Renames the entry `node_id` (`name`) and/or moves it into the folder
    /// `target`: one row, however big a folder is. Returns the name it got.
    pub async fn move_entry(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
        target: NodeId,
        name: Option<&EntryName>,
        on_conflict: OnConflict,
        author_id: UserId,
    ) -> Result<EntryName, TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        lock_library(&mut transaction, library_id).await?;
        let source = source_entry(&mut transaction, library_id, node_id).await?;
        check_target(&mut transaction, library_id, &source, target).await?;
        let wanted = name.cloned().unwrap_or_else(|| source.name.clone());
        if source.parent == target && wanted == source.name {
            return Ok(wanted);
        }
        let description = if source.parent == target {
            format!("Renamed \"{}\" to \"{wanted}\"", source.name)
        } else {
            format!("Moved \"{}\"", source.name)
        };
        let seq = begin_change(&mut transaction, library_id, author_id, &description).await?;
        let name = move_row(
            &mut transaction,
            library_id,
            &source,
            target,
            &wanted,
            on_conflict,
            seq,
        )
        .await?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(name)
    }

    /// Moves several entries into the folder `target` as one change; taken
    /// names are numbered. Entries already in `target` stay. Returns the
    /// names they got, in order.
    pub async fn move_entries(
        &self,
        library_id: LibraryId,
        nodes: &[NodeId],
        target: NodeId,
        author_id: UserId,
    ) -> Result<Vec<EntryName>, TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        lock_library(&mut transaction, library_id).await?;
        let sources = sources(&mut transaction, library_id, nodes, target).await?;
        let moving: Vec<&Source> = sources
            .iter()
            .filter(|source| source.parent != target)
            .collect();
        if moving.is_empty() {
            return Ok(sources.into_iter().map(|source| source.name).collect());
        }
        let seq = begin_change(
            &mut transaction,
            library_id,
            author_id,
            &describe("Moved", &moving),
        )
        .await?;
        let mut names = Vec::with_capacity(sources.len());
        for source in &sources {
            names.push(if source.parent == target {
                source.name.clone()
            } else {
                move_row(
                    &mut transaction,
                    library_id,
                    source,
                    target,
                    &source.name,
                    OnConflict::Number,
                    seq,
                )
                .await?
            });
        }
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(names)
    }

    /// Copies the entry `node_id` with everything below it into the folder
    /// `target`; copied files share their versions (no content is copied).
    /// Returns the name it got and how many entries were created.
    pub async fn copy_entry(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
        target: NodeId,
        author_id: UserId,
    ) -> Result<(EntryName, u64), TreeError> {
        let (mut names, copied) = self
            .copy_entries(library_id, &[node_id], target, author_id)
            .await?;
        Ok((names.remove(0), copied))
    }

    /// Copies several entries (with everything below them) into the folder
    /// `target` as one change, one statement each; taken names are numbered.
    /// Returns the names the copies got, in order, and how many entries were
    /// created.
    pub async fn copy_entries(
        &self,
        library_id: LibraryId,
        nodes: &[NodeId],
        target: NodeId,
        author_id: UserId,
    ) -> Result<(Vec<EntryName>, u64), TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        lock_library(&mut transaction, library_id).await?;
        let sources = sources(&mut transaction, library_id, nodes, target).await?;
        let all: Vec<&Source> = sources.iter().collect();
        let seq = begin_change(
            &mut transaction,
            library_id,
            author_id,
            &describe("Copied", &all),
        )
        .await?;
        let mut names = Vec::with_capacity(sources.len());
        let mut copied = 0;
        for source in &sources {
            let name = free_name(
                &mut transaction,
                library_id,
                target,
                &source.name,
                source.is_folder,
                OnConflict::Number,
            )
            .await?;
            // `mapped` is materialized, so each row draws its new id once and
            // the self-join maps every old parent to its copy.
            copied += sqlx::query!(
                "WITH RECURSIVE tree AS (
                     SELECT node_id, parent_node_id, name, is_folder, file_version_id
                     FROM entries WHERE library_id = $1 AND node_id = $2
                     UNION ALL
                     SELECT e.node_id, e.parent_node_id, e.name, e.is_folder, e.file_version_id
                     FROM entries e JOIN tree t ON e.library_id = $1 AND e.parent_node_id = t.node_id
                     WHERE t.is_folder
                 ), mapped AS MATERIALIZED (
                     SELECT tree.*, nextval('node_ids') AS new_id FROM tree
                 )
                 INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder,
                                      file_version_id, valid_from)
                 SELECT $1, m.new_id,
                        CASE WHEN m.node_id = $2 THEN $3::bigint ELSE p.new_id END,
                        CASE WHEN m.node_id = $2 THEN $4::text ELSE m.name END,
                        m.is_folder, m.file_version_id, $5
                 FROM mapped m LEFT JOIN mapped p ON p.node_id = m.parent_node_id",
                library_id.get(),
                source.node.get(),
                target.get(),
                name.as_str(),
                seq,
            )
            .execute(&mut *transaction)
            .await?
            .rows_affected();
            names.push(name);
        }
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok((names, copied))
    }

    /// Creates an empty folder `name` in the folder `parent`.
    pub async fn create_folder(
        &self,
        library_id: LibraryId,
        parent: NodeId,
        name: &EntryName,
        author_id: UserId,
    ) -> Result<NodeId, TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        let seq = begin_change(
            &mut transaction,
            library_id,
            author_id,
            &format!("Created folder \"{name}\""),
        )
        .await?;
        match live_entry(&mut transaction, library_id, parent).await? {
            None => return Err(TreeError::NotFound),
            Some((_, false, _)) => return Err(TreeError::NotAFolder),
            Some(_) => {}
        }
        let node_id = sqlx::query_scalar!(
            r#"INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, valid_from)
               VALUES ($1, nextval('node_ids'), $2, $3, true, $4)
               RETURNING node_id"#,
            library_id.get(),
            parent.get(),
            name.as_str(),
            seq,
        )
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(NodeId::new(node_id))
    }

    /// Deletes a file or a folder with everything in it: the rows move from
    /// `entries` to `entry_history` in one statement (D-003). Returns how many
    /// rows moved. Time grows with the subtree: about 26,000 rows a second was
    /// measured (D-015).
    pub async fn delete_entry(
        &self,
        library_id: LibraryId,
        node_id: NodeId,
        author_id: UserId,
    ) -> Result<u64, TreeError> {
        self.delete_entries(library_id, &[node_id], author_id).await
    }

    /// Deletes several entries with everything in them as one change.
    pub async fn delete_entries(
        &self,
        library_id: LibraryId,
        nodes: &[NodeId],
        author_id: UserId,
    ) -> Result<u64, TreeError> {
        let mut transaction = self.pool().begin().await.map_err(DatabaseError::from)?;
        // Lock, then look first so the change can be described; the lock
        // keeps the entries from changing in between.
        lock_library(&mut transaction, library_id).await?;
        let mut sources = Vec::with_capacity(nodes.len());
        for &node in unique(nodes).iter() {
            sources.push(source_entry(&mut transaction, library_id, node).await?);
        }
        if sources.is_empty() {
            return Ok(0);
        }
        let all: Vec<&Source> = sources.iter().collect();
        let seq = begin_change(
            &mut transaction,
            library_id,
            author_id,
            &describe("Deleted", &all),
        )
        .await?;
        let ids: Vec<i64> = sources.iter().map(|source| source.node.get()).collect();
        // The walk only expands folders (files have no children), and the
        // DELETE takes the nodes themselves plus every child of a walked folder.
        let moved = sqlx::query!(
            "WITH RECURSIVE folders (node_id) AS (
                 SELECT node_id FROM entries
                 WHERE library_id = $1 AND node_id = ANY($2) AND is_folder
                 UNION ALL
                 SELECT e.node_id FROM entries e JOIN folders f
                   ON e.library_id = $1 AND e.parent_node_id = f.node_id
                 WHERE e.is_folder
             ), moved AS (
                 DELETE FROM entries e
                 WHERE e.library_id = $1
                   AND (e.node_id = ANY($2) OR e.parent_node_id IN (SELECT node_id FROM folders))
                 RETURNING e.*
             )
             INSERT INTO entry_history (library_id, node_id, parent_node_id, name, is_folder,
                                        file_version_id, valid_from, valid_to)
             SELECT library_id, node_id, parent_node_id, name, is_folder,
                    file_version_id, valid_from, $3
             FROM moved",
            library_id.get(),
            &ids,
            seq,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(moved)
    }
}

/// The entry a move or copy starts from.
struct Source {
    node: NodeId,
    name: EntryName,
    is_folder: bool,
    parent: NodeId,
}

async fn source_entry(
    connection: &mut PgConnection,
    library_id: LibraryId,
    node_id: NodeId,
) -> Result<Source, TreeError> {
    let row = sqlx::query!(
        "SELECT name, is_folder, parent_node_id FROM entries
         WHERE library_id = $1 AND node_id = $2",
        library_id.get(),
        node_id.get(),
    )
    .fetch_optional(connection)
    .await?
    .ok_or(TreeError::NotFound)?;
    let parent = row.parent_node_id.ok_or(TreeError::IsRoot)?;
    Ok(Source {
        node: node_id,
        // Stored names were valid when they were written.
        name: row.name.parse().map_err(|_| TreeError::NotFound)?,
        is_folder: row.is_folder,
        parent: NodeId::new(parent),
    })
}

/// `target` must be a live folder, and not `source` or a folder inside it.
async fn check_target(
    connection: &mut PgConnection,
    library_id: LibraryId,
    source: &Source,
    target: NodeId,
) -> Result<(), TreeError> {
    let row = sqlx::query!(
        r#"WITH RECURSIVE up (node_id, parent_node_id) AS (
               SELECT node_id, parent_node_id FROM entries
               WHERE library_id = $1 AND node_id = $2
               UNION ALL
               SELECT e.node_id, e.parent_node_id
               FROM entries e JOIN up ON e.library_id = $1 AND e.node_id = up.parent_node_id
           )
           SELECT t.is_folder,
                  EXISTS (SELECT 1 FROM up WHERE up.node_id = $3) AS "inside!"
           FROM entries t WHERE t.library_id = $1 AND t.node_id = $2"#,
        library_id.get(),
        target.get(),
        source.node.get(),
    )
    .fetch_optional(connection)
    .await?
    .ok_or(TreeError::NotFound)?;
    if !row.is_folder {
        return Err(TreeError::NotAFolder);
    }
    if row.inside {
        return Err(TreeError::IntoItself);
    }
    Ok(())
}

/// The name an entry called `wanted` gets in the folder `parent`: `wanted`
/// itself if free, else per `on_conflict`. Runs after `begin_change`, whose
/// library row lock keeps other changes from taking the name meanwhile.
pub(crate) async fn free_name(
    connection: &mut PgConnection,
    library_id: LibraryId,
    parent: NodeId,
    wanted: &EntryName,
    is_folder: bool,
    on_conflict: OnConflict,
) -> Result<EntryName, TreeError> {
    // A wider number leaves less room for the part of the name before it
    // (`numbered`), so the shortest such part over every width starts both
    // `wanted` and each numbered form.
    let stem_length = std::iter::successors(Some(1_u32), |n| n.checked_mul(10))
        .map(|n| common_prefix_length(wanted.as_str(), wanted.numbered(n, is_folder).as_str()))
        .min()
        .unwrap_or_default();
    let stem = wanted.as_str()[..stem_length].to_owned();
    let taken: std::collections::HashSet<String> = sqlx::query_scalar!(
        "SELECT name FROM entries
         WHERE library_id = $1 AND parent_node_id = $2 AND starts_with(name, $3)",
        library_id.get(),
        parent.get(),
        stem,
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .collect();
    if !taken.contains(wanted.as_str()) {
        return Ok(wanted.clone());
    }
    // Numbering an encrypted library's name hash would store a name that
    // is neither a hash nor readable (D-040): the browser picks names there.
    if on_conflict == OnConflict::Fail || library_is_encrypted(connection, library_id).await? {
        return Err(TreeError::NameTaken);
    }
    (1..=u32::MAX)
        .map(|n| wanted.numbered(n, is_folder))
        .find(|candidate| !taken.contains(candidate.as_str()))
        .ok_or(TreeError::NameTaken)
}

/// How many leading bytes `a` and `b` share, ending on a character boundary.
fn common_prefix_length(a: &str, b: &str) -> usize {
    let mut length = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(length) {
        length -= 1;
    }
    length
}

async fn library_is_encrypted(
    connection: &mut PgConnection,
    library_id: LibraryId,
) -> Result<bool, DatabaseError> {
    let encrypted = sqlx::query_scalar!(
        "SELECT encrypted FROM libraries WHERE id = $1",
        library_id.get(),
    )
    .fetch_optional(connection)
    .await?;
    Ok(encrypted.unwrap_or(false))
}

/// The ids without repeats, in their first order.
fn unique(nodes: &[NodeId]) -> Vec<NodeId> {
    let mut seen = std::collections::HashSet::new();
    nodes
        .iter()
        .copied()
        .filter(|node| seen.insert(*node))
        .collect()
}

/// The sources of a batch move or copy into `target`, each checked.
async fn sources(
    connection: &mut PgConnection,
    library_id: LibraryId,
    nodes: &[NodeId],
    target: NodeId,
) -> Result<Vec<Source>, TreeError> {
    let mut sources = Vec::with_capacity(nodes.len());
    for node in unique(nodes) {
        let source = source_entry(connection, library_id, node).await?;
        check_target(connection, library_id, &source, target).await?;
        sources.push(source);
    }
    Ok(sources)
}

/// `Moved "a"` for one entry, `Moved 3 items` for more.
fn describe(verb: &str, sources: &[&Source]) -> String {
    match sources {
        [one] => format!("{verb} \"{}\"", one.name),
        many => format!("{verb} {} items", many.len()),
    }
}

/// Puts `source` into `target` as `wanted` (or a free variant of it) and
/// keeps its old row in history.
async fn move_row(
    connection: &mut PgConnection,
    library_id: LibraryId,
    source: &Source,
    target: NodeId,
    wanted: &EntryName,
    on_conflict: OnConflict,
    seq: i64,
) -> Result<EntryName, TreeError> {
    let name = free_name(
        &mut *connection,
        library_id,
        target,
        wanted,
        source.is_folder,
        on_conflict,
    )
    .await?;
    sqlx::query!(
        "WITH old AS (
             SELECT * FROM entries WHERE library_id = $1 AND node_id = $2
         ), history AS (
             INSERT INTO entry_history (library_id, node_id, parent_node_id, name, is_folder,
                                        file_version_id, valid_from, valid_to)
             SELECT library_id, node_id, parent_node_id, name, is_folder, file_version_id,
                    valid_from, $5
             FROM old
         )
         UPDATE entries SET parent_node_id = $3, name = $4, valid_from = $5
         WHERE library_id = $1 AND node_id = $2",
        library_id.get(),
        source.node.get(),
        target.get(),
        name.as_str(),
        seq,
    )
    .execute(connection)
    .await?;
    Ok(name)
}
