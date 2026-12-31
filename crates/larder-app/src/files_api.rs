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
    /// Days history is kept; `None` keeps everything.
    pub history_days: Option<i32>,
    /// The user's access: `"r"`, `"rw"` or `"owner"` (D-031).
    pub access: String,
    /// Who shared it, for libraries shared with the user.
    pub owner: Option<String>,
    /// A folder shared with the user rather than a whole library (D-033):
    /// trash and history are the library's, so they aren't offered.
    pub folder: bool,
    /// Encrypted in the browser (D-039).
    pub encrypted: bool,
    /// Starred by the user (D-050); set in library lists only.
    pub starred: bool,
    /// Bytes of its current files; set in the user's own library list
    /// only (D-059).
    pub size: Option<i64>,
}

impl LibraryInfo {
    /// Whether the user may change the library's contents.
    pub fn can_write(&self) -> bool {
        self.access != "r"
    }

    /// Whether the user owns the library.
    pub fn is_owner(&self) -> bool {
        self.access == "owner"
    }
}

/// A file or folder in a listing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntryInfo {
    pub name: String,
    pub is_folder: bool,
    /// Seconds since 1970.
    pub changed_at: i64,
    /// Files only: size in bytes.
    pub size: Option<i64>,
    /// Whether the server makes thumbnails of it (D-030).
    pub thumbnail: bool,
    /// Starred by the user (D-050).
    pub starred: bool,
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
pub(crate) mod server {
    use larder_service::FilesError;
    use larder_service::LibraryRecord;
    use leptos::prelude::ServerFnError;

    use super::LibraryInfo;
    use super::TEXT_PREVIEW_BYTES;
    use super::Viewer;

