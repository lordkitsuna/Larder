//! Libraries and their trees, with access checks: every operation first
//! checks the user's [`Access`] to the library (D-031).

use larder_core::Access;
use larder_core::EntryName;
use larder_core::EntryPath;
use larder_core::InvalidName;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_db::ChangeRecord;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::EntryRecord;
use larder_db::LibraryError;
use larder_db::LibraryRecord;
use larder_db::OnConflict;
use larder_db::TRASH_DAYS;
use larder_db::TrashRecord;
use larder_db::TreeError;
use larder_db::UserRecord;
use larder_db::VersionRecord;

/// Why a library or file operation failed. Libraries the user may not see are
/// reported as [`FilesError::LibraryNotFound`], so ids of other users'
/// libraries can't be probed.
#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    #[error("the library does not exist")]
    LibraryNotFound,
    #[error("the file or folder does not exist")]
    NotFound,
    #[error("not a folder")]
    NotAFolder,
    #[error(transparent)]
    InvalidName(#[from] InvalidName),
    #[error("you already have a library with this name")]
    LibraryNameTaken,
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
    #[error("a chunk must be between 1 byte and 16 MiB")]
    ChunkSize,
    #[error("the chunk's content does not match its id")]
    ChunkMismatch,
    #[error("you can only read this library")]
    ReadOnly,
    #[error("only the library's owner can do this")]
    OwnerOnly,
    #[error("no user has this name")]
    NoSuchUser,
    #[error("you are not in a group of this name")]
    NoSuchGroup,
    #[error("a library is not shared with its owner")]
    ShareWithOwner,
    #[error("history must be kept for at least 30 days")]
    HistoryTooShort,
    #[error("reading the upload failed: {0}")]
    Body(String),
    #[error("storing the data failed: {0}")]
    Storage(String),
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl From<LibraryError> for FilesError {
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::NotFound => Self::LibraryNotFound,
            LibraryError::NameTaken => Self::LibraryNameTaken,
            LibraryError::Database(error) => Self::Database(error),
        }
    }
}

impl From<TreeError> for FilesError {
    fn from(error: TreeError) -> Self {
        match error {
            TreeError::LibraryNotFound => Self::LibraryNotFound,
            TreeError::NotFound => Self::NotFound,
            TreeError::NotAFolder => Self::NotAFolder,
            TreeError::NameTaken => Self::NameTaken,
            TreeError::IsRoot => Self::IsRoot,
            TreeError::IsAFolder => Self::IsAFolder,
            TreeError::ChunksMissing => Self::ChunksMissing,
            TreeError::IntoItself => Self::IntoItself,
            TreeError::Database(error) => Self::Database(error),
        }
    }
}

