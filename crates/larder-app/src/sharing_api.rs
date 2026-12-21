//! Server functions for sharing libraries and folders (D-031 to D-033).
//! Each takes the library's id and a `path`: `/` shares the whole library,
//! any other the folder there.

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

/// The libraries and folders others have shared with the signed-in user
/// themselves (D-031, D-033).
#[server(endpoint = "shared_libraries")]
pub async fn shared_libraries() -> Result<LibraryList, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let shared = larder_service::shared_with_me(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    let folders = larder_service::folders_shared_with_me(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    let mut list = LibraryList {
        now: server::now(),
        libraries: shared
            .into_iter()
            .map(|shared| {
                let mut info = server::library_info(&shared.library, shared.permission.access());
                info.owner = Some(server::owner_name(shared.owner));
                info
            })
            .chain(folders.into_iter().map(server::folder_info))
            .collect(),
    };
    server::mark_starred(&services, &user, &mut list.libraries).await?;
    Ok(list)
}

#[cfg(feature = "ssr")]
mod target {
    use larder_core::EntryPath;
    use larder_core::LibraryId;
    use larder_service::FolderShareRecord;
    use larder_service::Services;
    use larder_service::UserRecord;
    use leptos::prelude::ServerFnError;

    use crate::files_api::server;

    /// The library and the path a share request is about.
    pub fn parse(id: &str, path: &str) -> Result<(LibraryId, EntryPath), ServerFnError> {
        Ok((server::library_id(id)?, server::entry_path(path)?))
    }

    /// The shares of the folder at `path`.
    pub async fn folder(
        services: &Services,
        user: &UserRecord,
        id: LibraryId,
        path: &EntryPath,
    ) -> Result<Vec<FolderShareRecord>, ServerFnError> {
        larder_service::folder_shares(&services.database, user, id, path)
            .await
            .map_err(server::files_error)
    }
}

/// The users a library or folder of the signed-in user is shared with.
#[server(endpoint = "library_shares")]
pub async fn library_shares(id: String, path: String) -> Result<Vec<ShareInfo>, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let (id, path) = target::parse(&id, &path)?;
    let users = if path.is_root() {
        larder_service::library_shares(&services.database, &user, id)
            .await
            .map_err(server::files_error)?
            .into_iter()
            .map(|share| (share.user, share.permission))
            .collect::<Vec<_>>()
    } else {
        target::folder(&services, &user, id, &path)
            .await?
            .into_iter()
            .filter_map(|share| Some((share.user?, share.permission)))
            .collect()
    };
    Ok(users
        .into_iter()
        .map(|(shared, permission)| ShareInfo {
            user_id: shared.id.get(),
            username: shared.username.to_string(),
            display_name: shared.display_name,
            permission: permission.as_str().to_owned(),
        })
        .collect())
}

/// Shares a library or folder with the user called `username`
/// (`permission` is `"r"` or `"rw"`), or changes their permission.
#[server(endpoint = "share_library")]
pub async fn share_library(
    id: String,
    path: String,
    username: String,
    permission: String,
) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let (id, path) = target::parse(&id, &path)?;
    let permission = self::permission(&permission)?;
    if path.is_root() {
        larder_service::share_library(&services.database, &user, id, &username, permission)
            .await
            .map(drop)
    } else {
        larder_service::share_folder(
            &services.database,
            &user,
            id,
            &path,
            larder_service::FolderRecipient::User(username),
            permission,
        )
        .await
        .map(drop)
    }
    .map_err(server::files_error)
}

/// Ends a library's or folder's share with the user `user_id`.
#[server(endpoint = "unshare_library")]
pub async fn unshare_library(id: String, path: String, user_id: i64) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let (id, path) = target::parse(&id, &path)?;
    if path.is_root() {
        return larder_service::unshare_library(
            &services.database,
            &user,
            id,
            larder_core::UserId::new(user_id),
        )
        .await
        .map_err(server::files_error);
    }
    let shares = target::folder(&services, &user, id, &path).await?;
    for share in shares {
        if share.user.is_some_and(|shared| shared.id.get() == user_id) {
            larder_service::unshare_folder(&services.database, &user, id, share.id)
                .await
                .map_err(server::files_error)?;
        }
    }
    Ok(())
}

/// The groups a library or folder of the signed-in user is shared with.
#[server(endpoint = "library_group_shares")]
pub async fn library_group_shares(
    id: String,
    path: String,
) -> Result<Vec<GroupShareInfo>, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let (id, path) = target::parse(&id, &path)?;
    let groups = if path.is_root() {
        larder_service::library_group_shares(&services.database, &user, id)
            .await
            .map_err(server::files_error)?
            .into_iter()
            .map(|share| (share.group, share.permission))
            .collect::<Vec<_>>()
    } else {
        target::folder(&services, &user, id, &path)
            .await?
            .into_iter()
            .filter_map(|share| Some((share.group?, share.permission)))
            .collect()
    };
    Ok(groups
        .into_iter()
        .map(|(group, permission)| GroupShareInfo {
            group_id: group.id,
            name: group.name,
            permission: permission.as_str().to_owned(),
        })
        .collect())
}