    pub fn now() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
            })
    }

    pub fn library_info(library: &LibraryRecord, access: larder_core::Access) -> LibraryInfo {
        LibraryInfo {
            id: library.id.to_string(),
            name: library.name.to_string(),
            updated_at: library.updated_at,
            history_days: library.history_days,
            access: access.as_str().to_owned(),
            owner: None,
            folder: false,
            encrypted: library.encrypted,
            starred: false,
            size: None,
        }
    }

    /// Sets `starred` on each of `libraries` the user starred (D-050).
    pub async fn mark_starred(
        services: &larder_service::Services,
        user: &larder_service::UserRecord,
        libraries: &mut [LibraryInfo],
    ) -> Result<(), ServerFnError> {
        let starred = larder_service::starred_libraries(&services.database, user)
            .await
            .map_err(files_error)?;
        for library in libraries {
            library.starred = library
                .id
                .parse()
                .is_ok_and(|id: larder_core::LibraryId| starred.contains(&id));
        }
        Ok(())
    }

    /// A folder shared with the user, listed among libraries (D-033).
    pub fn folder_info(folder: larder_service::ReceivedFolder) -> LibraryInfo {
        let shared = folder.share;
        let mut info = library_info(&shared.library, shared.permission.access());
        info.id = shared.share_id.to_string();
        info.name = folder.name.to_string();
        info.folder = true;
        info.owner = Some(owner_name(shared.owner));
        info
    }

    /// How a library's owner is shown to those it is shared with.
    pub fn owner_name(owner: larder_service::UserRecord) -> String {
        if owner.display_name.is_empty() {
            owner.username.to_string()
        } else {
            owner.display_name
        }
    }

    /// The library or shared folder `id` names (D-033): a folder share
    /// keeps its own id and shows the folder's name.
    pub fn scope_info(id: larder_core::LibraryId, scope: &larder_service::Scope) -> LibraryInfo {
        let mut info = library_info(&scope.library, scope.access);
        info.id = id.to_string();
        if let Some(name) = scope.folder_name() {
            info.name = name.to_string();
            info.folder = true;
        }
        info
    }

    /// A message for the person using the interface; database and storage
    /// failures are logged and described generically, as the API does.
    pub fn files_error(error: FilesError) -> ServerFnError {
        if matches!(error, FilesError::Database(_) | FilesError::Storage(_)) {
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

    /// What a file's page shows.
    pub struct Preview {
        pub viewer: Viewer,
        /// Text files: up to [`TEXT_PREVIEW_BYTES`] of the content.
        pub text: Option<String>,
        /// Markdown, rendered, and documents (D-076).
        pub html: Option<String>,
        /// Whether `text` or `html` stops before the end of the file.
        pub truncated: bool,
        /// Documents: the file version rendered, the base of edits (D-075).
        /// Text and Markdown: the version read.
        pub version: Option<i64>,
        /// Text and Markdown that can be edited (D-087): the whole file,
        /// exactly, as it is valid UTF-8.
        pub source: Option<String>,
    }

    /// What a file's page shows: the viewer and, for text and Markdown, up
    /// to [`TEXT_PREVIEW_BYTES`] of its content (`truncated` if there is
    /// more). Read as `user`.
    pub async fn preview(
        services: &larder_service::Services,
        user: &larder_service::UserRecord,
        id: larder_core::LibraryId,
        path: &larder_core::EntryPath,
        name: &str,
    ) -> Result<Preview, ServerFnError> {
        use futures::StreamExt;
        use larder_core::PreviewKind;

        let mut viewer = match larder_core::preview_kind(name) {
            PreviewKind::Image => Viewer::Image,
            PreviewKind::Text => Viewer::Text,
            PreviewKind::Markdown => Viewer::Markdown,
            PreviewKind::Audio => Viewer::Audio,
            PreviewKind::Video => Viewer::Video,
            PreviewKind::Pdf => Viewer::Pdf,
            PreviewKind::Document => Viewer::Document,
            PreviewKind::Spreadsheet => Viewer::Spreadsheet,
            PreviewKind::Slides => Viewer::Slides,
            PreviewKind::None => Viewer::None,
        };
        let (mut text, mut html, mut truncated, mut version) = (None, None, false, None);
        let mut source = None;
        if matches!(viewer, Viewer::Text | Viewer::Markdown) {
            let file =
                larder_service::file_download(&services.database, user, id, path, None, None)
                    .await
                    .map_err(files_error)?;
            let end = file.size.min(TEXT_PREVIEW_BYTES);
            let mut stream =
                std::pin::pin!(file.stream(std::sync::Arc::clone(services.chunks.store()), 0..end));
            let mut bytes = Vec::with_capacity(usize::try_from(end).unwrap_or_default());
            while let Some(piece) = stream.next().await {
                bytes.extend(piece.map_err(|error| {
                    files_error(larder_service::FilesError::Storage(error.to_string()))
                })?);
            }
            truncated = file.size > end;
            if bytes.contains(&0) {
                // Not text after all.
                viewer = Viewer::None;
            } else {
                if !truncated
                    && let Ok(exact) = std::str::from_utf8(&bytes)
                    && super::even_line_ends(exact)
                {
                    source = Some(exact.to_owned());
                    version = Some(file.version);
                }
                let content = String::from_utf8_lossy(&bytes).into_owned();
                if viewer == Viewer::Markdown {
                    html = Some(crate::markdown::render(&content));
                } else {
                    text = Some(content);
                }
            }
        }
        if matches!(
            viewer,
            Viewer::Document | Viewer::Spreadsheet | Viewer::Slides
        ) {
            let store = std::sync::Arc::clone(services.chunks.store());
            let shown = path.to_string();
            let pictures = move |version| larder_odf::PictureLinks {
                base: Some(crate::format::picture_base(
                    &id.to_string(),
                    &shown,
                    version,
                )),
                local: std::collections::HashMap::new(),
            };
            match larder_service::document_preview(
                &services.database,
                store,
                user,
                id,
                path,
                pictures,
            )
            .await
            .map_err(files_error)?
            {
                Some(document) => {
                    html = Some(document.html);
                    version = Some(document.version);
                }
                // Too large, or not a document Larder can read.
                None => viewer = Viewer::None,
            }
        }
        Ok(Preview {
            viewer,
            text,
            html,
            truncated,
            version,
            source,
        })
    }

    pub fn library_id(text: &str) -> Result<larder_core::LibraryId, ServerFnError> {
        text.parse()
            .map_err(|_| files_error(FilesError::LibraryNotFound))
    }

    pub fn entry_path(text: &str) -> Result<larder_core::EntryPath, ServerFnError> {
        text.parse()
            .map_err(|error| files_error(FilesError::InvalidName(error)))
    }

    /// `/`-separated names; empty pieces are skipped.
    pub fn entry_names(text: &str) -> Result<Vec<larder_core::EntryName>, ServerFnError> {
        text.split('/')
            .filter(|name| !name.is_empty())
            .map(|name| {
                name.parse()
                    .map_err(|error| files_error(FilesError::InvalidName(error)))
            })
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn internal_failures_are_not_shown() {
            let message = |error| match files_error(error) {
                ServerFnError::ServerError(message) => message,
                other => panic!("not a server error: {other:?}"),
            };
            assert_eq!(
                message(FilesError::Storage("os error 5".to_owned())),
                "Something went wrong. Please try again later."
            );
            // Errors the user can act on are still told as they are.
            assert_ne!(
                message(FilesError::NotFound),
                "Something went wrong. Please try again later."
            );
        }
    }
}

/// The signed-in user's libraries.
#[server(endpoint = "libraries")]
pub async fn list_libraries() -> Result<LibraryList, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let libraries = larder_service::list_libraries(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    let sizes = larder_service::library_sizes(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    let mut list = LibraryList {
        now: server::now(),
        libraries: libraries
            .iter()
            .map(|library| {
                let mut info = server::library_info(library, larder_core::Access::Owner);
                info.size = Some(sizes.get(&library.id).copied().unwrap_or_default());
                info
            })
            .collect(),
    };
    server::mark_starred(&services, &user, &mut list.libraries).await?;
    Ok(list)
}

/// Creates a library for the signed-in user.
#[server(endpoint = "create_library")]
pub async fn create_library(name: String) -> Result<LibraryInfo, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let library = larder_service::create_library(&services.database, &user, &name)
        .await
        .map_err(server::files_error)?;
    Ok(server::library_info(&library, larder_core::Access::Owner))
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
/// What a folder holds, at any depth (D-059).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderCounts {
    pub files: i64,
    pub folders: i64,
    pub size: i64,
}

/// Counts what the folder at `path` holds.
#[server(endpoint = "folder_contents")]
pub async fn folder_contents(
    library_id: String,
    path: String,
) -> Result<FolderCounts, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let path = server::entry_path(&path)?;
    let stats = larder_service::folder_stats(&services.database, &user, id, &path)
        .await
        .map_err(server::files_error)?;
    Ok(FolderCounts {
        files: stats.files,
        folders: stats.folders,
        size: stats.size,
    })
}

