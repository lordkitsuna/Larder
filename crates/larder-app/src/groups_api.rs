//! Server functions for groups (D-032), and the data they return.

use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

use crate::files_api::LibraryInfo;

/// A group the user is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: i64,
    pub name: String,
    /// The user's role: `"owner"`, `"admin"` or `"member"`.
    pub role: String,
    pub members: i64,
}

/// A member of a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInfo {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub role: String,
}

/// A group's page: its members and libraries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupShown {
    pub now: i64,
    pub group: GroupInfo,
    /// The signed-in user's id, to tell their own row.
    pub me: i64,
    pub members: Vec<MemberInfo>,
    pub libraries: Vec<LibraryInfo>,
}

/// The rules of `larder_core::GroupRole`, for showing only the actions the
/// server would allow.
pub fn may_add_members(role: &str) -> bool {
    matches!(role, "owner" | "admin")
}

/// Whether `role` may remove a member whose role is `other`.
pub fn may_remove(role: &str, other: &str) -> bool {
    match role {
        "owner" => other != "owner",
        "admin" => other == "member",
        _ => false,
    }
}

/// Labels of the roles.
pub fn role_label(role: &str) -> &'static str {
    match role {
        "owner" => "Owner",
        "admin" => "Admin",
        _ => "Member",
    }
}

#[cfg(feature = "ssr")]
pub(crate) mod server {
    use larder_service::GroupError;
    use leptos::prelude::ServerFnError;

    use super::GroupInfo;

    /// A message for the person using the interface.
    pub fn group_error(error: GroupError) -> ServerFnError {
        if let GroupError::Database(error) = &error {
            leptos::logging::error!("group operation failed: {error}");
            return ServerFnError::new("Something went wrong. Please try again later.");
        }
        let message = error.to_string();
        let mut chars = message.chars();
        let capitalised = chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect::<String>())
            .unwrap_or_default();
        ServerFnError::new(format!("{capitalised}."))
    }

    pub fn group_info(summary: larder_service::GroupSummary) -> GroupInfo {
        GroupInfo {
            id: summary.group.id,
            name: summary.group.name,
            role: summary.role.as_str().to_owned(),
            members: summary.members,
        }
    }
}

/// The groups the signed-in user is in.
#[server(endpoint = "groups")]
pub async fn my_groups() -> Result<Vec<GroupInfo>, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let groups = larder_service::my_groups(&services.database, &user)
        .await
        .map_err(server::group_error)?;
    Ok(groups.into_iter().map(server::group_info).collect())
}

/// Creates a group the signed-in user owns.
#[server(endpoint = "create_group")]
pub async fn create_group(name: String) -> Result<i64, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let group = larder_service::create_group(&services.database, &user, &name)
        .await
        .map_err(server::group_error)?;
    Ok(group.id)
}

/// A group's members and libraries, for a member.
#[server(endpoint = "group")]
pub async fn group_details(id: i64) -> Result<GroupShown, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let database = &services.database;
    let (group, role) = larder_service::group(database, &user, id)
        .await
        .map_err(server::group_error)?;
    let members = larder_service::group_members(database, &user, id)
        .await
        .map_err(server::group_error)?;
    let libraries = larder_service::group_libraries(database, &user, id)
        .await
        .map_err(server::group_error)?;
    let folders = larder_service::group_folders(database, &user, id)
        .await
        .map_err(server::group_error)?;
    Ok(GroupShown {
        now: files::now(),
        group: GroupInfo {
            id: group.id,
            name: group.name,
            role: role.as_str().to_owned(),
            members: i64::try_from(members.len()).unwrap_or(i64::MAX),
        },
        me: user.id.get(),
        members: members
            .into_iter()
            .map(|member| MemberInfo {
                user_id: member.user.id.get(),
                username: member.user.username.to_string(),
                display_name: member.user.display_name,
                role: member.role.as_str().to_owned(),
            })
            .collect(),
        libraries: libraries
            .into_iter()
            .map(|shared| {
                let mut info = files::library_info(&shared.library, shared.permission.access());
                info.owner = Some(files::owner_name(shared.owner));
                info
            })
            .chain(folders.into_iter().map(files::folder_info))
            .collect(),
    })
}

/// Adds the user called `username` to a group.
#[server(endpoint = "add_group_member")]
pub async fn add_group_member(id: i64, username: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::add_group_member(&services.database, &user, id, &username)
        .await
        .map_err(server::group_error)?;
    Ok(())
}

/// Removes a member from a group.
#[server(endpoint = "remove_group_member")]
pub async fn remove_group_member(id: i64, user_id: i64) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::remove_group_member(
        &services.database,
        &user,
        id,
        larder_core::UserId::new(user_id),
    )
    .await
    .map_err(server::group_error)
}

/// Makes a member an admin, or a plain member again.
#[server(endpoint = "set_group_admin")]
pub async fn set_group_admin(id: i64, user_id: i64, admin: bool) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::set_group_admin(
        &services.database,
        &user,
        id,
        larder_core::UserId::new(user_id),
        admin,
    )
    .await
    .map_err(server::group_error)
}

/// Leaves a group.
#[server(endpoint = "leave_group")]
pub async fn leave_group(id: i64) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::leave_group(&services.database, &user, id)
        .await
        .map_err(server::group_error)
}

/// Renames a group.
#[server(endpoint = "rename_group")]
pub async fn rename_group(id: i64, name: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::rename_group(&services.database, &user, id, &name)
        .await
        .map_err(server::group_error)
}

/// Deletes a group.
#[server(endpoint = "delete_group")]
pub async fn delete_group(id: i64) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::delete_group(&services.database, &user, id)
        .await
        .map_err(server::group_error)
}
