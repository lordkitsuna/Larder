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
    #[error("the file changed since it was opened")]
    Changed,
    #[error("a chunk must be between 1 byte and 16 MiB (40 bytes more when sealed)")]
    ChunkSize,
    #[error("the chunk's content does not match its id")]
    ChunkMismatch,
    #[error("you can only read this library")]
    ReadOnly,
    #[error("only the library's owner can do this")]
    OwnerOnly,
    #[error("no user has this name")]
    NoSuchUser,
    #[error("only people with the whole library can do this")]
    WholeLibraryOnly,
    #[error("this library is encrypted, so this can only be done in the browser")]
    Encrypted,
    #[error("the library's key data is not valid")]
    BadLibraryKey,
    #[error("you are not in a group of this name")]
    NoSuchGroup,
    #[error("a library is not shared with its owner")]
    ShareWithOwner,
    #[error("history must be kept for at least 30 days")]
    HistoryTooShort,
    #[error("not enough space: the library owner's quota is used up")]
    QuotaExceeded,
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
            TreeError::Changed => Self::Changed,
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

/// Where a request's paths lead (D-033): a whole library, or a folder of
/// one shared with the user, addressed by the share's id; then paths start
/// at that folder and nothing outside it can be reached.
#[derive(Debug, Clone)]
pub struct Scope {
    pub library: LibraryRecord,
    pub access: Access,
    /// The shared folder's path in the library; the root for a library.
    root: EntryPath,
}

impl Scope {
    /// The library's own id (not a share's).
    pub fn id(&self) -> LibraryId {
        self.library.id
    }

    /// The shared folder's name, when this is a folder share.
    pub fn folder_name(&self) -> Option<&EntryName> {
        self.root.names().last()
    }

    /// The path in the library of `path` as the user gave it. In an
    /// encrypted library every name must be a name hash, so no plaintext
    /// name is ever stored (D-040).
    pub(crate) fn real(&self, path: &EntryPath) -> Result<EntryPath, FilesError> {
        if self.library.encrypted && !path.names().iter().all(EntryName::is_name_hash) {
            return Err(FilesError::Encrypted);
        }
        Ok(self.root.concat(path))
    }

    /// Fails for an encrypted library: for what needs the server to read
    /// contents (previews, zips, links) or that the browser does itself.
    pub(crate) fn plain(&self) -> Result<(), FilesError> {
        if self.library.encrypted {
            Err(FilesError::Encrypted)
        } else {
            Ok(())
        }
    }

    /// The path inside this scope of the library path `real`, if it is
    /// inside.
    pub(crate) fn inside(&self, real: &EntryPath) -> Option<EntryPath> {
        real.strip_prefix(&self.root)
    }

    /// Fails for a folder share: trash, history of the library and its
    /// snapshots belong to the whole library.
    pub(crate) fn whole(&self) -> Result<(), FilesError> {
        if self.root.is_root() {
            Ok(())
        } else {
            Err(FilesError::WholeLibraryOnly)
        }
    }
}

/// The library `id` (or the library of folder share `id`), if `user` may
/// see it.
pub async fn library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<LibraryRecord, FilesError> {
    Ok(scope(database, user, id, Access::Read).await?.library)
}

