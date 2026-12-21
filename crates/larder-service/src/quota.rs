//! Storage quotas (D-048): the current files of the libraries a user owns,
//! at the sizes listings show, may not grow past the owner's quota.

use larder_db::Database;
use larder_db::LibraryRecord;

use crate::libraries::FilesError;

/// What `user` uses of their quota, `(usage, quota)` in bytes, if they
/// have one (D-048).
pub async fn my_space(
    database: &Database,
    user: &larder_db::UserRecord,
) -> Result<Option<(i64, i64)>, FilesError> {
    let Some(quota) = database.quota_of(user.id).await? else {
        return Ok(None);
    };
    Ok(Some((database.usage_of(user.id).await?, quota)))
}

/// The listed size of each library `user` owns, by id (D-059).
pub async fn library_sizes(
    database: &Database,
    user: &larder_db::UserRecord,
) -> Result<std::collections::HashMap<larder_core::LibraryId, i64>, FilesError> {
    Ok(database.library_sizes(user.id).await?)
}

/// Bytes sealing adds to each chunk of an encrypted library (D-042).
const SEALING_OVERHEAD: i64 = 40;

/// A file's size as listings show it: `stored` bytes in `chunks` chunks.
pub(crate) fn listed_size(library: &LibraryRecord, stored: i64, chunks: i64) -> i64 {
    if library.encrypted {
        (stored - SEALING_OVERHEAD * chunks).max(0)
    } else {
        stored
    }
}

/// Refuses adding `bytes` to `library` if that would take its owner past
/// their quota. Checked before the change, so changes made at the same
/// moment can pass together.
pub(crate) async fn ensure_room(
    database: &Database,
    library: &LibraryRecord,
    bytes: i64,
) -> Result<(), FilesError> {
    if bytes <= 0 {
        return Ok(());
    }
    let Some(quota) = database.quota_of(library.owner_id).await? else {
        return Ok(());
    };
    if database.usage_of(library.owner_id).await? + bytes > quota {
        return Err(FilesError::QuotaExceeded);
    }
    Ok(())
}

/// Bytes `library`'s owner may still add, if they have a quota: the quota
/// less their usage, plus `freed` (what the change replaces). Streamed
/// uploads stop once past it, before storing the rest (D-053).
pub(crate) async fn room(
    database: &Database,
    library: &LibraryRecord,
    freed: i64,
) -> Result<Option<i64>, FilesError> {
    let Some(quota) = database.quota_of(library.owner_id).await? else {
        return Ok(None);
    };
    Ok(Some(
        quota - database.usage_of(library.owner_id).await? + freed,
    ))
}

/// Refuses restores while `library`'s owner is at or past their quota: a
/// restore's size isn't known beforehand, so one may go past it.
pub(crate) async fn ensure_not_full(
    database: &Database,
    library: &LibraryRecord,
) -> Result<(), FilesError> {
    let Some(quota) = database.quota_of(library.owner_id).await? else {
        return Ok(());
    };
    if database.usage_of(library.owner_id).await? >= quota {
        return Err(FilesError::QuotaExceeded);
    }
    Ok(())
}

/// Listed bytes of the files in the subtrees of `roots`.
pub(crate) async fn subtree_size(
    database: &Database,
    library: &LibraryRecord,
    roots: &[larder_core::NodeId],
) -> Result<i64, FilesError> {
    let entries = database.subtree(library.id, roots).await?;
    listed_total(database, library, &entries).await
}

/// Listed bytes of the files among `entries`.
pub(crate) async fn listed_total(
    database: &Database,
    library: &LibraryRecord,
    entries: &[larder_db::SubtreeEntry],
) -> Result<i64, FilesError> {
    let versions: Vec<i64> = entries
        .iter()
        .filter_map(|entry| entry.file_version_id)
        .collect();
    let counts = if library.encrypted {
        database.chunk_counts(&versions).await?
    } else {
        std::collections::HashMap::new()
    };
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let version = entry.file_version_id?;
            let chunks = counts.get(&version).copied().unwrap_or_default();
            Some(listed_size(library, entry.size.unwrap_or_default(), chunks))
        })
        .sum())
}
