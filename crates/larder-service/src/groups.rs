//! Groups (D-032): any user may create one and owns it; what each role may
//! do is `larder_core::GroupRole`'s rules. Groups a user is not in are
//! "not found" to them.

use larder_core::GroupRole;
use larder_core::UserId;
use larder_core::Username;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::GroupNameError;
use larder_db::GroupRecord;
use larder_db::GroupSummary;
use larder_db::MemberRecord;
use larder_db::SharedLibrary;
use larder_db::UserRecord;

/// Longest group name, in characters.
const MAX_NAME: usize = 80;

/// Why a group operation failed.
#[derive(Debug, thiserror::Error)]
pub enum GroupError {
    #[error("the group does not exist")]
    NotFound,
    #[error("a group name has 1 to 80 characters and no control characters")]
    InvalidName,
    #[error("a group with this name already exists")]
    NameTaken,
    #[error("your role in the group does not allow this")]
    NotAllowed,
    #[error("no user has this name")]
    NoSuchUser,
    #[error("they are already a member")]
    AlreadyMember,
    #[error("they are not a member")]
    NotAMember,
    #[error("the owner can't leave the group; delete it instead")]
    OwnerCannotLeave,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl From<GroupNameError> for GroupError {
    fn from(error: GroupNameError) -> Self {
        match error {
            GroupNameError::Taken => Self::NameTaken,
            GroupNameError::Database(error) => Self::Database(error),
        }
    }
}

/// `name` trimmed, if it is a valid group name.
fn group_name(name: &str) -> Result<&str, GroupError> {
    let name = name.trim();
    let length = name.chars().count();
    if (1..=MAX_NAME).contains(&length) && !name.chars().any(char::is_control) {
        Ok(name)
    } else {
        Err(GroupError::InvalidName)
    }
}

/// Creates a group owned by `user`.
pub async fn create_group(
    database: &Database,
    user: &UserRecord,
    name: &str,
) -> Result<GroupRecord, GroupError> {
    Ok(database.create_group(group_name(name)?, user.id).await?)
}

/// The groups `user` is in.
pub async fn my_groups(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<GroupSummary>, GroupError> {
    Ok(database.groups_of(user.id).await?)
}

/// The group and `user`'s role in it, if they are a member.
pub async fn group(
    database: &Database,
    user: &UserRecord,
    id: i64,
) -> Result<(GroupRecord, GroupRole), GroupError> {
    database
        .group_role(id, user.id)
        .await?
        .ok_or(GroupError::NotFound)
}

/// The group's members, for a member.
pub async fn group_members(
    database: &Database,
    user: &UserRecord,
    id: i64,
) -> Result<Vec<MemberRecord>, GroupError> {
    group(database, user, id).await?;
    Ok(database.group_members(id).await?)
}

/// The libraries shared with the group, for a member.
pub async fn group_libraries(
    database: &Database,
    user: &UserRecord,
    id: i64,
) -> Result<Vec<SharedLibrary>, GroupError> {
    group(database, user, id).await?;
    Ok(database.group_libraries(id).await?)
}

/// The folders shared with the group (D-033).
pub async fn group_folders(
    database: &Database,
    user: &UserRecord,
    id: i64,
) -> Result<Vec<crate::sharing::ReceivedFolder>, GroupError> {
    group(database, user, id).await?;
    let shares = database.group_folders(id).await?;
    Ok(crate::sharing::live_folders(database, shares).await?)
}

/// Adds the user called `username` as a member.
pub async fn add_group_member(
    database: &Database,
    user: &UserRecord,
    id: i64,
    username: &str,
) -> Result<UserRecord, GroupError> {
    let (_, role) = group(database, user, id).await?;
    if !role.can_add_members() {
        return Err(GroupError::NotAllowed);
    }
    let username: Username = username
        .trim()
        .parse()
        .map_err(|_| GroupError::NoSuchUser)?;
    let member = database
        .user_by_username(&username)
        .await?
        .ok_or(GroupError::NoSuchUser)?;
    if database.add_group_member(id, member.id).await? {
        Ok(member)
    } else {
        Err(GroupError::AlreadyMember)
    }
}

/// Removes the member `member`, if `user`'s role allows it.
pub async fn remove_group_member(
    database: &Database,
    user: &UserRecord,
    id: i64,
    member: UserId,
) -> Result<(), GroupError> {
    let (_, role) = group(database, user, id).await?;
    let their_role = database
        .member_role(id, member)
        .await?
        .ok_or(GroupError::NotAMember)?;
    if member == user.id || !role.can_remove(their_role) {
        return Err(GroupError::NotAllowed);
    }
    database.remove_group_member(id, member).await?;
    Ok(())
}

/// Makes the member `member` an admin, or a plain member again (owner only).
pub async fn set_group_admin(
    database: &Database,
    user: &UserRecord,
    id: i64,
    member: UserId,
    admin: bool,
) -> Result<(), GroupError> {
    let (_, role) = group(database, user, id).await?;
    if !role.can_manage_group() || member == user.id {
        return Err(GroupError::NotAllowed);
    }
    if database.set_group_admin(id, member, admin).await? {
        Ok(())
    } else {
        Err(GroupError::NotAMember)
    }
}

/// Leaves the group (not its owner).
pub async fn leave_group(
    database: &Database,
    user: &UserRecord,
    id: i64,
) -> Result<(), GroupError> {
    let (_, role) = group(database, user, id).await?;
    if !role.can_leave() {
        return Err(GroupError::OwnerCannotLeave);
    }
    database.remove_group_member(id, user.id).await?;
    Ok(())
}

/// Renames the group (owner only).
pub async fn rename_group(
    database: &Database,
    user: &UserRecord,
    id: i64,
    name: &str,
) -> Result<(), GroupError> {
    let (_, role) = group(database, user, id).await?;
    if !role.can_manage_group() {
        return Err(GroupError::NotAllowed);
    }
    Ok(database.rename_group(id, group_name(name)?).await?)
}

/// Deletes the group (owner only); its shares end with it.
pub async fn delete_group(
    database: &Database,
    user: &UserRecord,
    id: i64,
) -> Result<(), GroupError> {
    let (_, role) = group(database, user, id).await?;
    if !role.can_manage_group() {
        return Err(GroupError::NotAllowed);
    }
    Ok(database.delete_group(id).await?)
}

#[cfg(test)]
mod tests {
    use super::group_name;

    #[test]
    fn names_are_trimmed_and_checked() {
        assert_eq!(group_name("  Team A ").ok(), Some("Team A"));
        assert!(group_name("   ").is_err());
        assert!(group_name("tab\there").is_err());
        assert!(group_name(&"x".repeat(80)).is_ok());
        assert!(group_name(&"x".repeat(81)).is_err());
    }
}
