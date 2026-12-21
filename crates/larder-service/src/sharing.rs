//! Sharing libraries and folders with users, groups and everyone (D-031
//! to D-034). Only a library's owner shares it,
//! sees its shares or changes them.

use larder_core::EntryName;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::Permission;
use larder_core::UserId;
use larder_core::Username;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::FolderShareRecord;
use larder_db::GroupShareRecord;
use larder_db::LibraryRecord;
use larder_db::OutgoingShare;
use larder_db::Recipient;
use larder_db::ShareRecord;
use larder_db::SharedFolder;
use larder_db::SharedLibrary;
use larder_db::UserRecord;

use crate::libraries::FilesError;
use crate::libraries::owned;
use crate::libraries::path_in;

/// Users offered when choosing whom to share with.
const FOUND_USERS: i64 = 10;

/// Shares the library with the user called `username`, or changes the
/// permission they have.
pub async fn share_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    username: &str,
    permission: Permission,
) -> Result<UserRecord, FilesError> {
    let library = owned(database, user, id).await?;
    let username: Username = username
        .trim()
        .parse()
        .map_err(|_| FilesError::NoSuchUser)?;
    let recipient = database
        .user_by_username(&username)
        .await?
        .ok_or(FilesError::NoSuchUser)?;
    if recipient.id == library.owner_id {
        return Err(FilesError::ShareWithOwner);
    }
    database.share_library(id, recipient.id, permission).await?;
    Ok(recipient)
}

/// Ends the library's share with the user `recipient`.
pub async fn unshare_library(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    recipient: UserId,
) -> Result<(), FilesError> {
    owned(database, user, id).await?;
    database.unshare_library(id, recipient).await?;
    Ok(())
}

/// The users the library is shared with.
pub async fn library_shares(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<Vec<ShareRecord>, FilesError> {
    owned(database, user, id).await?;
    Ok(database.library_shares(id).await?)
}

/// The libraries others have shared with `user`.
pub async fn shared_with_me(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<SharedLibrary>, FilesError> {
    Ok(database.libraries_shared_with(user.id).await?)
}

/// Other users whose username or display name starts with `prefix`.
pub async fn find_users(
    database: &Database,
    user: &UserRecord,
    prefix: &str,
) -> Result<Vec<UserRecord>, FilesError> {
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return Ok(Vec::new());
    }
    Ok(database.find_users(prefix, user.id, FOUND_USERS).await?)
}

/// Shares the library with the group `group`, which the owner must be in,
/// or changes the group's permission (D-032).
pub async fn share_library_with_group(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    group: i64,
    permission: Permission,
) -> Result<(), FilesError> {
    owned(database, user, id).await?;
    if database.member_role(group, user.id).await?.is_none() {
        return Err(FilesError::NoSuchGroup);
    }
    database
        .share_library_with_group(id, group, permission)
        .await?;
    Ok(())
}

/// Ends the library's share with the group `group`.
pub async fn unshare_library_group(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    group: i64,
) -> Result<(), FilesError> {
    owned(database, user, id).await?;
    database.unshare_library_group(id, group).await?;
    Ok(())
}

/// The groups the library is shared with.
pub async fn library_group_shares(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<Vec<GroupShareRecord>, FilesError> {
    owned(database, user, id).await?;
    Ok(database.library_group_shares(id).await?)
}

/// Whom to share a folder with, as the owner names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderRecipient {
    /// A username.
    User(String),
    /// A group the owner is in.
    Group(i64),
}

/// A folder shared with the user: the share, and the folder's name now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFolder {
    pub share: SharedFolder,
    pub name: EntryName,
}

