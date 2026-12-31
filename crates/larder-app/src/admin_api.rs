//! Server functions of the admin pages (D-047): administrators only.

use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

/// A user as the admin pages show them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUserInfo {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    /// Seconds since 1970.
    pub created_at: i64,
    /// Bytes; `None` for no quota.
    pub quota: Option<i64>,
    /// Bytes of current files in the libraries they own.
    pub usage: i64,
    /// Whether two-factor sign-in is on (D-063).
    pub two_factor: bool,
    /// How many groups they own (D-068).
    pub groups_owned: i64,
}

/// Every user, and who is asking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUserList {
    pub now: i64,
    /// The signed-in administrator's id.
    pub me: i64,
    pub users: Vec<AdminUserInfo>,
}

#[cfg(feature = "ssr")]
mod server {
    use larder_core::UserId;
    use larder_service::AdminError;
    use larder_service::AuthError;
    use leptos::prelude::ServerFnError;

    /// The user whose id a form sent, or `None` for an empty field;
    /// `message` if it isn't an id.
    pub fn optional_user(id: &str, message: &str) -> Result<Option<UserId>, ServerFnError> {
        if id.is_empty() {
            return Ok(None);
        }
        id.parse()
            .map(|id| Some(UserId::new(id)))
            .map_err(|_| ServerFnError::new(message))
    }

    /// A message for the person using the interface.
    pub fn admin_error(error: AdminError) -> ServerFnError {
        if let AdminError::Database(error) | AdminError::Auth(AuthError::Database(error)) = &error {
            leptos::logging::error!("admin operation failed: {error}");
            return ServerFnError::new("Something went wrong. Please try again later.");
        }
        let message = match error {
            AdminError::Auth(error) => error.to_string(),
            error => error.to_string(),
        };
        let mut chars = message.chars();
        let capitalised = chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect::<String>())
            .unwrap_or_default();
        ServerFnError::new(format!("{capitalised}."))
    }
}

/// Every user with role, quota and usage.
#[server(endpoint = "admin_users")]
pub async fn admin_users() -> Result<AdminUserList, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let users = larder_service::admin_users(&services.database, &user)
        .await
        .map_err(server::admin_error)?;
    Ok(AdminUserList {
        now: crate::files_api::server::now(),
        me: user.id.get(),
        users: users
            .into_iter()
            .map(|user| AdminUserInfo {
                id: user.user.id.get(),
                username: user.user.username.to_string(),
                display_name: user.user.display_name,
                is_admin: user.user.role.is_admin(),
                created_at: user.created_at,
                quota: user.quota,
                usage: user.usage,
                two_factor: user.two_factor,
                groups_owned: user.groups_owned,
            })
            .collect(),
    })
}

/// Creates an account; `admin` is a checkbox ("on" when ticked).
#[server(endpoint = "admin_create_user")]
pub async fn admin_create_user(
    username: String,
    display_name: String,
    password: String,
    admin: Option<String>,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let username: larder_core::Username = username
        .trim()
        .parse()
        .map_err(|error: larder_core::InvalidUsername| ServerFnError::new(format!("{error}.")))?;
    let role = if admin.is_some() {
        larder_core::Role::Admin
    } else {
        larder_core::Role::Member
    };
    larder_service::admin_create_user(
        &services.database,
        &user,
        &username,
        display_name.trim(),
        &password,
        role,
    )
    .await
    .map_err(server::admin_error)?;
    Ok(())
}

/// Gives a user a new password, ending their sessions.
#[server(endpoint = "admin_reset_password")]
pub async fn admin_reset_password(user_id: i64, password: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::admin_reset_password(
        &services.database,
        &user,
        larder_core::UserId::new(user_id),
        &password,
    )
    .await
    .map_err(server::admin_error)
}

