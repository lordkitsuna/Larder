//! Server functions for share links (D-035, D-037, D-038).

use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

use crate::files_api::Viewer;

/// A link, as its maker sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    pub token: String,
    /// `"download"` or `"upload"`.
    pub kind: String,
    /// A folder's download link that takes uploads too (D-060).
    pub allows_upload: bool,
    pub has_password: bool,
    /// Seconds since 1970.
    pub expires_at: Option<i64>,
    pub views: i64,
    pub downloads: i64,
    /// Seconds since 1970.
    pub created_at: i64,
}

/// One of the user's links in Share Admin (D-038).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadeLinkInfo {
    pub link: LinkInfo,
    /// Where its item is; `None` when it no longer works.
    pub place: Option<LinkPlaceInfo>,
}

/// Where a link's item is, as its maker reaches it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPlaceInfo {
    /// The library's or folder share's id.
    pub scope_id: String,
    pub scope_name: String,
    /// The item's path inside the scope.
    pub path: String,
    pub is_folder: bool,
}

impl LinkInfo {
    /// The link's page, from the site's root: `/d/` for downloads, `/u/`
    /// for uploads.
    pub fn href(&self) -> String {
        let prefix = if self.kind == "upload" { "u" } else { "d" };
        format!("/{prefix}/{}", self.token)
    }
}

/// What a link's page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkShown {
    /// The file, ready.
    File(LinkedFile),
    /// A folder of a folder link.
    Folder(LinkedFolder),
    /// An upload link's page: the folder's name and who shared it.
    Upload {
        name: String,
        owner: String,
    },
    /// The link has a password and this browser hasn't given it.
    Locked,
    Expired,
    /// Unknown, deleted, or no longer reachable.
    Gone,
}

/// A linked file and its preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedFile {
    /// Inside a folder link: the folder link's name and the file's path in
    /// it.
    pub folder: Option<(String, String)>,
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

/// A folder of a folder link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedFolder {
    pub now: i64,
    /// The linked folder's name.
    pub name: String,
    /// Who shared it.
    pub owner: String,
    /// This folder's path inside the link.
    pub path: String,
    /// Visitors may add files here (D-060).
    pub can_upload: bool,
    pub entries: Vec<LinkedEntry>,
}

/// An entry of a linked folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedEntry {
    pub name: String,
    pub is_folder: bool,
    pub size: Option<i64>,
    /// Seconds since 1970.
    pub changed_at: i64,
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
            LinkError::TooManyAttempts(wait) => ServerFnError::new(crate::auth::too_many(wait)),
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
            kind: link.kind.as_str().to_owned(),
            allows_upload: link.allows_upload,
            has_password: link.password_hash.is_some(),
            expires_at: link.expires_at,
            views: link.views,
            downloads: link.downloads,
            created_at: link.created_at,
        }
    }
}

/// The signed-in user's link of `kind` (`"download"` or `"upload"`) to
/// the item at `path`, if any.
#[server(endpoint = "item_link")]
pub async fn item_link(
    library_id: String,
    path: String,
    kind: String,
) -> Result<Option<LinkInfo>, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let (database, id, path) = (
        &services.database,
        files::library_id(&library_id)?,
        files::entry_path(&path)?,
    );
    let link = if kind == "upload" {
        larder_service::upload_link_of(database, &user, id, &path).await
    } else {
        larder_service::download_link_of(database, &user, id, &path).await
    }
    .map_err(server::link_error)?;
    Ok(link.map(server::link_info))
}

/// `days` as typed: empty for none.
#[cfg(feature = "ssr")]
fn typed_days(days: &str) -> Result<Option<u32>, ServerFnError> {
    match days.trim() {
        "" => Ok(None),
        days => days
            .parse::<u32>()
            .map(Some)
            .map_err(|_| server::link_error(larder_service::LinkError::BadExpiry)),
    }
}

/// Makes a link of `kind` (`"download"`, or `"upload"` for folders) to
/// the item at `path`: `password` empty for none, `expire_days` empty for
/// never; `allow_upload` (a checkbox, present when ticked) lets a folder's
/// download link take uploads too (D-060).
#[server(endpoint = "create_link")]
pub async fn create_link(
    library_id: String,
    path: String,
    kind: String,
    password: String,
    expire_days: String,
    #[server(default)] allow_upload: Option<String>,
) -> Result<LinkInfo, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let options = larder_service::LinkOptions {
        password: (!password.is_empty()).then_some(password),
        expire_days: typed_days(&expire_days)?,
        allow_upload: allow_upload.is_some(),
    };
    let (database, id, path) = (
        &services.database,
        files::library_id(&library_id)?,
        files::entry_path(&path)?,
    );
    let link = if kind == "upload" {
        larder_service::create_upload_link(database, &user, id, &path, options).await
    } else {
        larder_service::create_download_link(database, &user, id, &path, options).await
    }
    .map_err(server::link_error)?;
    Ok(server::link_info(link))
}

