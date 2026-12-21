//! Server functions for sharing libraries (D-031).

use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

use crate::files_api::LibraryList;

/// A user a library is shared with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInfo {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    /// `"r"` or `"rw"`.
    pub permission: String,
}

/// A group a library is shared with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupShareInfo {
    pub group_id: i64,
    pub name: String,
    /// `"r"` or `"rw"`.
    pub permission: String,
}

/// A user offered when choosing whom to share with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserChoice {
    pub username: String,
    pub display_name: String,
}

#[cfg(feature = "ssr")]
fn permission(text: &str) -> Result<larder_core::Permission, ServerFnError> {
    larder_core::Permission::parse(text)
        .ok_or_else(|| ServerFnError::new("Choose read-only or read-write."))
}

/// The users a library of the signed-in user is shared with.
#[server(endpoint = "library_shares")]
pub async fn library_shares(id: String) -> Result<Vec<ShareInfo>, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let shares =
        larder_service::library_shares(&services.database, &user, server::library_id(&id)?)
            .await
            .map_err(server::files_error)?;
    Ok(shares
        .into_iter()
        .map(|share| ShareInfo {
            user_id: share.user.id.get(),
            username: share.user.username.to_string(),
            display_name: share.user.display_name,
            permission: share.permission.as_str().to_owned(),
        })
        .collect())
}

/// Shares a library with the user called `username` (`permission` is `"r"`
/// or `"rw"`), or changes their permission.
#[server(endpoint = "share_library")]
pub async fn share_library(
    id: String,
    username: String,
    permission: String,
) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    larder_service::share_library(
        &services.database,
        &user,
        server::library_id(&id)?,
        &username,
        self::permission(&permission)?,
    )
    .await
    .map_err(server::files_error)?;
    Ok(())
}

/// Ends a library's share with the user `user_id`.
#[server(endpoint = "unshare_library")]
pub async fn unshare_library(id: String, user_id: i64) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    larder_service::unshare_library(
        &services.database,
        &user,
        server::library_id(&id)?,
        larder_core::UserId::new(user_id),
    )
    .await
    .map_err(server::files_error)?;
    Ok(())
}

/// Other users whose username or display name starts with `prefix`.
#[server(endpoint = "find_users")]
pub async fn find_users(prefix: String) -> Result<Vec<UserChoice>, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let users = larder_service::find_users(&services.database, &user, &prefix)
        .await
        .map_err(server::files_error)?;
    Ok(users
        .into_iter()
        .map(|user| UserChoice {
            username: user.username.to_string(),
            display_name: user.display_name,
        })
        .collect())
}

/// The libraries others have shared with the signed-in user.
#[server(endpoint = "shared_libraries")]
pub async fn shared_libraries() -> Result<LibraryList, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let shared = larder_service::shared_with_me(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    Ok(LibraryList {
        now: server::now(),
        libraries: shared
            .into_iter()
            .map(|shared| {
                let mut info = server::library_info(&shared.library, shared.permission.access());
                info.owner = Some(if shared.owner.display_name.is_empty() {
                    shared.owner.username.to_string()
                } else {
                    shared.owner.display_name
                });
                info
            })
            .collect(),
    })
}

/// The groups a library of the signed-in user is shared with.
#[server(endpoint = "library_group_shares")]
pub async fn library_group_shares(id: String) -> Result<Vec<GroupShareInfo>, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let shares =
        larder_service::library_group_shares(&services.database, &user, server::library_id(&id)?)
            .await
            .map_err(server::files_error)?;
    Ok(shares
        .into_iter()
        .map(|share| GroupShareInfo {
            group_id: share.group.id,
            name: share.group.name,
            permission: share.permission.as_str().to_owned(),
        })
        .collect())
}

/// Shares a library with one of the signed-in user's groups, or changes the
/// group's permission.
#[server(endpoint = "share_library_with_group")]
pub async fn share_library_with_group(
    id: String,
    group_id: i64,
    permission: String,
) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    larder_service::share_library_with_group(
        &services.database,
        &user,
        server::library_id(&id)?,
        group_id,
        self::permission(&permission)?,
    )
    .await
    .map_err(server::files_error)
}

/// Ends a library's share with a group.
#[server(endpoint = "unshare_library_group")]
pub async fn unshare_library_group(id: String, group_id: i64) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    larder_service::unshare_library_group(
        &services.database,
        &user,
        server::library_id(&id)?,
        group_id,
    )
    .await
    .map_err(server::files_error)
}