/// Turns off a user's two-factor sign-in, for someone who lost their app
/// and recovery codes.
#[server(endpoint = "admin_turn_off_two_factor")]
pub async fn admin_turn_off_two_factor(user_id: i64) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::admin_turn_off_two_factor(
        &services.database,
        &user,
        larder_core::UserId::new(user_id),
    )
    .await
    .map_err(server::admin_error)
}

/// Makes a user an administrator (`admin` true) or a member.
#[server(endpoint = "admin_set_role")]
pub async fn admin_set_role(user_id: i64, admin: bool) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let role = if admin {
        larder_core::Role::Admin
    } else {
        larder_core::Role::Member
    };
    larder_service::admin_set_role(
        &services.database,
        &user,
        larder_core::UserId::new(user_id),
        role,
    )
    .await
    .map_err(server::admin_error)
}

/// Sets a user's quota from text such as "10 GiB"; empty removes it.
#[server(endpoint = "admin_set_quota")]
pub async fn admin_set_quota(user_id: i64, quota: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let quota = crate::format::parse_size(&quota).map_err(ServerFnError::new)?;
    larder_service::admin_set_quota(
        &services.database,
        &user,
        larder_core::UserId::new(user_id),
        quota,
    )
    .await
    .map_err(server::admin_error)
}

/// Deletes a user. `heir` and `group_heir`: the ids of the users who get
/// their libraries and their groups, or empty to delete those too.
#[server(endpoint = "admin_delete_user")]
pub async fn admin_delete_user(
    user_id: i64,
    heir: String,
    group_heir: String,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let heir = server::optional_user(&heir, "Choose who gets the libraries.")?;
    let group_heir = server::optional_user(&group_heir, "Choose who gets the groups.")?;
    larder_service::admin_delete_user(
        &services.database,
        &user,
        larder_core::UserId::new(user_id),
        heir,
        group_heir,
    )
    .await
    .map_err(server::admin_error)
}

/// A live library as the admin pages show it (D-049).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminLibraryInfo {
    pub id: String,
    pub name: String,
    pub owner_id: i64,
    /// The owner as the page names them.
    pub owner: String,
    pub encrypted: bool,
    pub files: i64,
    pub size: i64,
    /// Seconds since 1970.
    pub updated_at: i64,
}

/// A user to give a library to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserChoice {
    pub id: i64,
    pub name: String,
}

/// Every live library, and the users that could own them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminLibraryList {
    pub now: i64,
    pub libraries: Vec<AdminLibraryInfo>,
    pub users: Vec<UserChoice>,
}

/// What the store holds (D-049); see `larder_db::StorageStats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageInfo {
    pub users: i64,
    pub libraries: i64,
    pub files: i64,
    pub file_bytes: i64,
    pub versions: i64,
    pub version_bytes: i64,
    pub chunks: i64,
    pub chunk_bytes: i64,
    pub stored_bytes: i64,
}

/// How the admin pages name a user.
#[cfg(feature = "ssr")]
fn named(user: &larder_service::UserRecord) -> String {
    if user.display_name.is_empty() {
        user.username.to_string()
    } else {
        format!("{} ({})", user.display_name, user.username)
    }
}

/// Every live library with owner, files and size.
#[server(endpoint = "admin_libraries")]
pub async fn admin_libraries() -> Result<AdminLibraryList, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let libraries = larder_service::admin_libraries(&services.database, &user)
        .await
        .map_err(server::admin_error)?;
    let users = larder_service::admin_users(&services.database, &user)
        .await
        .map_err(server::admin_error)?;
    Ok(AdminLibraryList {
        now: crate::files_api::server::now(),
        libraries: libraries
            .into_iter()
            .map(|library| AdminLibraryInfo {
                id: library.id.to_string(),
                name: library.name,
                owner_id: library.owner.id.get(),
                owner: named(&library.owner),
                encrypted: library.encrypted,
                files: library.files,
                size: library.size,
                updated_at: library.updated_at,
            })
            .collect(),
        users: users
            .iter()
            .map(|user| UserChoice {
                id: user.user.id.get(),
                name: named(&user.user),
            })
            .collect(),
    })
}