/// The library `id` (or folder share `id`) and what `user` may do with it,
/// if they may see it (D-031, D-033).
pub async fn library_access(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<Scope, FilesError> {
    scope(database, user, id, Access::Read).await
}

/// The library `id`, if `user` may change its contents.
pub(crate) async fn writable(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<Scope, FilesError> {
    scope(database, user, id, Access::ReadWrite).await
}

/// The library `id`, if `user` owns it.
pub(crate) async fn owned(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<LibraryRecord, FilesError> {
    Ok(scope(database, user, id, Access::Owner).await?.library)
}

/// The scope `id` names for `user`, if their access allows `needed`. What
/// they can't see at all is "not found", so ids can't be probed.
pub(crate) async fn scope(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    needed: Access,
) -> Result<Scope, FilesError> {
    let found = match database.library_access(id, user.id).await? {
        Some((library, access)) => Some((library, access, EntryPath::root())),
        None => match database.folder_share_access(id, user.id).await? {
            // While the folder is deleted the share leads nowhere.
            Some((library, permission, node)) => match path_in(database, library.id, node).await {
                Ok(root) => Some((library, permission.access(), root)),
                Err(FilesError::NotFound) => None,
                Err(error) => return Err(error),
            },
            None => None,
        },
    };
    let (library, access, root) = found.ok_or(FilesError::LibraryNotFound)?;
    if access.allows(needed) {
        Ok(Scope {
            library,
            access,
            root,
        })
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
    let id = owned(database, user, id).await?.id;
    Ok(database.rename_library(id, &name).await?)
}

/// Deletes a library of `user` (it disappears at once; its rows are purged later).
pub async fn delete_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<(), FilesError> {
    let id = owned(database, user, id).await?.id;
    Ok(database.delete_library(id).await?)
}

/// The contents of the folder at `path`.
pub async fn list_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Vec<EntryRecord>, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    let (id, path) = (scope.id(), scope.real(path)?);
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
    let scope = writable(database, user, id).await?;
    // The whole path, so the new name is checked too.
    scope.real(path)?;
    let (id, parent_path) = (scope.id(), scope.real(&parent_path)?);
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
    let (scope, entry, parent) = entry_and_parent(database, user, id, path).await?;
    scope.real(&EntryPath::root().join(name.clone()))?;
    database
        .move_entry(
            scope.id(),
            entry,
            parent,
            Some(name),
            OnConflict::Fail,
            user.id,
        )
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
    let (scope, entry, _) = entry_and_parent(database, user, id, path).await?;
    let target = folder_node(database, &scope, target).await?;
    Ok(database
        .move_entry(scope.id(), entry, target, None, OnConflict::Number, user.id)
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
    let (scope, entry, _) = entry_and_parent(database, user, id, path).await?;
    let target = folder_node(database, &scope, target).await?;
    let adding = crate::quota::subtree_size(database, &scope.library, &[entry]).await?;
    crate::quota::ensure_room(database, &scope.library, adding).await?;
    let (name, _) = database
        .copy_entry(scope.id(), entry, target, user.id)
        .await?;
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
    let (scope, nodes) = children_named(database, user, id, folder, names).await?;
    let target = folder_node(database, &scope, target).await?;
    Ok(database
        .move_entries(scope.id(), &nodes, target, user.id)
        .await?)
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
    let (scope, nodes) = children_named(database, user, id, folder, names).await?;
    let target = folder_node(database, &scope, target).await?;
    let adding = crate::quota::subtree_size(database, &scope.library, &nodes).await?;
    crate::quota::ensure_room(database, &scope.library, adding).await?;
    let (names, _) = database
        .copy_entries(scope.id(), &nodes, target, user.id)
        .await?;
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
    let (scope, nodes) = children_named(database, user, id, folder, names).await?;
    Ok(database.delete_entries(scope.id(), &nodes, user.id).await?)
}

/// Creates an empty file at `path`; fails if something has that name.
pub async fn create_file(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(), FilesError> {
    let scope = writable(database, user, id).await?;
    let real = scope.real(path)?;
    if database
        .resolve_path(scope.id(), real.names())
        .await?
        .is_some()
    {
        return Err(FilesError::NameTaken);
    }
    crate::uploads::commit_file(database, user, id, path, &[]).await?;
    Ok(())
}

/// The scope and the nodes of the entries `names` in the folder `folder`,
/// after the access check; all must exist.
async fn children_named(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    folder: &EntryPath,
    names: &[EntryName],
) -> Result<(Scope, Vec<NodeId>), FilesError> {
    let scope = writable(database, user, id).await?;
    let parent = folder_node(database, &scope, folder).await?;
    let children = database.list_folder(scope.id(), parent).await?;
    let nodes = names
        .iter()
        .map(|name| {
            children
                .iter()
                .find(|child| child.name == name.as_str())
                .map(|child| child.node_id)
                .ok_or(FilesError::NotFound)
        })
        .collect::<Result<_, _>>()?;
    Ok((scope, nodes))
}

/// The scope, the node of the entry at `path` and of its folder, after the
/// access check. The scope's root itself can't be renamed or moved.
async fn entry_and_parent(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(Scope, NodeId, NodeId), FilesError> {
    let (parent_path, _) = path.split_last().ok_or(FilesError::IsRoot)?;
    let scope = writable(database, user, id).await?;
    let entry = database
        .resolve_path(scope.id(), scope.real(path)?.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    let parent = folder_node(database, &scope, &parent_path).await?;
    Ok((scope, entry.node_id, parent))
}

/// The node of the folder at `path` (as the user gave it).
async fn folder_node(
    database: &Database,
    scope: &Scope,
    path: &EntryPath,
) -> Result<NodeId, FilesError> {
    let folder = database
        .resolve_path(scope.id(), scope.real(path)?.names())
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
    let scope = writable(database, user, id).await?;
    let id = scope.id();
    // Below the scope's root, which exists.
    let base = scope.real(&EntryPath::root())?;
    let base_depth = base.names().len();
    let real = scope.real(path)?;
    let names = real.names();
    let mut parent = database
        .resolve_path(id, base.names())
        .await?
        .ok_or(FilesError::LibraryNotFound)?;
    for depth in base_depth + 1..=names.len() {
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
    let scope = writable(database, user, id).await?;
    let entry = database
        .resolve_path(scope.id(), scope.real(path)?.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    Ok(database
        .delete_entry(scope.id(), entry.node_id, user.id)
        .await?)
}

/// The library's trash, newest deletes first.
pub async fn list_trash(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<Vec<TrashRecord>, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    scope.whole()?;
    Ok(database.list_trash(scope.id()).await?)
}

/// Deletes everything in the library's trash for good (D-057): only its
/// owner may. Returns how many entries (files and folders, those inside
/// deleted folders included) went.
pub async fn empty_trash(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<u64, FilesError> {
    let id = owned(database, user, id).await?.id;
    Ok(database.empty_trash(id).await?)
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
    let scope = writable(database, user, id).await?;
    scope.whole()?;
    crate::quota::ensure_not_full(database, &scope.library).await?;
    let id = scope.id();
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
    let scope = scope(database, user, id, Access::Read).await?;
    scope.whole()?;
    let id = scope.id();
    let since = database.oldest_snapshot(id).await?;
    Ok(database
        .list_changes(id, since, before, None, None, limit)
        .await?)
}

/// What [`filtered_changes`] picks (D-061).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeFilter {
    /// Changes before this one.
    pub before: Option<i64>,
    /// Changes made before this time, in seconds since 1970.
    pub until: Option<i64>,
    /// Changes to entries whose names contain this (ignoring case).
    pub name: Option<String>,
}

/// The library's changes that `filter` picks, newest first, at most
/// `limit`. Encrypted libraries' names are sealed: a name filter finds
/// nothing there.
pub async fn filtered_changes(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    filter: &ChangeFilter,
    limit: i64,
) -> Result<Vec<ChangeRecord>, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    scope.whole()?;
    let id = scope.id();
    let since = database.oldest_snapshot(id).await?;
    let pattern = filter
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| format!("%{}%", crate::search::escape_like(name)));
    Ok(database
        .list_changes(
            id,
            since,
            filter.before,
            filter.until,
            pattern.as_deref(),
            limit,
        )
        .await?)
}

/// The most entries [`change_items`] lists.
pub const CHANGE_ITEMS_LIMIT: usize = 200;

/// What change `seq` did, entry by entry (D-061): at most
/// [`CHANGE_ITEMS_LIMIT`], top-level entries of added or deleted folders
/// only. Entries whose history the library no longer keeps are missing.
pub async fn change_items(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    seq: i64,
) -> Result<Vec<larder_db::ChangedItem>, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    scope.whole()?;
    let limit = i64::try_from(CHANGE_ITEMS_LIMIT).unwrap_or(i64::MAX);
    Ok(database.change_items(scope.id(), seq, limit).await?)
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
    let scope = scope(database, user, id, Access::Read).await?;
    scope.whole()?;
    let id = scope.id();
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
    let scope = scope(database, user, id, Access::Read).await?;
    scope.whole()?;
    let id = scope.id();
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
    let scope = writable(database, user, id).await?;
    scope.whole()?;
    crate::quota::ensure_not_full(database, &scope.library).await?;
    let id = scope.id();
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
    let library = owned(database, user, id).await?;
    crate::quota::ensure_not_full(database, &library).await?;
    let id = library.id;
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
    let scope = scope(database, user, id, Access::Read).await?;
    scope.whole()?;
    Ok(database.library_space(scope.id()).await?)
}

/// Sets how many days a library of `user` keeps history: `None` keeps
/// everything, deleted entries too; otherwise at least [`TRASH_DAYS`].
pub async fn set_history_days(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    days: Option<i32>,
) -> Result<(), FilesError> {
    let id = owned(database, user, id).await?.id;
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
pub(crate) async fn path_in(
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
    let (scope, node) = live_file(database, user, id, path, Access::Read).await?;
    Ok(database.file_history(scope.id(), node).await?)
}

/// Makes an earlier version of the file at `path` its current one.
pub async fn restore_file_version(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    file_version_id: i64,
) -> Result<(), FilesError> {
    let (scope, node) = live_file(database, user, id, path, Access::ReadWrite).await?;
    crate::quota::ensure_not_full(database, &scope.library).await?;
    Ok(database
        .restore_version(scope.id(), node, file_version_id, user.id)
        .await?)
}

/// The scope and the node of the file at `path`, after checking `user` has
/// `needed`.
async fn live_file(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    needed: Access,
) -> Result<(Scope, NodeId), FilesError> {
    let scope = scope(database, user, id, needed).await?;
    let entry = database
        .resolve_path(scope.id(), scope.real(path)?.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if entry.is_folder {
        return Err(FilesError::IsAFolder);
    }
    Ok((scope, entry.node_id))
}
