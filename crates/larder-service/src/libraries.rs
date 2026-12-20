//! Libraries and their trees, with access checks: for now a user may only see
//! and change their own libraries (sharing comes in phase 8).

use larder_core::EntryName;
use larder_core::EntryPath;
use larder_core::InvalidName;
use larder_core::LibraryId;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::EntryRecord;
use larder_db::LibraryError;
use larder_db::LibraryRecord;
use larder_db::TreeError;
use larder_db::UserRecord;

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
    #[error("the library's root folder cannot be deleted")]
    IsRoot,
    #[error("a folder with this name already exists here")]
    IsAFolder,
    #[error("some chunks of the file have not been uploaded to this library")]
    ChunksMissing,
    #[error("a chunk must be between 1 byte and 16 MiB")]
    ChunkSize,
    #[error("the chunk's content does not match its id")]
    ChunkMismatch,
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

/// The library `id`, if `user` may see it.
pub async fn library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<LibraryRecord, FilesError> {
    database
        .library(id)
        .await?
        .filter(|library| library.owner_id == user.id)
        .ok_or(FilesError::LibraryNotFound)
}

/// Renames a library of `user`.
pub async fn rename_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    name: &str,
) -> Result<(), FilesError> {
    let name: EntryName = name.parse()?;
    library(database, user, id).await?;
    Ok(database.rename_library(id, &name).await?)
}

/// Deletes a library of `user` (it disappears at once; its rows are purged later).
pub async fn delete_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<(), FilesError> {
    library(database, user, id).await?;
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
    library(database, user, id).await?;
    let parent = database
        .resolve_path(id, parent_path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    database
        .create_folder(id, parent.node_id, name, user.id)
        .await?;
    Ok(())
}

/// Makes sure a folder exists at `path`, creating it and any missing folders
/// above it (`mkdir -p`). Fails with `NotAFolder` if a file is in the way.
pub async fn ensure_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(), FilesError> {
    library(database, user, id).await?;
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
    library(database, user, id).await?;
    let entry = database
        .resolve_path(id, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    Ok(database.delete_entry(id, entry.node_id, user.id).await?)
}