#[server(endpoint = "folder")]
pub async fn list_folder(library_id: String, path: String) -> Result<FolderListing, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let path = server::entry_path(&path)?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    if scope.library.encrypted {
        // Its names are sealed; the browser lists it (D-039).
        return Ok(FolderListing {
            now: server::now(),
            library: server::scope_info(id, &scope),
            path: "/".to_owned(),
            entries: Vec::new(),
        });
    }
    let entries = larder_service::list_folder(&services.database, &user, id, &path)
        .await
        .map_err(server::files_error)?;
    let starred = larder_service::favorite_nodes(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    Ok(FolderListing {
        now: server::now(),
        library: server::scope_info(id, &scope),
        path: path.to_string(),
        entries: entries
            .into_iter()
            .map(|entry| EntryInfo {
                thumbnail: !entry.is_folder
                    && larder_core::has_thumbnail(&entry.name)
                    && entry.size.is_some_and(|size| {
                        u64::try_from(size)
                            .is_ok_and(|size| size <= larder_service::THUMBNAIL_SOURCE_LIMIT)
                    }),
                starred: starred.contains(&entry.node_id),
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

/// Moves (`mode` "move") or copies (`mode` "copy") the entries `names` of
/// the folder `folder` into the folder `target`, as one change. `names` is
/// `/`-separated (names never contain `/`). Returns the names they got there
/// ("name (1).ext" where a name was taken).
#[server(endpoint = "transfer_entries")]
pub async fn transfer_entries(
    library_id: String,
    folder: String,
    names: String,
    target: String,
    mode: String,
) -> Result<Vec<String>, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let (id, folder, target) = (
        server::library_id(&library_id)?,
        server::entry_path(&folder)?,
        server::entry_path(&target)?,
    );
    let names = server::entry_names(&names)?;
    let result = match mode.as_str() {
        "move" => {
            larder_service::move_paths(&services.database, &user, id, &folder, &names, &target)
                .await
        }
        "copy" => {
            larder_service::copy_paths(&services.database, &user, id, &folder, &names, &target)
                .await
        }
        _ => return Err(ServerFnError::new("Unknown operation.")),
    };
    result
        .map(|names| names.iter().map(ToString::to_string).collect())
        .map_err(server::files_error)
}

/// Deletes the entries `names` (`/`-separated) of the folder `folder` with
/// everything in them, as one change.
#[server(endpoint = "delete_entries")]
pub async fn delete_entries(
    library_id: String,
    folder: String,
    names: String,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::delete_paths(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        &server::entry_path(&folder)?,
        &server::entry_names(&names)?,
    )
    .await
    .map(|_| ())
    .map_err(server::files_error)
}

/// Creates an empty file `name` in the folder `parent`.
#[server(endpoint = "create_file")]
pub async fn create_file(
    library_id: String,
    parent: String,
    name: String,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let name: larder_core::EntryName = name
        .trim()
        .parse()
        .map_err(|error| server::files_error(larder_service::FilesError::InvalidName(error)))?;
    larder_service::create_file(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        &server::entry_path(&parent)?.join(name),
    )
    .await
    .map_err(server::files_error)
}

/// Makes a new, empty office file in the folder `parent`, named `name`,
/// or the first free "name (n).ext" (D-079): a spreadsheet if `kind` is
/// [`NewKind::Spreadsheet`] (".ods" added if missing; "Untitled spreadsheet" if
/// empty; D-104), else a text document (".odt"; "Untitled document").
#[server(endpoint = "create_document")]
pub async fn create_document(
    library_id: String,
    parent: String,
    name: String,
    #[server(default)] kind: NewKind,
) -> Result<NewDocument, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let kind = match kind {
        NewKind::Text => larder_service::OfficeKind::Text,
        NewKind::Spreadsheet => larder_service::OfficeKind::Spreadsheet,
    };
    let name = document_name(&name, kind)
        .parse::<larder_core::EntryName>()
        .map_err(|error| server::files_error(larder_service::FilesError::InvalidName(error)))?;
    let folder = server::entry_path(&parent)?;
    let committed = larder_service::create_document(
        &services.database,
        &services.chunks,
        &user,
        server::library_id(&library_id)?,
        &folder,
        &name,
        kind,
    )
    .await
    .map_err(server::files_error)?;
    Ok(NewDocument {
        path: folder.join(committed.name).to_string(),
        library_id,
    })
}

/// Makes a text document of the Word file at `path`, beside it, and
/// gives where (D-088). The Word file stays as it is.
#[server(endpoint = "open_word_file")]
pub async fn open_word_file(
    library_id: String,
    path: String,
) -> Result<NewDocument, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let path = server::entry_path(&path)?;
    let committed = larder_service::import_word_file(
        &services.database,
        std::sync::Arc::clone(services.chunks.store()),
        &services.chunks,
        &user,
        server::library_id(&library_id)?,
        &path,
    )
    .await
    .map_err(server::files_error)?
    .ok_or_else(|| ServerFnError::new("Larder can't read this Word file."))?;
    let folder = path
        .split_last()
        .map(|(folder, _)| folder)
        .unwrap_or_default();
    Ok(NewDocument {
        path: folder.join(committed.name).to_string(),
        library_id,
    })
}

/// Makes a spreadsheet of the Excel workbook at `path`, beside it, and
/// gives where (D-106). The workbook stays as it is.
#[server(endpoint = "open_excel_file")]
pub async fn open_excel_file(
    library_id: String,
    path: String,
) -> Result<NewDocument, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let path = server::entry_path(&path)?;
    let committed = larder_service::import_excel_file(
        &services.database,
        std::sync::Arc::clone(services.chunks.store()),
        &services.chunks,
        &user,
        server::library_id(&library_id)?,
        &path,
    )
    .await
    .map_err(server::files_error)?
    .ok_or_else(|| ServerFnError::new("Larder can't read this Excel workbook."))?;
    let folder = path
        .split_last()
        .map(|(folder, _)| folder)
        .unwrap_or_default();
    Ok(NewDocument {
        path: folder.join(committed.name).to_string(),
        library_id,
    })
}

/// What [`create_document`] makes: a text document unless the form says
/// otherwise; a value it doesn't know is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewKind {
    /// A text document (`.odt`).
    #[default]
    Text,
    /// A spreadsheet (`.ods`).
    Spreadsheet,
}