/// Changes a link the signed-in user made (D-060): a typed `password`
/// replaces the old one, `remove_password` takes it away; typed
/// `expire_days` count from now, `never_expires` clears the expiry; with
/// `upload_option` (the form showed the checkbox), `allow_upload` says
/// whether the folder's download link takes uploads. Empty fields keep
/// what was.
#[server(endpoint = "edit_link")]
pub async fn edit_link(
    token: String,
    password: String,
    expire_days: String,
    #[server(default)] remove_password: Option<String>,
    #[server(default)] never_expires: Option<String>,
    #[server(default)] upload_option: Option<String>,
    #[server(default)] allow_upload: Option<String>,
) -> Result<LinkInfo, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let edit = larder_service::LinkEdit {
        password: if remove_password.is_some() {
            Some(None)
        } else {
            (!password.is_empty()).then_some(Some(password))
        },
        expire_days: if never_expires.is_some() {
            Some(None)
        } else {
            typed_days(&expire_days)?.map(Some)
        },
        allow_upload: upload_option.map(|_| allow_upload.is_some()),
    };
    let link = larder_service::edit_link(&services.database, &user, &token, edit)
        .await
        .map_err(server::link_error)?;
    Ok(server::link_info(link))
}

/// All links the signed-in user made, newest first.
#[server(endpoint = "my_links")]
pub async fn my_links() -> Result<Vec<MadeLinkInfo>, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let links = larder_service::my_links(&services.database, &user)
        .await
        .map_err(server::link_error)?;
    Ok(links
        .into_iter()
        .map(|made| MadeLinkInfo {
            link: server::link_info(made.link),
            place: made.place.map(|place| LinkPlaceInfo {
                scope_id: place.scope.to_string(),
                scope_name: place.scope_name,
                path: place.path.to_string(),
                is_folder: place.is_folder,
            }),
        })
        .collect())
}

/// Deletes a link the signed-in user made.
#[server(endpoint = "delete_link")]
pub async fn delete_link(token: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::delete_link(&services.database, &user, &token)
        .await
        .map_err(server::link_error)
}

/// What the link `token` shows to whoever opens it at `path` (inside a
/// folder link; `/` for the link's own item); no account needed.
#[server(endpoint = "open_link")]
pub async fn open_link(token: String, path: String) -> Result<LinkShown, ServerFnError> {
    use crate::files_api::server as files;
    use larder_service::FilesError;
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
    if link.link.kind == larder_service::LinkKind::Upload {
        if path != "/" || !link.is_folder {
            return Ok(LinkShown::Gone);
        }
        larder_service::count_link_view(&services.database, &link)
            .await
            .map_err(server::link_error)?;
        return Ok(LinkShown::Upload {
            owner: files::owner_name(link.maker.clone()),
            name: link.name,
        });
    }
    let inner = files::entry_path(&path)?;
    let target = if inner.is_root() {
        link.path.clone()
    } else if link.is_folder {
        link.path.concat(&inner)
    } else {
        return Ok(LinkShown::Gone);
    };
    let database = &services.database;
    let owner = files::owner_name(link.maker.clone());
    if inner.is_root() {
        larder_service::count_link_view(database, &link)
            .await
            .map_err(server::link_error)?;
    }
    let can_upload = larder_service::takes_uploads(&link);
    match larder_service::list_folder(database, &link.maker, link.scope, &target).await {
        Ok(entries) => {
            return Ok(LinkShown::Folder(LinkedFolder {
                now: files::now(),
                name: link.name,
                owner,
                path: inner.to_string(),
                can_upload,
                entries: entries
                    .into_iter()
                    .map(|entry| LinkedEntry {
                        name: entry.name,
                        is_folder: entry.is_folder,
                        size: entry.size,
                        changed_at: entry.changed_at,
                    })
                    .collect(),
            }));
        }
        Err(FilesError::NotAFolder) => {}
        Err(FilesError::NotFound | FilesError::InvalidName(_)) => return Ok(LinkShown::Gone),
        Err(error) => return Err(files::files_error(error)),
    }
    let name = target
        .names()
        .last()
        .map_or_else(|| link.name.clone(), ToString::to_string);
    let entry =
        larder_service::file_download(database, &link.maker, link.scope, &target, None, None)
            .await
            .map_err(files::files_error)?;
    let files::Preview {
        viewer,
        text,
        html,
        truncated,
        ..
    } = files::preview(&services, &link.maker, link.scope, &target, &name).await?;
    Ok(LinkShown::File(LinkedFile {
        folder: link
            .is_folder
            .then(|| (link.name.clone(), inner.to_string())),
        name,
        size: i64::try_from(entry.size).unwrap_or(i64::MAX),
        changed_at: entry.changed_at,
        owner,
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
    let cookie = larder_service::unlock(
        &link,
        password,
        services.cookie_scheme,
        &services.attempts,
        crate::auth::client_address(),
    )
    .await
    .map_err(server::link_error)?;
    expect_context::<leptos_axum::ResponseOptions>()
        .insert_header(http::header::SET_COOKIE, cookie);
    Ok(())
}