/// The node of the folder at `path` of the library `id` owned by `user`;
/// the root can't be shared as a folder (share the library instead).
async fn own_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<(LibraryRecord, NodeId), FilesError> {
    if path.is_root() {
        return Err(FilesError::IsRoot);
    }
    let library = owned(database, user, id).await?;
    let folder = database
        .resolve_path(library.id, path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if !folder.is_folder {
        return Err(FilesError::NotAFolder);
    }
    Ok((library, folder.node_id))
}

/// Shares the folder at `path` with `recipient` or changes their
/// permission (D-033). Returns the share's id.
pub async fn share_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    recipient: FolderRecipient,
    permission: Permission,
) -> Result<LibraryId, FilesError> {
    let (library, node) = own_folder(database, user, id, path).await?;
    let recipient = match recipient {
        FolderRecipient::User(username) => {
            let username: Username = username
                .trim()
                .parse()
                .map_err(|_| FilesError::NoSuchUser)?;
            let found = database
                .user_by_username(&username)
                .await?
                .ok_or(FilesError::NoSuchUser)?;
            if found.id == library.owner_id {
                return Err(FilesError::ShareWithOwner);
            }
            Recipient::User(found.id)
        }
        FolderRecipient::Group(group) => {
            if database.member_role(group, user.id).await?.is_none() {
                return Err(FilesError::NoSuchGroup);
            }
            Recipient::Group(group)
        }
    };
    Ok(database
        .share_folder(library.id, node, recipient, permission)
        .await?)
}

/// Ends the folder share `share` of the library `id`.
pub async fn unshare_folder(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    share: LibraryId,
) -> Result<(), FilesError> {
    let library = owned(database, user, id).await?;
    database.unshare_folder(library.id, share).await?;
    Ok(())
}

/// The shares of the folder at `path`.
pub async fn folder_shares(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Vec<FolderShareRecord>, FilesError> {
    let (library, node) = own_folder(database, user, id, path).await?;
    Ok(database.folder_shares(library.id, node).await?)
}

/// The folders shared with `user` themselves, leaving out deleted ones.
pub async fn folders_shared_with_me(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<ReceivedFolder>, FilesError> {
    let shares = database.folders_shared_with(user.id).await?;
    Ok(live_folders(database, shares).await?)
}

/// `shares` with their folders' names, leaving out deleted folders.
pub(crate) async fn live_folders(
    database: &Database,
    shares: Vec<SharedFolder>,
) -> Result<Vec<ReceivedFolder>, DatabaseError> {
    let mut folders = Vec::with_capacity(shares.len());
    for share in shares {
        match path_in(database, share.library.id, share.node).await {
            Ok(path) => {
                if let Some(name) = path.names().last() {
                    let name = name.clone();
                    folders.push(ReceivedFolder { share, name });
                }
            }
            Err(FilesError::Database(error)) => return Err(error),
            // Deleted (or, impossibly, a stored name no longer valid).
            Err(_) => {}
        }
    }
    Ok(folders)
}

/// Shares the library with every user (`Some`), or stops (`None`) (D-034).
pub async fn share_with_all(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    permission: Option<Permission>,
) -> Result<(), FilesError> {
    let library = owned(database, user, id).await?;
    Ok(database.share_with_all(library.id, permission).await?)
}

/// The permission everyone has to the library, if it is shared with all.
pub async fn public_share(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<Option<Permission>, FilesError> {
    let library = owned(database, user, id).await?;
    Ok(database.public_share(library.id).await?)
}

/// The libraries other users have shared with everyone.
pub async fn shared_with_all(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<SharedLibrary>, FilesError> {
    Ok(database.libraries_shared_with_all(user.id).await?)
}

/// One share `user` has made, for Share Admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeShare {
    pub share: OutgoingShare,
    /// Where it is in the library: the root for a library share, the
    /// folder's path for a folder share, `None` while the folder is deleted.
    pub path: Option<EntryPath>,
}

/// Everything `user` has shared: libraries and folders, with whom.
pub async fn my_shares(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<MadeShare>, FilesError> {
    let shares = database.outgoing_shares(user.id).await?;
    let mut made = Vec::with_capacity(shares.len());
    for share in shares {
        let path = match share.folder {
            None => Some(EntryPath::root()),
            Some((_, node)) => match path_in(database, share.library, node).await {
                Ok(path) => Some(path),
                Err(FilesError::Database(error)) => return Err(error.into()),
                Err(_) => None,
            },
        };
        made.push(MadeShare { share, path });
    }
    Ok(made)
}