/// A document [`create_document`] made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDocument {
    /// The library it is in, as the request named it.
    pub library_id: String,
    pub path: String,
}

/// The file name for a new office file of `kind` called `name`.
#[cfg(any(feature = "ssr", test))]
fn document_name(name: &str, kind: larder_service::OfficeKind) -> String {
    let (extension, untitled) = match kind {
        larder_service::OfficeKind::Text => (".odt", "Untitled document"),
        larder_service::OfficeKind::Spreadsheet => (".ods", "Untitled spreadsheet"),
    };
    let name = name.trim();
    let has_extension = name.to_ascii_lowercase().ends_with(extension);
    let stem = if has_extension {
        &name[..name.len() - extension.len()]
    } else {
        name
    };
    match (stem.trim().is_empty(), has_extension) {
        (true, _) => format!("{untitled}{extension}"),
        (false, true) => name.to_owned(),
        (false, false) => format!("{name}{extension}"),
    }
}

/// An entry in a library's trash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashInfo {
    pub node_id: i64,
    /// The change that deleted it; with `node_id` it names the item.
    pub deleted_seq: i64,
    pub name: String,
    pub is_folder: bool,
    pub size: Option<i64>,
    /// The folder it was in, as a path (`/` for the root).
    pub folder: String,
    /// Seconds since 1970.
    pub deleted_at: i64,
    pub deleted_by: Option<String>,
}

/// A library's trash, newest deletes first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashListing {
    pub now: i64,
    pub library: LibraryInfo,
    pub items: Vec<TrashInfo>,
}

