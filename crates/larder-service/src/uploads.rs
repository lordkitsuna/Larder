//! Uploading file contents (D-006, D-017): asking which chunks are needed,
//! storing verified chunks, committing a file version, and a plain streaming
//! upload that chunks on the server.

use std::collections::HashSet;

use larder_chunk::ChunkId;
use larder_chunk::ChunkParams;
use larder_chunk::Chunker;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_db::CommittedFile;
use larder_db::Database;
use larder_db::NewFileVersion;
use larder_db::SaveAs;
use larder_db::UserRecord;

use crate::chunk_writer::ChunkWriter;
use crate::chunk_writer::Stored;
use crate::libraries::FilesError;
use crate::libraries::writable;

/// Chunks of one streamed upload stored at the same time (at most
/// [`max_chunk_size`] each); enough for the writer thread to batch them.
const CHUNKS_IN_FLIGHT: usize = 8;

/// Largest chunk accepted into a plain library: the chunker's maximum
/// (D-004).
fn max_plain_chunk_size() -> usize {
    ChunkParams::default().max_size() as usize
}

/// Largest chunk accepted into any library: a chunk of the chunker's
/// maximum sealed for an encrypted library, nonce and tag added (D-041,
/// D-065).
pub fn max_chunk_size() -> usize {
    max_plain_chunk_size() + larder_crypto::CHUNK_OVERHEAD
}

/// Which of `ids` the client must upload to `library_id`: those not uploaded
/// into this library before, each once, in the order given.
pub async fn needed_chunks(
    database: &Database,
    user: &UserRecord,
    library_id: LibraryId,
    ids: &[ChunkId],
) -> Result<Vec<ChunkId>, FilesError> {
    let library_id = writable(database, user, library_id).await?.id();
    let raw: Vec<[u8; 32]> = ids.iter().map(|id| *id.as_bytes()).collect();
    let present: HashSet<[u8; 32]> = database
        .chunks_in_library(library_id, &raw)
        .await?
        .into_iter()
        .collect();
    let mut seen = HashSet::new();
    Ok(ids
        .iter()
        .filter(|id| !present.contains(id.as_bytes()) && seen.insert(**id))
        .copied()
        .collect())
}

/// Stores a chunk uploaded into `library_id` after checking that `data`
/// really has the id `claimed`.
pub async fn upload_chunk(
    database: &Database,
    writer: &ChunkWriter,
    user: &UserRecord,
    library_id: LibraryId,
    claimed: ChunkId,
    data: Vec<u8>,
) -> Result<(), FilesError> {
    let scope = writable(database, user, library_id).await?;
    let library_id = scope.id();
    let limit = if scope.library.encrypted {
        max_chunk_size()
    } else {
        max_plain_chunk_size()
    };
    if data.is_empty() || data.len() > limit {
        return Err(FilesError::ChunkSize);
    }
    let (data, actual) = tokio::task::spawn_blocking(move || {
        let id = ChunkId::for_data(&data);
        (data, id)
    })
    .await
    .map_err(|_| FilesError::Storage("hashing the chunk failed".to_owned()))?;
    if actual != claimed {
        return Err(FilesError::ChunkMismatch);
    }
    store_chunk(database, writer, library_id, actual, data).await
}

/// Makes a verified chunk durable (unless the store has it) and records it
/// for the library.
///
/// The GC sweep (D-027) deletes a chunk's row and then its file, under the
/// row's lock; recording refreshes the row's time, so the sweep leaves it
/// alone afterwards. A file that was there when this looked may still be
/// gone by the time it is recorded, so after recording a chunk it did not
/// write, this checks the file and writes it again if needed.
async fn store_chunk(
    database: &Database,
    writer: &ChunkWriter,
    library_id: LibraryId,
    id: ChunkId,
    data: Vec<u8>,
) -> Result<(), FilesError> {
    let storage = |error: std::io::Error| FilesError::Storage(error.to_string());
    let size = u32::try_from(data.len()).map_err(|_| FilesError::ChunkSize)?;
    let mut kept = Some(data);
    let mut stored_size = None;
    if !database.chunk_exists(id.as_bytes()).await?
        && let Some(data) = kept.take()
        && let Stored::Written { stored_size: bytes } =
            writer.write(id, data).await.map_err(storage)?
    {
        stored_size = Some(bytes);
    }
    database
        .record_chunk(library_id, id.as_bytes(), size, stored_size)
        .await?;
    if stored_size.is_none() && !chunk_file_exists(writer, id).await? {
        let data = kept.ok_or_else(|| {
            FilesError::Storage("the chunk was removed while it was stored; try again".to_owned())
        })?;
        if let Stored::Written { stored_size: bytes } =
            writer.write(id, data).await.map_err(storage)?
        {
            database
                .record_chunk(library_id, id.as_bytes(), size, Some(bytes))
                .await?;
        }
    }
    Ok(())
}

