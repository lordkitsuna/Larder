//! Server functions for libraries and folders, and the data they return.

use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

/// A library as the interface shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryInfo {
    pub id: String,
    pub name: String,
    /// Seconds since 1970.
    pub updated_at: i64,
}

/// A file or folder in a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryInfo {
    pub name: String,
    pub is_folder: bool,
    /// Seconds since 1970.
    pub changed_at: i64,
    /// Files only: size in bytes.
    pub size: Option<i64>,
}

/// The user's libraries, with the server's clock for relative times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryList {
    pub now: i64,
    pub libraries: Vec<LibraryInfo>,
}

/// One folder's contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderListing {
    pub now: i64,
    pub library: LibraryInfo,
    /// Normalised path of the folder (`/` for the root).
    pub path: String,
    pub entries: Vec<EntryInfo>,
}

#[cfg(feature = "ssr")]
mod server {
    use larder_service::FilesError;
    use larder_service::LibraryRecord;
    use leptos::prelude::ServerFnError;

    use super::LibraryInfo;

    pub fn now() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
            })
    }

    pub fn library_info(library: &LibraryRecord) -> LibraryInfo {
        LibraryInfo {
            id: library.id.to_string(),
            name: library.name.to_string(),
            updated_at: library.updated_at,
        }
    }

    /// A message for the person using the interface; database failures are
    /// logged and described generically.
    pub fn files_error(error: FilesError) -> ServerFnError {
        if let FilesError::Database(error) = &error {
            leptos::logging::error!("file operation failed: {error}");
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

    pub fn library_id(text: &str) -> Result<larder_core::LibraryId, ServerFnError> {
        text.parse()
            .map_err(|_| files_error(FilesError::LibraryNotFound))
    }

    pub fn entry_path(text: &str) -> Result<larder_core::EntryPath, ServerFnError> {
        text.parse()
            .map_err(|error| files_error(FilesError::InvalidName(error)))
    }
}

/// The signed-in user's libraries.
#[server(endpoint = "libraries")]
pub async fn list_libraries() -> Result<LibraryList, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let libraries = larder_service::list_libraries(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    Ok(LibraryList {
        now: server::now(),
        libraries: libraries.iter().map(server::library_info).collect(),
    })
}

/// Creates a library for the signed-in user.
#[server(endpoint = "create_library")]
pub async fn create_library(name: String) -> Result<LibraryInfo, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let library = larder_service::create_library(&services.database, &user, &name)
        .await
        .map_err(server::files_error)?;
    Ok(server::library_info(&library))
}

/// Renames one of the signed-in user's libraries.
#[server(endpoint = "rename_library")]
pub async fn rename_library(id: String, name: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::rename_library(&services.database, &user, server::library_id(&id)?, &name)
        .await
        .map_err(server::files_error)
}

/// Deletes one of the signed-in user's libraries.
#[server(endpoint = "delete_library")]
pub async fn delete_library(id: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::delete_library(&services.database, &user, server::library_id(&id)?)
        .await
        .map_err(server::files_error)
}

/// The contents of a folder.
#[server(endpoint = "folder")]
pub async fn list_folder(library_id: String, path: String) -> Result<FolderListing, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let path = server::entry_path(&path)?;
    let library = larder_service::library(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    let entries = larder_service::list_folder(&services.database, &user, id, &path)
        .await
        .map_err(server::files_error)?;
    Ok(FolderListing {
        now: server::now(),
        library: server::library_info(&library),
        path: path.to_string(),
        entries: entries
            .into_iter()
            .map(|entry| EntryInfo {
                name: entry.name,
                is_folder: entry.is_folder,
                changed_at: entry.changed_at,
                size: entry.size,
            })
            .collect(),
    })
}

/// Creates an empty folder `name` in the folder `parent`.
#[server(endpoint = "create_folder")]
pub async fn create_folder(
    library_id: String,
    parent: String,
    name: String,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let name: larder_core::EntryName = name
        .parse()
        .map_err(|error| server::files_error(larder_service::FilesError::InvalidName(error)))?;
    let path = server::entry_path(&parent)?.join(name);
    larder_service::create_folder(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        &path,
    )
    .await
    .map_err(server::files_error)
}

/// Deletes a file or folder (with its contents).
#[server(endpoint = "delete_entry")]
pub async fn delete_entry(library_id: String, path: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::delete_path(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        &server::entry_path(&path)?,
    )
    .await
    .map(|_| ())
    .map_err(server::files_error)
}

/// Renames a file or folder in its folder.
#[server(endpoint = "rename_entry")]
pub async fn rename_entry(
    library_id: String,
    path: String,
    name: String,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let name: larder_core::EntryName = name
        .trim()
        .parse()
        .map_err(|error| server::files_error(larder_service::FilesError::InvalidName(error)))?;
    larder_service::rename_path(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        &server::entry_path(&path)?,
        &name,
    )
    .await
    .map_err(server::files_error)
}

/// Moves (`mode` "move") or copies (`mode` "copy") a file or folder into the
/// folder `target`; returns the name it got there ("name (1).ext" if the
/// name was taken).
#[server(endpoint = "transfer_entry")]
pub async fn transfer_entry(
    library_id: String,
    path: String,
    target: String,
    mode: String,
) -> Result<String, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let (id, path, target) = (
        server::library_id(&library_id)?,
        server::entry_path(&path)?,
        server::entry_path(&target)?,
    );
    let result = match mode.as_str() {
        "move" => larder_service::move_path(&services.database, &user, id, &path, &target).await,
        "copy" => larder_service::copy_path(&services.database, &user, id, &path, &target).await,
        _ => return Err(ServerFnError::new("Unknown operation.")),
    };
    result
        .map(|name| name.to_string())
        .map_err(server::files_error)
}
