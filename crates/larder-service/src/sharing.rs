//! Sharing libraries with users (D-031). Only a library's owner shares it,
//! sees its shares or changes them.

use larder_core::LibraryId;
use larder_core::Permission;
use larder_core::UserId;
use larder_core::Username;
use larder_db::Database;
use larder_db::GroupShareRecord;
use larder_db::ShareRecord;
use larder_db::SharedLibrary;
use larder_db::UserRecord;

use crate::libraries::FilesError;
use crate::libraries::owned;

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