/// Whether the store has the chunk's file.
async fn chunk_file_exists(writer: &ChunkWriter, id: ChunkId) -> Result<bool, FilesError> {
    let store = std::sync::Arc::clone(writer.store());
    tokio::task::spawn_blocking(move || store.contains(&id))
        .await
        .map_err(|error| FilesError::Storage(error.to_string()))?
        .map_err(|error| FilesError::Storage(error.to_string()))
}

/// Puts a file made of `chunks` (in order, all uploaded into this library) at
/// `path`, as a new file or a new version of an existing one.
pub async fn commit_file(
    database: &Database,
    user: &UserRecord,
    library_id: LibraryId,
    path: &EntryPath,
    chunks: &[ChunkId],
) -> Result<CommittedFile, FilesError> {
    commit_file_as(database, user, library_id, path, chunks, SaveAs::NewVersion).await
}

/// [`commit_file`] for a save from an editor that opened version `base` of
/// the file: refused with [`FilesError::Changed`] if the file is at another
/// version now.
pub async fn save_file(
    database: &Database,
    user: &UserRecord,
    library_id: LibraryId,
    path: &EntryPath,
    chunks: &[ChunkId],
    base: i64,
) -> Result<CommittedFile, FilesError> {
    commit_file_as(
        database,
        user,
        library_id,
        path,
        chunks,
        SaveAs::IfCurrent { base },
    )
    .await
}

/// [`commit_file`], choosing what happens when a file has the name.
pub(crate) async fn commit_file_as(
    database: &Database,
    user: &UserRecord,
    library_id: LibraryId,
    path: &EntryPath,
    chunks: &[ChunkId],
    save_as: SaveAs,
) -> Result<CommittedFile, FilesError> {
    let (parent_path, name) = path.split_last().ok_or(FilesError::IsAFolder)?;
    let scope = writable(database, user, library_id).await?;
    check_base(database, scope.id(), &scope.real(path)?, save_as).await?;
    let (library_id, parent_path) = (scope.id(), scope.real(&parent_path)?);
    let parent = database
        .resolve_path(library_id, parent_path.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    let version = NewFileVersion {
        content_hash: content_hash(chunks),
        chunk_ids: chunks.iter().map(|id| *id.as_bytes()).collect(),
    };
    // The owner's quota: the new size, less the version it replaces (D-048).
    let chunk_count = i64::try_from(chunks.len()).unwrap_or(i64::MAX);
    let mut adding = crate::quota::listed_size(
        &scope.library,
        database.chunks_size(&version.chunk_ids).await?,
        chunk_count,
    );
    if save_as.replaces()
        && let Some(old) = database
            .resolve_path(library_id, scope.real(path)?.names())
            .await?
        && let Some(old_version) = old.file_version_id
    {
        let old_chunks = database
            .chunk_counts(&[old_version])
            .await?
            .get(&old_version)
            .copied()
            .unwrap_or_default();
        adding -=
            crate::quota::listed_size(&scope.library, old.size.unwrap_or_default(), old_chunks);
    }
    crate::quota::ensure_room(database, &scope.library, adding).await?;
    Ok(database
        .commit_file(library_id, parent.node_id, name, &version, user.id, save_as)
        .await?)
}

/// For a save over version `base`, refuses at once if the file at
/// `real_path` isn't at it now, before the quota check or the body: the
/// commit checks again, under the library's lock.
async fn check_base(
    database: &Database,
    library_id: LibraryId,
    real_path: &EntryPath,
    save_as: SaveAs,
) -> Result<(), FilesError> {
    let SaveAs::IfCurrent { base } = save_as else {
        return Ok(());
    };
    match database.resolve_path(library_id, real_path.names()).await? {
        Some(entry) if entry.is_folder => Err(FilesError::IsAFolder),
        Some(entry) if entry.file_version_id == Some(base) => Ok(()),
        _ => Err(FilesError::Changed),
    }
}

/// BLAKE3 over the ordered chunk ids: equal contents give equal hashes.
fn content_hash(chunks: &[ChunkId]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for id in chunks {
        hasher.update(id.as_bytes());
    }
    *hasher.finalize().as_bytes()
}

/// Receives a whole file as a stream of byte pieces, chunks it on the server
/// and commits it at `path`. The access check happens before the body is read.
pub async fn upload_stream<S, B, E>(
    database: &Database,
    writer: &ChunkWriter,
    user: &UserRecord,
    library_id: LibraryId,
    path: &EntryPath,
    body: S,
) -> Result<CommittedFile, FilesError>
where
    S: futures::Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    upload_stream_as(
        database,
        writer,
        user,
        library_id,
        path,
        body,
        SaveAs::NewVersion,
    )
    .await
}