/// The trash of a library.
#[server(endpoint = "trash")]
pub async fn list_trash(library_id: String) -> Result<TrashListing, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    let items = larder_service::list_trash(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    // Stored sizes would count what sealing adds (D-042).
    let sizes = !scope.library.encrypted;
    Ok(TrashListing {
        now: server::now(),
        library: server::scope_info(id, &scope),
        items: items
            .into_iter()
            .map(|item| TrashInfo {
                node_id: item.node_id.get(),
                deleted_seq: item.deleted_seq,
                name: item.name,
                is_folder: item.is_folder,
                size: item.size.filter(|_| sizes),
                folder: format!("/{}", item.folder.join("/")),
                deleted_at: item.deleted_at,
                deleted_by: item.deleted_by,
            })
            .collect(),
    })
}

/// Puts a trash item back; returns the path it got.
#[server(endpoint = "restore_trash_item")]
pub async fn restore_trash_item(
    library_id: String,
    node_id: i64,
    deleted_seq: i64,
) -> Result<String, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::restore_from_trash(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        larder_core::NodeId::new(node_id),
        deleted_seq,
    )
    .await
    .map(|path| path.to_string())
    .map_err(server::files_error)
}

/// Puts several trash items back, in order; `items` lists them as
/// `node_id:deleted_seq`, comma-separated. Returns how many came back; on a
/// failure, says how many had come back before it.
#[server(endpoint = "restore_trash_items")]
pub async fn restore_trash_items(library_id: String, items: String) -> Result<u64, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let items: Vec<(i64, i64)> = items
        .split(',')
        .filter(|item| !item.is_empty())
        .map(|item| {
            item.split_once(':')
                .and_then(|(node, seq)| Some((node.parse().ok()?, seq.parse().ok()?)))
                .ok_or_else(|| ServerFnError::new("Something went wrong. Please try again later."))
        })
        .collect::<Result<_, _>>()?;
    let mut restored = 0;
    for (node, deleted_seq) in items {
        if let Err(error) = larder_service::restore_from_trash(
            &services.database,
            &user,
            id,
            larder_core::NodeId::new(node),
            deleted_seq,
        )
        .await
        {
            let ServerFnError::ServerError(message) = server::files_error(error) else {
                unreachable!("files_error makes server errors");
            };
            return Err(ServerFnError::new(if restored == 0 {
                message
            } else {
                format!("{restored} restored, then: {message}")
            }));
        }
        restored += 1;
    }
    Ok(restored)
}

/// Empties the library's trash for good (its owner only).
#[server(endpoint = "empty_trash")]
pub async fn empty_trash(library_id: String) -> Result<u64, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::empty_trash(&services.database, &user, server::library_id(&library_id)?)
        .await
        .map_err(server::files_error)
}

/// One version of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub file_version_id: i64,
    pub size: i64,
    /// When it became the file's version, in seconds since 1970, and by whom.
    pub changed_at: i64,
    pub changed_by: Option<String>,
    /// The file's name then.
    pub name: String,
    pub current: bool,
}

/// A file's versions, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVersions {
    pub now: i64,
    pub library: LibraryInfo,
    /// Normalised path of the file.
    pub path: String,
    pub versions: Vec<VersionInfo>,
}

/// The versions of the file at `path`.
#[server(endpoint = "file_history")]
pub async fn file_history(library_id: String, path: String) -> Result<FileVersions, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let path = server::entry_path(&path)?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    let versions = larder_service::file_history(&services.database, &user, id, &path)
        .await
        .map_err(server::files_error)?;
    // Encrypted libraries: sizes before sealing (D-042).
    let plain = if scope.library.encrypted {
        let files: Vec<(i64, i64)> = versions
            .iter()
            .map(|version| (version.file_version_id, version.size))
            .collect();
        Some(
            larder_service::plain_sizes(&services.database, &files)
                .await
                .map_err(server::files_error)?,
        )
    } else {
        None
    };
    Ok(FileVersions {
        now: server::now(),
        library: server::scope_info(id, &scope),
        path: path.to_string(),
        versions: versions
            .into_iter()
            .map(|version| VersionInfo {
                file_version_id: version.file_version_id,
                size: plain
                    .as_ref()
                    .and_then(|sizes| sizes.get(&version.file_version_id).copied())
                    .unwrap_or(version.size),
                changed_at: version.changed_at,
                changed_by: version.changed_by,
                name: version.name,
                current: version.current,
            })
            .collect(),
    })
}

/// Makes the earlier version `version` the current one of the file at `path`.
#[server(endpoint = "restore_file_version")]
pub async fn restore_file_version(
    library_id: String,
    path: String,
    version: i64,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::restore_file_version(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        &server::entry_path(&path)?,
        version,
    )
    .await
    .map_err(server::files_error)
}