/// Gives a library to another user.
#[server(endpoint = "admin_transfer_library")]
pub async fn admin_transfer_library(library_id: String, to: i64) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = crate::files_api::server::library_id(&library_id)?;
    larder_service::admin_transfer_library(
        &services.database,
        &user,
        id,
        larder_core::UserId::new(to),
    )
    .await
    .map_err(server::admin_error)?;
    Ok(())
}

/// Deletes a library as its owner would.
#[server(endpoint = "admin_delete_library")]
pub async fn admin_delete_library(library_id: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = crate::files_api::server::library_id(&library_id)?;
    larder_service::admin_delete_library(&services.database, &user, id)
        .await
        .map_err(server::admin_error)
}

/// Counts and bytes of what the store holds.
#[server(endpoint = "admin_storage")]
pub async fn admin_storage() -> Result<StorageInfo, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let stats = larder_service::admin_storage(&services.database, &user)
        .await
        .map_err(server::admin_error)?;
    Ok(StorageInfo {
        users: stats.users,
        libraries: stats.libraries,
        files: stats.files,
        file_bytes: stats.file_bytes,
        versions: stats.versions,
        version_bytes: stats.version_bytes,
        chunks: stats.chunks,
        chunk_bytes: stats.chunk_bytes,
        stored_bytes: stats.stored_bytes,
    })
}

/// A file whose words couldn't be indexed (D-093): its library, not its
/// name, as administrators see no file names (D-047).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedFileInfo {
    /// The library of a file with it.
    pub library: String,
    /// Why its words couldn't be read.
    pub reason: String,
    /// Seconds since 1970.
    pub failed_at: i64,
}

/// Content search as the Storage page shows it (D-093).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchAdminInfo {
    /// Seconds since 1970, for the failures' times.
    pub now: i64,
    /// Content search is on.
    pub enabled: bool,
    /// The text search configuration words are read with.
    pub language: String,
    /// The languages words can be read in.
    pub languages: Vec<String>,
    /// Contents indexed.
    pub texts: i64,
    /// Bytes the index takes on disk.
    pub bytes: i64,
    /// Versions waiting to be indexed.
    pub queued: i64,
    /// Versions whose words couldn't be indexed.
    pub failed: i64,
    /// The latest of them.
    pub failures: Vec<FailedFileInfo>,
}

/// How content search is set up, what the index holds, and what failed.
#[server(endpoint = "admin_search")]
pub async fn admin_search() -> Result<SearchAdminInfo, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let search = larder_service::admin_search(&services.database, &user)
        .await
        .map_err(server::admin_error)?;
    Ok(SearchAdminInfo {
        now: crate::files_api::server::now(),
        enabled: search.settings.enabled,
        language: search.settings.language,
        languages: search.languages,
        texts: search.status.texts,
        bytes: search.status.bytes,
        queued: search.status.queued,
        failed: search.status.failed,
        failures: search
            .failures
            .into_iter()
            .map(|failure| FailedFileInfo {
                library: failure.library,
                reason: failure.reason,
                failed_at: failure.failed_at,
            })
            .collect(),
    })
}

/// Turns content search on (`enabled` sent) or off, in `language`.
#[server(endpoint = "admin_set_search")]
pub async fn admin_set_search(
    enabled: Option<String>,
    language: String,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let switch = if enabled.is_some() {
        larder_service::SearchSwitch::On
    } else {
        larder_service::SearchSwitch::Off
    };
    larder_service::admin_set_search(&services.database, &user, switch, &language)
        .await
        .map_err(server::admin_error)
}

/// Reads every file's words again.
#[server(endpoint = "admin_rebuild_search")]
pub async fn admin_rebuild_search() -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::admin_rebuild_search(&services.database, &user)
        .await
        .map_err(server::admin_error)
}
