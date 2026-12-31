//! The files of live editing sessions (D-110): which file a session is
//! of, its bytes to start from, and saving it as a new version.

use std::convert::Infallible;
use std::sync::Arc;

use larder_core::Access;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_db::CommittedFile;
use larder_db::Database;
use larder_db::SaveAs;
use larder_db::UserRecord;
use larder_odf::LiveAccess;
use larder_store::ChunkStore;

use crate::ChunkWriter;
use crate::FilesError;
use crate::libraries::scope;

/// What a live session edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveKind {
    /// A spreadsheet (`.ods`).
    Sheet,
    /// A text document (`.odt`).
    Text,
}

/// Which file a session is of, however a person reaches it (their
/// library, or a folder shared with them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiveKey {
    /// The library's own id.
    pub library: LibraryId,
    /// The file's node.
    pub node: NodeId,
}

/// A file someone may open in a live session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveFile {
    /// Its session.
    pub key: LiveKey,
    /// What it is.
    pub kind: LiveKind,
    /// Its current version.
    pub version: i64,
    /// What the person may do in the session.
    pub access: LiveAccess,
}

/// The kind of live document `path` names, by its extension.
#[must_use]
pub fn live_kind(path: &EntryPath) -> Option<LiveKind> {
    let (_, name) = path.split_last()?;
    let (_, extension) = name.as_str().rsplit_once('.')?;
    if extension.eq_ignore_ascii_case("ods") {
        Some(LiveKind::Sheet)
    } else if extension.eq_ignore_ascii_case("odt") {
        Some(LiveKind::Text)
    } else {
        None
    }
}

/// The file at `path` of library (or folder share) `id`, if `user` may
/// see it and it can be edited live: an `.ods` or `.odt` file of a
/// library that isn't encrypted. `None` for other files.
pub async fn live_file(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Option<LiveFile>, FilesError> {
    let Some(kind) = live_kind(path) else {
        return Ok(None);
    };
    let scope = scope(database, user, id, Access::Read).await?;
    scope.plain()?;
    let real = scope.real(path)?;
    let entry = database
        .resolve_path(scope.id(), real.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if entry.is_folder {
        return Err(FilesError::IsAFolder);
    }
    let version = entry.file_version_id.ok_or(FilesError::NotFound)?;
    let access = if scope.access.allows(Access::ReadWrite) {
        LiveAccess::Edit
    } else {
        LiveAccess::Watch
    };
    Ok(Some(LiveFile {
        key: LiveKey {
            library: scope.id(),
            node: entry.node_id,
        },
        kind,
        version,
        access,
    }))
}

/// The bytes of the file at `path` and their version, to start a
/// session from; `None` past the size documents open at.
pub async fn live_document(
    database: &Database,
    store: Arc<ChunkStore>,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Option<(Vec<u8>, i64)>, FilesError> {
    crate::documents::read_document(database, store, user, id, path, None).await
}

/// Saves `bytes` as a new version of the file at `path`, made by `user`,
/// if the file is still at version `base`: refused with
/// [`FilesError::Changed`] if it changed outside the session.
pub async fn save_live(
    database: &Database,
    writer: &ChunkWriter,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    bytes: Vec<u8>,
    base: i64,
) -> Result<CommittedFile, FilesError> {
    let body = futures::stream::iter([Ok::<_, Infallible>(bytes)]);
    crate::uploads::upload_stream_as(
        database,
        writer,
        user,
        id,
        path,
        body,
        SaveAs::IfCurrent { base },
    )
    .await
}
