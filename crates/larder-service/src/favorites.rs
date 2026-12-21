//! Favorites (D-050): files, folders and libraries a user starred, kept by
//! node so they follow renames and moves.

use std::collections::HashSet;

use larder_core::Access;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_db::Database;
use larder_db::UserRecord;

use crate::libraries::FilesError;
use crate::libraries::path_in;
use crate::libraries::scope;

/// A starred item the user can still reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Favorite {
    /// The library or folder share it was starred through.
    pub scope: LibraryId,
    /// The library's name, or the shared folder's.
    pub scope_name: String,
    /// The item's path inside the scope; the root for a whole library.
    pub path: EntryPath,
    pub is_folder: bool,
    /// Names in it are hashes (D-039).
    pub encrypted: bool,
    /// Seconds since 1970.
    pub starred_at: i64,
}

/// Stars (`starred`) or unstars the item at `path` of the library or folder
/// share `id`, which `user` must be able to read.
pub async fn set_favorite(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    starred: bool,
) -> Result<(), FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    let entry = database
        .resolve_path(scope.id(), scope.real(path)?.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if starred {
        database
            .add_favorite(user.id, id, scope.id(), entry.node_id)
            .await?;
    } else {
        database.remove_favorite(user.id, id, entry.node_id).await?;
    }
    Ok(())
}

/// Everything `user` starred and can still reach, newest first. Items
/// deleted, moved out of a shared folder or no longer shared are left out.
pub async fn favorites(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<Favorite>, FilesError> {
    let mut found = Vec::new();
    for favorite in database.favorites_of(user.id).await? {
        let reached = async {
            let scope = scope(database, user, favorite.scope, Access::Read).await?;
            let real = path_in(database, favorite.library, favorite.node).await?;
            Ok::<_, FilesError>((scope, real))
        };
        let (scope, real) = match reached.await {
            Ok(reached) => reached,
            Err(error @ (FilesError::Database(_) | FilesError::Storage(_))) => return Err(error),
            Err(_) => continue,
        };
        let Some(path) = scope.inside(&real) else {
            continue;
        };
        let Some(entry) = database
            .resolve_path(favorite.library, real.names())
            .await?
        else {
            continue;
        };
        let scope_name = match scope.folder_name() {
            Some(name) => name.to_string(),
            None => scope.library.name.to_string(),
        };
        found.push(Favorite {
            scope: favorite.scope,
            scope_name,
            path,
            is_folder: entry.is_folder,
            encrypted: scope.library.encrypted,
            starred_at: favorite.created_at,
        });
    }
    Ok(found)
}

/// The nodes `user` starred through the library or folder share `id`.
pub async fn favorite_nodes(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<HashSet<NodeId>, FilesError> {
    Ok(database.favorite_nodes(user.id, id).await?)
}

/// The libraries and folder shares `user` starred as a whole.
pub async fn starred_libraries(
    database: &Database,
    user: &UserRecord,
) -> Result<HashSet<LibraryId>, FilesError> {
    Ok(database.starred_scopes(user.id).await?)
}