/// The libraries `user` owns, by name.
pub async fn list_libraries(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<LibraryRecord>, FilesError> {
    Ok(database.libraries_owned_by(user.id).await?)
}

/// Creates a library owned by `user`.
pub async fn create_library(
    database: &Database,
    user: &UserRecord,
    name: &str,
) -> Result<LibraryRecord, FilesError> {
    let name: EntryName = name.parse()?;
    Ok(database.create_library(user.id, &name).await?)
}

/// The library `id`, if `user` may see it (D-031).
pub async fn library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<LibraryRecord, FilesError> {
    Ok(library_with(database, user, id, Access::Read).await?.0)
}

/// The library `id` and what `user` may do with it, if they may see it.
pub async fn library_access(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<(LibraryRecord, Access), FilesError> {
    library_with(database, user, id, Access::Read).await
}

/// The library `id`, if `user` may change its contents.
pub(crate) async fn writable(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<LibraryRecord, FilesError> {
    Ok(library_with(database, user, id, Access::ReadWrite).await?.0)
}

/// The library `id`, if `user` owns it.
pub(crate) async fn owned(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<LibraryRecord, FilesError> {
    Ok(library_with(database, user, id, Access::Owner).await?.0)
}

/// The library `id` and `user`'s access, if it allows `needed`. A library
/// they can't see at all is "not found", so its id can't be probed.
async fn library_with(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    needed: Access,
) -> Result<(LibraryRecord, Access), FilesError> {
    let (library, access) = database
        .library_access(id, user.id)
        .await?
        .ok_or(FilesError::LibraryNotFound)?;
    if access.allows(needed) {
        Ok((library, access))
    } else if needed == Access::Owner {
        Err(FilesError::OwnerOnly)
    } else {
        Err(FilesError::ReadOnly)
    }
}

/// Renames a library of `user`.
pub async fn rename_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    name: &str,
) -> Result<(), FilesError> {
    let name: EntryName = name.parse()?;
    owned(database, user, id).await?;
    Ok(database.rename_library(id, &name).await?)
}

/// Deletes a library of `user` (it disappears at once; its rows are purged later).
pub async fn delete_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<(), FilesError> {
    owned(database, user, id).await?;
    Ok(database.delete_library(id).await?)
}

/// The contents of the folder at `path`.
pub async fn list_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Vec<EntryRecord>, FilesError> {
    library(database, user, id).await?;
    let folder = database
        .resolve_path(id, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if !folder.is_folder {
        return Err(FilesError::NotAFolder);
    }
    Ok(database.list_folder(id, folder.node_id).await?)
}

/// Creates an empty folder at `path`; its parent must exist.
pub async fn create_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(), FilesError> {
    let (parent_path, name) = path.split_last().ok_or(FilesError::NameTaken)?;
    writable(database, user, id).await?;
    let parent = database
        .resolve_path(id, parent_path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    database
        .create_folder(id, parent.node_id, name, user.id)
        .await?;
    Ok(())
}

/// Renames the entry at `path` to `name`; fails if the name is taken.
pub async fn rename_path(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    name: &EntryName,
) -> Result<(), FilesError> {
    let (entry, parent) = entry_and_parent(database, user, id, path).await?;
    database
        .move_entry(id, entry, parent, Some(name), OnConflict::Fail, user.id)
        .await?;
    Ok(())
}

/// Moves the entry at `path` into the folder `target`; a taken name becomes
/// "name (1).ext". Returns the name it got.
pub async fn move_path(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    target: &EntryPath,
) -> Result<EntryName, FilesError> {
    let (entry, _) = entry_and_parent(database, user, id, path).await?;
    let target = folder_node(database, id, target).await?;
    Ok(database
        .move_entry(id, entry, target, None, OnConflict::Number, user.id)
        .await?)
}

/// Copies the entry at `path` with everything in it into the folder `target`;
/// a taken name becomes "name (1).ext". Returns the name it got.
pub async fn copy_path(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    target: &EntryPath,
) -> Result<EntryName, FilesError> {
    let (entry, _) = entry_and_parent(database, user, id, path).await?;
    let target = folder_node(database, id, target).await?;
    let (name, _) = database.copy_entry(id, entry, target, user.id).await?;
    Ok(name)
}

/// Moves the entries `names` of the folder `folder` into the folder `target`
/// as one change. Returns the names they got.
pub async fn move_paths(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    folder: &EntryPath,
    names: &[EntryName],
    target: &EntryPath,
) -> Result<Vec<EntryName>, FilesError> {
    let nodes = children_named(database, user, id, folder, names).await?;
    let target = folder_node(database, id, target).await?;
    Ok(database.move_entries(id, &nodes, target, user.id).await?)
}

/// Copies the entries `names` of the folder `folder` into the folder `target`
/// as one change. Returns the names the copies got.
pub async fn copy_paths(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    folder: &EntryPath,
    names: &[EntryName],
    target: &EntryPath,
) -> Result<Vec<EntryName>, FilesError> {
    let nodes = children_named(database, user, id, folder, names).await?;
    let target = folder_node(database, id, target).await?;
    let (names, _) = database.copy_entries(id, &nodes, target, user.id).await?;
    Ok(names)
}

/// Deletes the entries `names` of the folder `folder` with everything in
/// them, as one change. Returns how many entries were removed.
pub async fn delete_paths(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    folder: &EntryPath,
    names: &[EntryName],
) -> Result<u64, FilesError> {
    let nodes = children_named(database, user, id, folder, names).await?;
    Ok(database.delete_entries(id, &nodes, user.id).await?)
}

/// Creates an empty file at `path`; fails if something has that name.
pub async fn create_file(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(), FilesError> {
    writable(database, user, id).await?;
    if database.resolve_path(id, path.names()).await?.is_some() {
        return Err(FilesError::NameTaken);
    }
    crate::uploads::commit_file(database, user, id, path, &[]).await?;
    Ok(())
}

/// The nodes of the entries `names` in the folder `folder`, after the access
/// check; all must exist.
async fn children_named(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    folder: &EntryPath,
    names: &[EntryName],
) -> Result<Vec<NodeId>, FilesError> {
    writable(database, user, id).await?;
    let parent = folder_node(database, id, folder).await?;
    let children = database.list_folder(id, parent).await?;
    names
        .iter()
        .map(|name| {
            children
                .iter()
                .find(|child| child.name == name.as_str())
                .map(|child| child.node_id)
                .ok_or(FilesError::NotFound)
        })
        .collect()
}

/// The node of the entry at `path` and of its folder, after the access check.
async fn entry_and_parent(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(NodeId, NodeId), FilesError> {
    let (parent_path, _) = path.split_last().ok_or(FilesError::IsRoot)?;
    writable(database, user, id).await?;
    let entry = database
        .resolve_path(id, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    let parent = folder_node(database, id, &parent_path).await?;
    Ok((entry.node_id, parent))
}

async fn folder_node(
    database: &Database,
    id: LibraryId,
    path: &EntryPath,
) -> Result<NodeId, FilesError> {
    let folder = database
        .resolve_path(id, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if !folder.is_folder {
        return Err(FilesError::NotAFolder);
    }
    Ok(folder.node_id)
}

/// Makes sure a folder exists at `path`, creating it and any missing folders
/// above it (`mkdir -p`). Fails with `NotAFolder` if a file is in the way.
pub async fn ensure_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(), FilesError> {
    writable(database, user, id).await?;
    let names = path.names();
    let mut parent = database
        .resolve_path(id, &[])
        .await?
        .ok_or(FilesError::LibraryNotFound)?;
    for depth in 1..=names.len() {
        let existing = match database.resolve_path(id, &names[..depth]).await? {
            Some(entry) => entry,
            None => {
                match database
                    .create_folder(id, parent.node_id, &names[depth - 1], user.id)
                    .await
                {
                    // Another upload created it meanwhile: fine.
                    Ok(_) | Err(TreeError::NameTaken) => {}
                    Err(error) => return Err(error.into()),
                }
                database
                    .resolve_path(id, &names[..depth])
                    .await?
                    .ok_or(FilesError::NotFound)?
            }
        };
        if !existing.is_folder {
            return Err(FilesError::NotAFolder);
        }
        parent = existing;
    }
    Ok(())
}

/// Deletes the file or folder at `path` with everything in it. Returns how many
/// entries were removed.
pub async fn delete_path(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<u64, FilesError> {
    if path.is_root() {
        return Err(FilesError::IsRoot);
    }
    writable(database, user, id).await?;
    let entry = database
        .resolve_path(id, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    Ok(database.delete_entry(id, entry.node_id, user.id).await?)
}

/// The library's trash, newest deletes first.
pub async fn list_trash(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<Vec<TrashRecord>, FilesError> {
    library(database, user, id).await?;
    Ok(database.list_trash(id).await?)
}

/// Puts a trash item back (see `Database::restore_from_trash`). Returns the
/// path it got.
pub async fn restore_from_trash(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    node: NodeId,
    deleted_seq: i64,
) -> Result<EntryPath, FilesError> {
    writable(database, user, id).await?;
    let (folder, name) = database
        .restore_from_trash(id, node, deleted_seq, user.id)
        .await?;
    Ok(path_in(database, id, folder).await?.join(name))
}

/// The library's changes, newest first: at most `limit`, all before `before`
/// if given.
pub async fn list_changes(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<ChangeRecord>, FilesError> {
    library(database, user, id).await?;
    let since = database.oldest_snapshot(id).await?;
    Ok(database.list_changes(id, since, before, limit).await?)
}

/// Fails with `NotFound` unless the snapshot after change `seq` is still
/// whole: within the library's history period (D-027).
pub(crate) async fn snapshot_kept(
    database: &Database,
    id: LibraryId,
    seq: i64,
) -> Result<(), FilesError> {
    if seq < database.oldest_snapshot(id).await? {
        return Err(FilesError::NotFound);
    }
    Ok(())
}

/// The change `seq` of the library.
pub async fn change(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    seq: i64,
) -> Result<ChangeRecord, FilesError> {
    library(database, user, id).await?;
    snapshot_kept(database, id, seq).await?;
    database.change(id, seq).await?.ok_or(FilesError::NotFound)
}

/// The contents of the folder at `path` as it was after change `seq`.
pub async fn list_folder_at(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    seq: i64,
    path: &EntryPath,
) -> Result<Vec<EntryRecord>, FilesError> {
    library(database, user, id).await?;
    snapshot_kept(database, id, seq).await?;
    let folder = database
        .resolve_path_at(id, seq, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if !folder.is_folder {
        return Err(FilesError::NotAFolder);
    }
    Ok(database.list_folder_at(id, seq, folder.node_id).await?)
}

/// Restores the entry at `path` as it was after change `seq` (see
/// `Database::restore_from_snapshot`). Returns the path it has now.
pub async fn restore_from_snapshot(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    seq: i64,
    path: &EntryPath,
) -> Result<EntryPath, FilesError> {
    if path.is_root() {
        return Err(FilesError::IsRoot);
    }
    writable(database, user, id).await?;
    snapshot_kept(database, id, seq).await?;
    let entry = database
        .resolve_path_at(id, seq, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    let (folder, name) = database
        .restore_from_snapshot(id, seq, entry.node_id, user.id)
        .await?;
    Ok(path_in(database, id, folder).await?.join(name))
}

/// Makes the whole library as it was after change `seq`, as one change.
/// Returns whether anything changed.
pub async fn restore_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    seq: i64,
) -> Result<bool, FilesError> {
    owned(database, user, id).await?;
    snapshot_kept(database, id, seq).await?;
    Ok(database.restore_library(id, seq, user.id).await?)
}

/// Bytes a library of `user` takes in the store: (current files, history
/// only).
pub async fn library_space(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<(i64, i64), FilesError> {
    library(database, user, id).await?;
    Ok(database.library_space(id).await?)
}

/// Sets how many days a library of `user` keeps history: `None` keeps
/// everything, deleted entries too; otherwise at least [`TRASH_DAYS`].
pub async fn set_history_days(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    days: Option<i32>,
) -> Result<(), FilesError> {
    owned(database, user, id).await?;
    if days.is_some_and(|days| days < TRASH_DAYS) {
        return Err(FilesError::HistoryTooShort);
    }
    if database.set_history_days(id, days).await? {
        Ok(())
    } else {
        Err(FilesError::LibraryNotFound)
    }
}

/// The path of the live folder `folder`.
async fn path_in(
    database: &Database,
    id: LibraryId,
    folder: NodeId,
) -> Result<EntryPath, FilesError> {
    let names = database
        .path_of(id, folder)
        .await?
        .ok_or(FilesError::NotFound)?;
    let mut path = EntryPath::root();
    for name in names {
        path = path.join(name.parse()?);
    }
    Ok(path)
}

/// The versions of the file at `path`, newest first.
pub async fn file_history(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Vec<VersionRecord>, FilesError> {
    let node = live_file(database, user, id, path, Access::Read).await?;
    Ok(database.file_history(id, node).await?)
}

/// Makes an earlier version of the file at `path` its current one.
pub async fn restore_file_version(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    file_version_id: i64,
) -> Result<(), FilesError> {
    let node = live_file(database, user, id, path, Access::ReadWrite).await?;
    Ok(database
        .restore_version(id, node, file_version_id, user.id)
        .await?)
}

/// The node of the file at `path`, after checking `user` has `needed`.
async fn live_file(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    needed: Access,
) -> Result<NodeId, FilesError> {
    library_with(database, user, id, needed).await?;
    let entry = database
        .resolve_path(id, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if entry.is_folder {
        return Err(FilesError::IsAFolder);
    }
    Ok(entry.node_id)
}