/// One change of a library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeInfo {
    pub seq: i64,
    /// Seconds since 1970.
    pub created_at: i64,
    pub author: Option<String>,
    pub description: String,
}

/// A page of a library's changes, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryChanges {
    pub now: i64,
    pub library: LibraryInfo,
    pub changes: Vec<ChangeInfo>,
    /// Whether there are older changes than these.
    pub more: bool,
}

/// Changes per page of the library's history.
#[cfg(feature = "ssr")]
const CHANGES_PER_PAGE: usize = 50;

#[cfg(feature = "ssr")]
fn change_info(change: larder_service::ChangeRecord) -> ChangeInfo {
    ChangeInfo {
        seq: change.seq,
        created_at: change.created_at,
        author: change.author,
        description: change.description,
    }
}

/// The library's changes, newest first: all before change `before`, made
/// on or before the UTC day `date` (`YYYY-MM-DD`) and, with `name`, those
/// that touched an entry whose name contains it (D-061).
#[server(endpoint = "library_changes")]
pub async fn list_changes(
    library_id: String,
    before: Option<i64>,
    date: Option<String>,
    name: Option<String>,
) -> Result<LibraryChanges, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    let until = match date
        .as_deref()
        .map(str::trim)
        .filter(|date| !date.is_empty())
    {
        None => None,
        Some(date) => Some(
            crate::format::day_start(date)
                .ok_or_else(|| ServerFnError::new("Pick a date such as 2026-12-21."))?
                + 86_400,
        ),
    };
    let filter = larder_service::ChangeFilter {
        before,
        until,
        name: name.filter(|name| !name.trim().is_empty()),
    };
    let limit = i64::try_from(CHANGES_PER_PAGE + 1).unwrap_or(i64::MAX);
    let mut changes =
        larder_service::filtered_changes(&services.database, &user, id, &filter, limit)
            .await
            .map_err(server::files_error)?;
    let more = changes.len() > CHANGES_PER_PAGE;
    changes.truncate(CHANGES_PER_PAGE);
    Ok(LibraryChanges {
        now: server::now(),
        library: server::scope_info(id, &scope),
        changes: changes.into_iter().map(change_info).collect(),
        more,
    })
}

/// What a change did to one entry (D-061).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedEntry {
    /// `added`, `deleted`, `renamed`, `moved` or `changed`.
    pub change: String,
    pub name: String,
    /// The name before, when renamed or moved under a new name.
    pub old_name: Option<String>,
    pub is_folder: bool,
}

/// The entries of a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedEntries {
    pub entries: Vec<ChangedEntry>,
    /// There are more than these.
    pub limited: bool,
}

/// What change `seq` of the library did, entry by entry.
#[server(endpoint = "change_items")]
pub async fn change_items(library_id: String, seq: i64) -> Result<ChangedEntries, ServerFnError> {
    use larder_service::ItemChange;
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let items = larder_service::change_items(&services.database, &user, id, seq)
        .await
        .map_err(server::files_error)?;
    Ok(ChangedEntries {
        limited: items.len() >= larder_service::CHANGE_ITEMS_LIMIT,
        entries: items
            .into_iter()
            .map(|item| ChangedEntry {
                change: match item.change {
                    ItemChange::Added => "added",
                    ItemChange::Deleted => "deleted",
                    ItemChange::Renamed => "renamed",
                    ItemChange::Moved => "moved",
                    ItemChange::Changed => "changed",
                }
                .to_owned(),
                name: item.name,
                old_name: item.old_name,
                is_folder: item.is_folder,
            })
            .collect(),
    })
}

/// One folder of a library as it was after a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotListing {
    pub now: i64,
    pub library: LibraryInfo,
    pub change: ChangeInfo,
    /// Normalised path of the folder (`/` for the root).
    pub path: String,
    pub entries: Vec<EntryInfo>,
}