/// [`upload_stream`] for a save from an editor that opened version `base`
/// of the file: refused with [`FilesError::Changed`] if the file is at
/// another version now.
pub async fn save_stream<S, B, E>(
    database: &Database,
    writer: &ChunkWriter,
    user: &UserRecord,
    library_id: LibraryId,
    path: &EntryPath,
    body: S,
    base: i64,
) -> Result<CommittedFile, FilesError>
where
    S: futures::Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    let save_as = SaveAs::IfCurrent { base };
    upload_stream_as(database, writer, user, library_id, path, body, save_as).await
}

/// [`upload_stream`], choosing what happens when a file has the name.
pub(crate) async fn upload_stream_as<S, B, E>(
    database: &Database,
    writer: &ChunkWriter,
    user: &UserRecord,
    library_id: LibraryId,
    path: &EntryPath,
    mut body: S,
    save_as: SaveAs,
) -> Result<CommittedFile, FilesError>
where
    S: futures::Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    use futures::StreamExt;

    if path.is_root() {
        return Err(FilesError::IsAFolder);
    }
    let scope = writable(database, user, library_id).await?;
    // Chunking here would store plaintext: encrypted libraries take sealed
    // chunks from the browser only (D-041).
    scope.plain()?;
    let real_id = scope.id();
    check_base(database, real_id, &scope.real(path)?, save_as).await?;
    // The owner's quota, checked as the body arrives: an upload past it
    // stops at once rather than filling the disk first (D-053). The commit
    // checks again, exactly.
    let replaced = if save_as.replaces() {
        database
            .resolve_path(real_id, scope.real(path)?.names())
            .await?
            .filter(|entry| !entry.is_folder)
            .and_then(|entry| entry.size)
            .unwrap_or_default()
    } else {
        0
    };
    let room = crate::quota::room(database, &scope.library, replaced).await?;
    let mut received: i64 = 0;
    let mut chunker = Chunker::new(ChunkParams::default());
    let mut ids = Vec::new();
    let mut ready: Vec<(ChunkId, Vec<u8>)> = Vec::new();
    // Chunks being stored while more of the body is read and chunked; the
    // writer thread commits whatever is queued together (group commit).
    let mut in_flight = futures::stream::FuturesUnordered::new();
    let mut finished = false;
    while !finished {
        match body.next().await {
            Some(piece) => {
                let piece = piece.map_err(|error| FilesError::Body(error.to_string()))?;
                received = received
                    .saturating_add(i64::try_from(piece.as_ref().len()).unwrap_or(i64::MAX));
                if room.is_some_and(|room| received > room) {
                    return Err(FilesError::QuotaExceeded);
                }
                let Ok(()) = chunker.push(piece.as_ref(), collect_into(&mut ready));
            }
            None => {
                let chunker = std::mem::replace(&mut chunker, Chunker::new(ChunkParams::default()));
                let Ok(()) = chunker.finish(collect_into(&mut ready));
                finished = true;
            }
        }
        for (id, data) in ready.drain(..) {
            ids.push(id);
            while in_flight.len() >= CHUNKS_IN_FLIGHT {
                in_flight.next().await.unwrap_or(Ok(()))?;
            }
            in_flight.push(store_chunk(database, writer, real_id, id, data));
        }
    }
    while let Some(result) = in_flight.next().await {
        result?;
    }
    commit_file_as(database, user, library_id, path, &ids, save_as).await
}

/// A chunker callback that copies each chunk into `ready`.
fn collect_into(
    ready: &mut Vec<(ChunkId, Vec<u8>)>,
) -> impl FnMut(larder_chunk::ChunkRef<'_>) -> Result<(), std::convert::Infallible> + '_ {
    move |chunk| {
        ready.push((chunk.id, chunk.data.to_vec()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_reads_back_the_largest_chunk_accepted() {
        assert_eq!(
            u64::try_from(max_chunk_size()).ok(),
            Some(larder_store::MAX_CHUNK_SIZE)
        );
    }
}