/// Shares a library or folder with one of the signed-in user's groups, or
/// changes the group's permission.
#[server(endpoint = "share_library_with_group")]
pub async fn share_library_with_group(
    id: String,
    path: String,
    group_id: i64,
    permission: String,
) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let (id, path) = target::parse(&id, &path)?;
    let permission = self::permission(&permission)?;
    if path.is_root() {
        larder_service::share_library_with_group(
            &services.database,
            &user,
            id,
            group_id,
            permission,
        )
        .await
    } else {
        larder_service::share_folder(
            &services.database,
            &user,
            id,
            &path,
            larder_service::FolderRecipient::Group(group_id),
            permission,
        )
        .await
        .map(drop)
    }
    .map_err(server::files_error)
}

/// Ends a library's or folder's share with a group.
#[server(endpoint = "unshare_library_group")]
pub async fn unshare_library_group(
    id: String,
    path: String,
    group_id: i64,
) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let (id, path) = target::parse(&id, &path)?;
    if path.is_root() {
        return larder_service::unshare_library_group(&services.database, &user, id, group_id)
            .await
            .map_err(server::files_error);
    }
    let shares = target::folder(&services, &user, id, &path).await?;
    for share in shares {
        if share.group.is_some_and(|group| group.id == group_id) {
            larder_service::unshare_folder(&services.database, &user, id, share.id)
                .await
                .map_err(server::files_error)?;
        }
    }
    Ok(())
}

/// The permission everyone has to a library of the signed-in user: `"r"`,
/// `"rw"`, or `None` when it isn't shared with all (D-034).
#[server(endpoint = "public_share")]
pub async fn public_share(id: String) -> Result<Option<String>, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let permission =
        larder_service::public_share(&services.database, &user, server::library_id(&id)?)
            .await
            .map_err(server::files_error)?;
    Ok(permission.map(|permission| permission.as_str().to_owned()))
}

/// Shares a library with everyone (`permission` `"r"` or `"rw"`), or stops
/// (`""`).
#[server(endpoint = "share_with_all")]
pub async fn share_with_all(id: String, permission: String) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let permission = if permission.is_empty() {
        None
    } else {
        Some(self::permission(&permission)?)
    };
    larder_service::share_with_all(
        &services.database,
        &user,
        server::library_id(&id)?,
        permission,
    )
    .await
    .map_err(server::files_error)
}

/// The libraries other users have shared with everyone.
#[server(endpoint = "shared_with_all")]
pub async fn shared_with_all() -> Result<LibraryList, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let shared = larder_service::shared_with_all(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    let mut list = LibraryList {
        now: server::now(),
        libraries: shared
            .into_iter()
            .map(|shared| {
                let mut info = server::library_info(&shared.library, shared.permission.access());
                info.owner = Some(server::owner_name(shared.owner));
                info
            })
            .collect(),
    };
    server::mark_starred(&services, &user, &mut list.libraries).await?;
    Ok(list)
}

/// One share the signed-in user has made, for Share Admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadeShareInfo {
    pub library_id: String,
    pub library_name: String,
    /// `/` for the library itself, the folder's path for a folder share,
    /// `None` while the shared folder is deleted.
    pub path: Option<String>,
    /// A folder share's id.
    pub share_id: Option<String>,
    /// `"user"`, `"group"` or `"all"`.
    pub kind: String,
    /// The user's id or the group's id; 0 for everyone.
    pub target_id: i64,
    /// The username for users, the group's name, or empty for everyone.
    pub target_key: String,
    /// What to show for whom it is shared with.
    pub target_label: String,
    pub permission: String,
    /// The library is encrypted: folder paths are name hashes (D-044).
    pub encrypted: bool,
}

/// Everything the signed-in user has shared.
#[server(endpoint = "my_shares")]
pub async fn my_shares() -> Result<Vec<MadeShareInfo>, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let made = larder_service::my_shares(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    let encrypted: std::collections::HashSet<String> =
        larder_service::list_libraries(&services.database, &user)
            .await
            .map_err(server::files_error)?
            .into_iter()
            .filter(|library| library.encrypted)
            .map(|library| library.id.to_string())
            .collect();
    Ok(made
        .into_iter()
        .map(|made| {
            let share = made.share;
            let (kind, target_id, target_key, target_label) = match share.target {
                larder_service::ShareTarget::User(shared) => {
                    let label = if shared.display_name.is_empty() {
                        shared.username.to_string()
                    } else {
                        format!("{} ({})", shared.display_name, shared.username)
                    };
                    ("user", shared.id.get(), shared.username.to_string(), label)
                }
                larder_service::ShareTarget::Group(group) => (
                    "group",
                    group.id,
                    group.name.clone(),
                    format!("Group {}", group.name),
                ),
                larder_service::ShareTarget::Everyone => {
                    ("all", 0, String::new(), "Everyone".to_owned())
                }
            };
            MadeShareInfo {
                encrypted: encrypted.contains(&share.library.to_string()),
                library_id: share.library.to_string(),
                library_name: share.library_name,
                path: made.path.map(|path| path.to_string()),
                share_id: share.folder.map(|(id, _)| id.to_string()),
                kind: kind.to_owned(),
                target_id,
                target_key,
                target_label,
                permission: share.permission.as_str().to_owned(),
            }
        })
        .collect())
}

/// Ends the folder share `share_id` of a library of the signed-in user.
#[server(endpoint = "unshare_folder")]
pub async fn unshare_folder(id: String, share_id: String) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    larder_service::unshare_folder(
        &services.database,
        &user,
        server::library_id(&id)?,
        server::library_id(&share_id)?,
    )
    .await
    .map_err(server::files_error)
}