/// The folder at `path` as it was after change `at`.
#[server(endpoint = "snapshot")]
pub async fn list_snapshot(
    library_id: String,
    at: i64,
    path: String,
) -> Result<SnapshotListing, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let path = server::entry_path(&path)?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    let change = larder_service::change(&services.database, &user, id, at)
        .await
        .map_err(server::files_error)?;
    let entries = larder_service::list_folder_at(&services.database, &user, id, at, &path)
        .await
        .map_err(server::files_error)?;
    // Encrypted libraries: sizes before sealing (D-042).
    let files: Vec<(i64, i64)> = entries
        .iter()
        .filter_map(|entry| Some((entry.file_version_id?, entry.size?)))
        .collect();
    let plain = if scope.library.encrypted {
        Some(
            larder_service::plain_sizes(&services.database, &files)
                .await
                .map_err(server::files_error)?,
        )
    } else {
        None
    };
    Ok(SnapshotListing {
        now: server::now(),
        library: server::scope_info(id, &scope),
        change: change_info(change),
        path: path.to_string(),
        entries: entries
            .into_iter()
            .map(|entry| EntryInfo {
                size: match (&plain, entry.file_version_id) {
                    (Some(sizes), Some(version)) => sizes.get(&version).copied(),
                    _ => entry.size,
                },
                name: entry.name,
                is_folder: entry.is_folder,
                changed_at: entry.changed_at,
                // Thumbnails are of the current version only.
                thumbnail: false,
                starred: false,
            })
            .collect(),
    })
}

/// Restores the entry at `path` as it was after change `at`; returns the
/// path it has now.
#[server(endpoint = "restore_from_snapshot")]
pub async fn restore_snapshot_entry(
    library_id: String,
    at: i64,
    path: String,
) -> Result<String, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::restore_from_snapshot(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        at,
        &server::entry_path(&path)?,
    )
    .await
    .map(|path| path.to_string())
    .map_err(server::files_error)
}

/// Makes the whole library as it was after change `at`; returns whether
/// anything changed.
#[server(endpoint = "restore_library")]
pub async fn restore_library(library_id: String, at: i64) -> Result<bool, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::restore_library(
        &services.database,
        &user,
        server::library_id(&library_id)?,
        at,
    )
    .await
    .map_err(server::files_error)
}

/// A library's history setting and the space it takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySettings {
    pub library: LibraryInfo,
    /// Bytes the current files take in the store.
    pub current_bytes: i64,
    /// Bytes only earlier versions and deleted files take.
    pub history_bytes: i64,
}

/// The history setting and space of one of the signed-in user's libraries.
#[server(endpoint = "library_settings")]
pub async fn library_settings(id: String) -> Result<HistorySettings, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&id)?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    let (current_bytes, history_bytes) =
        larder_service::library_space(&services.database, &user, id)
            .await
            .map_err(server::files_error)?;
    Ok(HistorySettings {
        library: server::scope_info(id, &scope),
        current_bytes,
        history_bytes,
    })
}

/// Sets how long a library keeps history: `keep` is `year` or `all`.
#[server(endpoint = "set_library_history")]
pub async fn set_library_history(id: String, keep: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let days = match keep.as_str() {
        "year" => Some(365),
        "all" => None,
        _ => return Err(ServerFnError::new("Choose how long to keep history.")),
    };
    larder_service::set_history_days(&services.database, &user, server::library_id(&id)?, days)
        .await
        .map_err(server::files_error)
}

/// Which viewer the file page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Viewer {
    Image,
    Text,
    Markdown,
    Audio,
    Video,
    Pdf,
    /// OpenDocument text, as HTML from the server (D-076).
    Document,
    /// A spreadsheet, as HTML tables from the server (D-089).
    Spreadsheet,
    /// A presentation, as HTML slides from the server (D-090).
    Slides,
    None,
}

/// A file and what its page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileShown {
    pub now: i64,
    pub library: LibraryInfo,
    /// Normalised path of the file.
    pub path: String,
    pub name: String,
    pub size: i64,
    pub changed_at: i64,
    pub viewer: Viewer,
    /// Text files: the start of the text.
    pub text: Option<String>,
    /// Markdown: the start, rendered with nothing active in it. Documents:
    /// the whole document, every value from it checked.
    pub html: Option<String>,
    /// Whether `text` or `html` stops before the end of the file.
    pub truncated: bool,
    /// The files before and after this one in its folder, by name.
    pub previous: Option<String>,
    pub next: Option<String>,
    /// Starred by the user (D-050).
    pub starred: bool,
    /// Text and Markdown the user may edit here (D-087).
    pub text_editable: bool,
    /// Documents: the version shown, which edits save over (D-075). Text
    /// and Markdown being edited: the version of `source`.
    pub version: Option<i64>,
    /// Text and Markdown up to [`EDIT_TEXT_BYTES`], asked for to edit by
    /// those who may change them: the whole file (D-087). `text` is then
    /// left out, as it would be the same.
    pub source: Option<String>,
}

/// The largest text or Markdown file edited in the browser (D-087): the
/// most the viewer shows.
pub const EDIT_TEXT_BYTES: usize = 1 << 20;

/// Whether every line of `text` ends the same way, "\n" or "\r\n": a text
/// area gives back "\n" only, so the editor can write the file back as
/// it was only then (D-087).
#[cfg_attr(not(feature = "ssr"), allow(dead_code))]
fn even_line_ends(text: &str) -> bool {
    let crlf = text.matches("\r\n").count();
    text.matches('\r').count() == crlf && (crlf == 0 || text.matches('\n').count() == crlf)
}

