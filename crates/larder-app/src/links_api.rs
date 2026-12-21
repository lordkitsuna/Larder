//! Server functions for share links (D-035).

use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

use crate::files_api::Viewer;

/// A link, as its maker sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    pub token: String,
    pub has_password: bool,
    /// Seconds since 1970.
    pub expires_at: Option<i64>,
    pub views: i64,
    pub downloads: i64,
}

impl LinkInfo {
    /// The link's page, from the site's root.
    pub fn href(&self) -> String {
        link_href(&self.token)
    }
}

/// The page of the link `token`.
fn link_href(token: &str) -> String {
    format!("/d/{token}")
}

/// What a link's page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkShown {
    /// The file, ready.
    File(LinkedFile),
    /// The link has a password and this browser hasn't given it.
    Locked,
    Expired,
    /// Unknown, deleted, or no longer reachable.
    Gone,
}

/// A linked file and its preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedFile {
    pub name: String,
    pub size: i64,
    /// Seconds since 1970.
    pub changed_at: i64,
    /// Who shared it.
    pub owner: String,
    pub viewer: Viewer,
    pub text: Option<String>,
    pub html: Option<String>,
    pub truncated: bool,
}

#[cfg(feature = "ssr")]
pub(crate) mod server {
    use larder_service::LinkError;
    use leptos::prelude::ServerFnError;

    use super::LinkInfo;

    /// A message for the person using the interface; file errors as for
    /// files, the link's own in plain words.
    pub fn link_error(error: LinkError) -> ServerFnError {
        match error {
            LinkError::Files(error) => crate::files_api::server::files_error(error),
            other => {
                let message = other.to_string();
                let mut chars = message.chars();
                let first = chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>())
                    .unwrap_or_default();
                ServerFnError::new(format!("{first}{}.", chars.as_str()))
            }
        }
    }

    pub fn link_info(link: larder_service::LinkRecord) -> LinkInfo {
        LinkInfo {
            token: link.token,
            has_password: link.password_hash.is_some(),
            expires_at: link.expires_at,
            views: link.views,
            downloads: link.downloads,
        }
    }
}

/// The signed-in user's download link to the item at `path`, if any.
#[server(endpoint = "item_link")]
pub async fn item_link(
    library_id: String,
    path: String,
) -> Result<Option<LinkInfo>, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let link = larder_service::download_link_of(
        &services.database,
        &user,
        files::library_id(&library_id)?,
        &files::entry_path(&path)?,
    )
    .await
    .map_err(server::link_error)?;
    Ok(link.map(server::link_info))
}

/// Makes a download link to the item at `path`: `password` empty for none,
/// `expire_days` empty for never.
#[server(endpoint = "create_link")]
pub async fn create_link(
    library_id: String,
    path: String,
    password: String,
    expire_days: String,
) -> Result<LinkInfo, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let expire_days = match expire_days.trim() {
        "" => None,
        days => Some(
            days.parse::<u32>()
                .map_err(|_| server::link_error(larder_service::LinkError::BadExpiry))?,
        ),
    };
    let options = larder_service::LinkOptions {
        password: (!password.is_empty()).then_some(password),
        expire_days,
    };
    let link = larder_service::create_download_link(
        &services.database,
        &user,
        files::library_id(&library_id)?,
        &files::entry_path(&path)?,
        options,
    )
    .await
    .map_err(server::link_error)?;
    Ok(server::link_info(link))
}

/// Deletes a link the signed-in user made.
#[server(endpoint = "delete_link")]
pub async fn delete_link(token: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::delete_link(&services.database, &user, &token)
        .await
        .map_err(server::link_error)
}

/// What the link `token` shows to whoever opens it; no account needed.
#[server(endpoint = "open_link")]
pub async fn open_link(token: String) -> Result<LinkShown, ServerFnError> {
    use larder_service::LinkError;
    use larder_service::Services;

    let services = expect_context::<Services>();
    let parts = expect_context::<http::request::Parts>();
    let link = match larder_service::open_link(&services.database, &token).await {
        Ok(link) => link,
        Err(LinkError::Expired) => return Ok(LinkShown::Expired),
        Err(LinkError::NotFound) => return Ok(LinkShown::Gone),
        Err(error) => return Err(server::link_error(error)),
    };
    if !larder_service::is_unlocked(&link, &parts.headers) {
        return Ok(LinkShown::Locked);
    }
    if link.is_folder {
        // Folder links come with step 9.2.
        return Ok(LinkShown::Gone);
    }
    let entry = larder_service::file_download(
        &services.database,
        &link.maker,
        link.scope,
        &link.path,
        None,
        None,
    )
    .await
    .map_err(crate::files_api::server::files_error)?;
    let (viewer, text, html, truncated) = crate::files_api::server::preview(
        &services,
        &link.maker,
        link.scope,
        &link.path,
        &link.name,
    )
    .await?;
    larder_service::count_link_view(&services.database, &link)
        .await
        .map_err(server::link_error)?;
    Ok(LinkShown::File(LinkedFile {
        name: link.name,
        size: i64::try_from(entry.size).unwrap_or(i64::MAX),
        changed_at: entry.changed_at,
        owner: crate::files_api::server::owner_name(link.maker),
        viewer,
        text,
        html,
        truncated,
    }))
}

/// Checks a link's password and, if right, lets this browser use the link
/// for a day.
#[server(endpoint = "unlock_link")]
pub async fn unlock_link(token: String, password: String) -> Result<(), ServerFnError> {
    use larder_service::Services;

    let services = expect_context::<Services>();
    let link = larder_service::open_link(&services.database, &token)
        .await
        .map_err(server::link_error)?;
    let cookie = larder_service::unlock(&link, password, services.cookie_scheme)
        .await
        .map_err(server::link_error)?;
    expect_context::<leptos_axum::ResponseOptions>()
        .insert_header(http::header::SET_COOKIE, cookie);
    Ok(())
}
