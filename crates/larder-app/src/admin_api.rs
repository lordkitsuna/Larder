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
    use larder_service::AdminError;
    use larder_service::AuthError;
    use leptos::prelude::ServerFnError;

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

/// Deletes a user. `heir`: the id of the user who gets their libraries,
/// or empty to delete the libraries too.
#[server(endpoint = "admin_delete_user")]
pub async fn admin_delete_user(user_id: i64, heir: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let heir = if heir.is_empty() {
        None
    } else {
        Some(larder_core::UserId::new(heir.parse().map_err(|_| {
            ServerFnError::new("Choose who gets the libraries.")
        })?))
    };
    larder_service::admin_delete_user(
        &services.database,
        &user,
        larder_core::UserId::new(user_id),
        heir,
    )
    .await
    .map_err(server::admin_error)
}