/// Text shown in the viewer: at most this many bytes.
#[cfg(feature = "ssr")]
const TEXT_PREVIEW_BYTES: u64 = 1 << 20;

/// The file at `path` and its preview; with `edit`, a text or Markdown
/// file's whole text to edit, if the user may (D-087).
#[server(endpoint = "file_preview")]
pub async fn file_preview(
    library_id: String,
    path: String,
    edit: bool,
) -> Result<FileShown, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let path = server::entry_path(&path)?;
    let (folder, name) = path
        .split_last()
        .ok_or_else(|| server::files_error(larder_service::FilesError::IsAFolder))?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(server::files_error)?;
    let entries = larder_service::list_folder(&services.database, &user, id, &folder)
        .await
        .map_err(server::files_error)?;
    let files: Vec<_> = entries.iter().filter(|entry| !entry.is_folder).collect();
    let position = files
        .iter()
        .position(|entry| entry.name == name.as_str())
        .ok_or_else(|| {
            let error = if entries.iter().any(|entry| entry.name == name.as_str()) {
                larder_service::FilesError::IsAFolder
            } else {
                larder_service::FilesError::NotFound
            };
            server::files_error(error)
        })?;
    let entry = files[position];
    let size = entry.size.unwrap_or_default();
    let starred = larder_service::favorite_nodes(&services.database, &user, id)
        .await
        .map_err(server::files_error)?
        .contains(&entry.node_id);
    let server::Preview {
        viewer,
        mut text,
        mut html,
        truncated,
        mut version,
        source,
    } = server::preview(&services, &user, id, &path, name.as_str()).await?;
    let library = server::scope_info(id, &scope);
    let editable = matches!(viewer, Viewer::Text | Viewer::Markdown);
    // Whether it could be edited: the page offers to.
    let can_edit = editable && library.access != "r" && source.is_some();
    let source = if edit && can_edit { source } else { None };
    if editable && source.is_none() {
        // Not being edited: nothing saves over a version.
        version = None;
    }
    if source.is_some() {
        // The editor shows the text, and draws Markdown itself.
        text = None;
        html = None;
    }
    Ok(FileShown {
        now: server::now(),
        library,
        path: path.to_string(),
        name: name.to_string(),
        size,
        changed_at: entry.changed_at,
        viewer,
        text,
        html,
        truncated,
        version,
        source,
        text_editable: can_edit,
        previous: position
            .checked_sub(1)
            .map(|index| files[index].name.clone()),
        next: files.get(position + 1).map(|entry| entry.name.clone()),
        starred,
    })
}

#[cfg(test)]
mod tests {
    use super::document_name;

    #[test]
    fn only_files_with_one_kind_of_line_end_are_edited() {
        for (text, even) in [
            ("", true),
            ("one line", true),
            ("a\nb\n", true),
            ("a\r\nb\r\n", true),
            ("\n", true),
            ("\r\n", true),
            ("a\r\nb\n", false),
            ("a\nb\r\n", false),
            ("a\rb", false),
            ("a\r", false),
            ("\u{feff}a\r\n", true),
        ] {
            assert_eq!(super::even_line_ends(text), even, "{text:?}");
        }
    }

    #[cfg(feature = "ssr")]
    #[test]
    fn edited_text_is_read_whole() {
        assert_eq!(
            u64::try_from(super::EDIT_TEXT_BYTES).ok(),
            Some(super::TEXT_PREVIEW_BYTES),
            "the viewer reads all of a file the editor takes"
        );
    }

    #[test]
    fn new_office_files_are_named_for_their_kind() {
        let text = larder_service::OfficeKind::Text;
        assert_eq!(document_name("  ", text), "Untitled document.odt");
        assert_eq!(document_name("Plan", text), "Plan.odt");
        assert_eq!(document_name("Plan.ODT", text), "Plan.ODT");
        assert_eq!(document_name("v1.2", text), "v1.2.odt");
        assert_eq!(document_name(".odt", text), "Untitled document.odt");
        let sheet = larder_service::OfficeKind::Spreadsheet;
        assert_eq!(document_name(" ", sheet), "Untitled spreadsheet.ods");
        assert_eq!(document_name("Budget", sheet), "Budget.ods");
        assert_eq!(document_name("Budget.ODS", sheet), "Budget.ODS");
        assert_eq!(document_name("Budget.odt", sheet), "Budget.odt.ods");
        assert_eq!(document_name(" Budget.ods ", sheet), "Budget.ods");
    }
}
