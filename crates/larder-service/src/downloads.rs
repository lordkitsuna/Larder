//! Reading files back out (D-019): one file as a byte stream, optionally a
//! range of it, or files and folders as a zip that is written while it is
//! sent. Neither holds more than a few MiB in memory.

use std::io;
use std::io::Write;
use std::ops::Range;
use std::sync::Arc;

use futures::Stream;
use futures::StreamExt;
use larder_chunk::ChunkId;
use larder_core::Access;
use larder_core::EntryName;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::NodeId;
use larder_db::Database;
use larder_db::EntryRecord;
use larder_db::SubtreeEntry;
use larder_db::UserRecord;
use larder_db::VersionChunk;
use larder_store::ChunkStore;
use tokio::sync::mpsc;

use crate::libraries::FilesError;
use crate::libraries::Scope;
use crate::libraries::scope;
use crate::libraries::snapshot_kept;

/// Largest piece read from the store at once.
const READ_PIECE: u64 = 4 << 20;

/// Pieces read ahead of what the client has taken.
const READ_AHEAD: usize = 2;

/// A file ready to be sent.
#[derive(Debug, Clone)]
pub struct FileDownload {
    pub name: String,
    pub size: u64,
    pub content_hash: [u8; 32],
    /// Seconds since 1970.
    pub changed_at: i64,
    /// The file version sent.
    pub version: i64,
    chunks: Vec<VersionChunk>,
}

/// Looks up the file at `path` for downloading: its current version, or
/// `version` if the file has had it; or with `at`, the file at `path` in the
/// library as it was after that change (then `version` must be `None`).
pub async fn file_download(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    version: Option<i64>,
    at: Option<i64>,
) -> Result<FileDownload, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    scope.plain()?;
    download_in(database, &scope, path, version, at).await
}

/// Looks up a file of an encrypted library for the browser to decrypt
/// (D-042): its sealed bytes, as [`file_download`] picks them with
/// `version` and `at`. Only for encrypted libraries.
pub async fn sealed_download(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    version: Option<i64>,
    at: Option<i64>,
) -> Result<FileDownload, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    if !scope.library.encrypted {
        return Err(FilesError::NotFound);
    }
    download_in(database, &scope, path, version, at).await
}

/// The folder at `path` of an encrypted library and everything in it, for
/// the browser to zip (D-043); with `at`, as it was after that change.
/// Paths start with the folder's name hash, or for the root with the names
/// of what is in it.
pub async fn sealed_subtree(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    at: Option<i64>,
) -> Result<Vec<SubtreeEntry>, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    if !scope.library.encrypted {
        return Err(FilesError::NotFound);
    }
    let folder = resolve(database, &scope, at, path).await?;
    if !folder.is_folder {
        return Err(FilesError::NotAFolder);
    }
    let id = scope.id();
    let roots: Vec<_> = if path.is_root() {
        folder_children(database, id, at, &folder)
            .await?
            .iter()
            .map(|child| child.node_id)
            .collect()
    } else {
        vec![folder.node_id]
    };
    subtree(database, id, at, &roots).await
}

/// What is in `folder`, live or after change `at`.
async fn folder_children(
    database: &Database,
    id: LibraryId,
    at: Option<i64>,
    folder: &EntryRecord,
) -> Result<Vec<EntryRecord>, FilesError> {
    Ok(match at {
        None => database.list_folder(id, folder.node_id).await?,
        Some(seq) => database.list_folder_at(id, seq, folder.node_id).await?,
    })
}

/// `roots` and everything below them, live or after change `at`.
async fn subtree(
    database: &Database,
    id: LibraryId,
    at: Option<i64>,
    roots: &[NodeId],
) -> Result<Vec<SubtreeEntry>, FilesError> {
    Ok(match at {
        None => database.subtree(id, roots).await?,
        Some(seq) => database.subtree_at(id, seq, roots).await?,
    })
}

/// What sizes files have before sealing, by file version, from their
/// versions and stored sizes: the stored size less what sealing adds to
/// each chunk (D-042).
pub async fn plain_sizes(
    database: &Database,
    files: &[(i64, i64)],
) -> Result<std::collections::HashMap<i64, i64>, FilesError> {
    let versions: Vec<i64> = files.iter().map(|(version, _)| *version).collect();
    let counts = database.chunk_counts(&versions).await?;
    Ok(files
        .iter()
        .map(|&(version, size)| {
            let chunks = counts.get(&version).copied().unwrap_or_default();
            let overhead =
                chunks * i64::try_from(larder_crypto::CHUNK_OVERHEAD).unwrap_or_default();
            (version, (size - overhead).max(0))
        })
        .collect())
}

async fn download_in(
    database: &Database,
    scope: &crate::libraries::Scope,
    path: &EntryPath,
    version: Option<i64>,
    at: Option<i64>,
) -> Result<FileDownload, FilesError> {
    let entry = resolve(database, scope, at, path).await?;
    let id = scope.id();
    let (false, Some(current)) = (entry.is_folder, entry.file_version_id) else {
        return Err(FilesError::IsAFolder);
    };
    // An earlier version: only one this file has had, found in its history.
    let (version, size, changed_at) = match version {
        None => (current, entry.size.unwrap_or_default(), entry.changed_at),
        Some(version) if version == current => {
            (current, entry.size.unwrap_or_default(), entry.changed_at)
        }
        Some(_) if at.is_some() => return Err(FilesError::NotFound),
        Some(version) => {
            let record = database
                .file_history(id, entry.node_id)
                .await?
                .into_iter()
                .find(|record| record.file_version_id == version)
                .ok_or(FilesError::NotFound)?;
            (version, record.size, record.changed_at)
        }
    };
    Ok(FileDownload {
        name: entry.name,
        size: u64::try_from(size).unwrap_or_default(),
        content_hash: database.content_hash(version).await?,
        changed_at,
        version,
        chunks: database.version_chunks(version).await?,
    })
}

/// The first `limit` bytes of the file version `version`, `size` bytes
/// long, for indexing (D-091).
pub(crate) async fn read_version(
    database: &Database,
    store: Arc<ChunkStore>,
    version: i64,
    size: u64,
    limit: u64,
) -> Result<Vec<u8>, FilesError> {
    use futures::StreamExt;

    let file = FileDownload {
        name: String::new(),
        size,
        content_hash: [0; 32],
        changed_at: 0,
        version,
        chunks: database.version_chunks(version).await?,
    };
    let end = size.min(limit);
    let mut stream = std::pin::pin!(file.stream(store, 0..end));
    let mut bytes = Vec::with_capacity(usize::try_from(end).unwrap_or_default());
    while let Some(piece) = stream.next().await {
        bytes.extend(piece.map_err(|error| FilesError::Storage(error.to_string()))?);
    }
    Ok(bytes)
}

impl FileDownload {
    /// Where each chunk starts, in order.
    pub fn chunk_offsets(&self) -> Vec<i64> {
        self.chunks.iter().map(|chunk| chunk.offset).collect()
    }

    /// The bytes in `range` (clamped to the file), as a stream of pieces of
    /// at most 4 MiB, read one piece ahead.
    pub fn stream(
        &self,
        store: Arc<ChunkStore>,
        range: Range<u64>,
    ) -> impl Stream<Item = io::Result<Vec<u8>>> + Send + 'static {
        let pieces = pieces(&self.chunks, self.size, range);
        futures::stream::iter(pieces)
            .map(move |(id, offset, length)| {
                let store = Arc::clone(&store);
                async move {
                    tokio::task::spawn_blocking(move || store.read_range(&id, offset, length))
                        .await
                        .map_err(io::Error::other)?
                }
            })
            .buffered(READ_AHEAD)
    }
}

/// The reads that make up `range` of a file: chunk, offset in the chunk,
/// length. Each is at most [`READ_PIECE`] long.
fn pieces(chunks: &[VersionChunk], size: u64, range: Range<u64>) -> Vec<(ChunkId, u64, usize)> {
    let end = range.end.min(size);
    let mut position = range.start;
    let mut pieces = Vec::new();
    // The last chunk that starts at or before `position`.
    let first = chunks.partition_point(|chunk| offset(chunk) <= position);
    for (index, chunk) in chunks.iter().enumerate().skip(first.saturating_sub(1)) {
        if position >= end {
            break;
        }
        let chunk_start = offset(chunk);
        let chunk_end = chunks.get(index + 1).map_or(size, offset);
        while position < chunk_end.min(end) {
            let length = (chunk_end.min(end) - position).min(READ_PIECE);
            pieces.push((
                ChunkId::from_bytes(chunk.chunk_id),
                position - chunk_start,
                usize::try_from(length).expect("a piece is at most 4 MiB"),
            ));
            position += length;
        }
    }
    pieces
}

fn offset(chunk: &VersionChunk) -> u64 {
    u64::try_from(chunk.offset).unwrap_or_default()
}

/// Files and folders ready to be sent as one zip.
#[derive(Debug, Clone)]
pub struct ZipDownload {
    /// File name for the zip, with `.zip`.
    pub name: String,
    entries: Vec<SubtreeEntry>,
}

/// The entry at `path`, live or (with `at`, whole libraries only) after
/// that change.
async fn resolve(
    database: &Database,
    scope: &Scope,
    at: Option<i64>,
    path: &EntryPath,
) -> Result<EntryRecord, FilesError> {
    let id = scope.id();
    if at.is_some() {
        scope.whole()?;
    }
    let path = &scope.real(path)?;
    match at {
        None => database.resolve_path(id, path.names()).await?,
        Some(seq) => {
            snapshot_kept(database, id, seq).await?;
            database.resolve_path_at(id, seq, path.names()).await?
        }
    }
    .ok_or(FilesError::NotFound)
}

/// Collects `names` in the folder `folder` (all of its contents when `names`
/// is empty) with everything below them; with `at`, as they were after that
/// change.
pub async fn zip_download(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    folder: &EntryPath,
    names: &[EntryName],
    at: Option<i64>,
) -> Result<ZipDownload, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    scope.plain()?;
    let parent = resolve(database, &scope, at, folder).await?;
    let id = scope.id();
    if !parent.is_folder {
        return Err(FilesError::NotAFolder);
    }
    let children = folder_children(database, id, at, &parent).await?;
    let roots: Vec<_> = if names.is_empty() {
        children.iter().map(|child| child.node_id).collect()
    } else {
        names
            .iter()
            .map(|name| {
                children
                    .iter()
                    .find(|child| child.name == name.as_str())
                    .map(|child| child.node_id)
                    .ok_or(FilesError::NotFound)
            })
            .collect::<Result<_, _>>()?
    };
    let base = match names {
        [only] => only.as_str().to_owned(),
        _ if folder.is_root() => scope
            .folder_name()
            .map_or_else(|| scope.library.name.to_string(), ToString::to_string),
        _ => parent.name.clone(),
    };
    Ok(ZipDownload {
        name: format!("{base}.zip"),
        entries: subtree(database, id, at, &roots).await?,
    })
}

impl ZipDownload {
    /// Writes the zip on a blocking thread while the returned stream is read;
    /// the channel between them holds at most a few MiB. Entries are stored,
    /// not compressed: most large files are compressed already, and the
    /// archive streams at disk speed.
    pub fn stream(
        self,
        database: Database,
        store: Arc<ChunkStore>,
    ) -> impl Stream<Item = io::Result<Vec<u8>>> + Send + 'static {
        let (sender, receiver) = mpsc::channel(4);
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let writer = ChannelWriter {
                buffer: Vec::with_capacity(CHANNEL_PIECE),
                sender: sender.clone(),
            };
            if let Err(error) = write_zip(&runtime, &database, &store, &self.entries, writer) {
                // The client may be gone; then nobody is left to tell.
                let _ = sender.blocking_send(Err(error));
            }
        });
        futures::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|item| (item, receiver))
        })
    }
}

fn write_zip(
    runtime: &tokio::runtime::Handle,
    database: &Database,
    store: &ChunkStore,
    entries: &[SubtreeEntry],
    writer: ChannelWriter,
) -> io::Result<()> {
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    let mut zip = zip::ZipWriter::new_stream(writer);
    for entry in entries {
        let size = u64::try_from(entry.size.unwrap_or_default()).unwrap_or_default();
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(zip_time(entry.changed_at))
            .large_file(size >= u64::from(u32::MAX));
        match (entry.is_folder, entry.file_version_id) {
            (false, Some(version)) => {
                zip.start_file(entry.path.as_str(), options)
                    .map_err(io::Error::other)?;
                let chunks = runtime
                    .block_on(database.version_chunks(version))
                    .map_err(io::Error::other)?;
                for chunk in chunks {
                    let data = store.read(&ChunkId::from_bytes(chunk.chunk_id))?;
                    zip.write_all(&data)?;
                }
            }
            _ => zip
                .add_directory(entry.path.as_str(), options)
                .map_err(io::Error::other)?,
        }
    }
    zip.finish().map_err(io::Error::other)?.into_inner().flush()
}

/// Bytes per message from the zip thread.
const CHANNEL_PIECE: usize = 1 << 20;

/// Hands what the zip writer writes to the async side in 1 MiB pieces.
struct ChannelWriter {
    buffer: Vec<u8>,
    sender: mpsc::Sender<io::Result<Vec<u8>>>,
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(data);
        if self.buffer.len() >= CHANNEL_PIECE {
            self.flush()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let piece = std::mem::replace(&mut self.buffer, Vec::with_capacity(CHANNEL_PIECE));
        self.sender
            .blocking_send(Ok(piece))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the download was cancelled"))
    }
}

/// A zip timestamp (UTC; zip has no time zones) for `seconds` since 1970;
/// the earliest zip time for anything before 1980.
fn zip_time(seconds: i64) -> zip::DateTime {
    let days = seconds.div_euclid(86_400);
    let in_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let time = (|| {
        zip::DateTime::from_date_and_time(
            u16::try_from(year).ok()?,
            month,
            day,
            u8::try_from(in_day / 3600).ok()?,
            u8::try_from(in_day / 60 % 60).ok()?,
            u8::try_from(in_day % 60).ok()?,
        )
        .ok()
    })();
    time.unwrap_or_default()
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (
        year,
        u8::try_from(month).unwrap_or(1),
        u8::try_from(day).unwrap_or(1),
    )
}

/// What a folder holds, everything below it counted (D-059).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderStats {
    pub files: i64,
    pub folders: i64,
    /// Listed bytes of the files.
    pub size: i64,
}

/// Counts what the folder at `path` holds, at any depth.
pub async fn folder_stats(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<FolderStats, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    let folder = resolve(database, &scope, None, path).await?;
    if !folder.is_folder {
        return Err(FilesError::NotAFolder);
    }
    let at_root = scope.real(path)?.is_root();
    // The library's root has no entry of its own in a subtree: start at
    // what it holds.
    let roots: Vec<_> = if at_root {
        database
            .list_folder(scope.id(), folder.node_id)
            .await?
            .iter()
            .map(|child| child.node_id)
            .collect()
    } else {
        vec![folder.node_id]
    };
    let mut entries = if roots.is_empty() {
        Vec::new()
    } else {
        database.subtree(scope.id(), &roots).await?
    };
    if !at_root {
        entries.retain(|entry| entry.path.contains('/'));
    }
    let folders = entries.iter().filter(|entry| entry.is_folder).count();
    let files = entries.len() - folders;
    Ok(FolderStats {
        files: i64::try_from(files).unwrap_or(i64::MAX),
        folders: i64::try_from(folders).unwrap_or(i64::MAX),
        size: crate::quota::listed_total(database, &scope.library, &entries).await?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(offset: i64, byte: u8) -> VersionChunk {
        VersionChunk {
            offset,
            chunk_id: [byte; 32],
        }
    }

    #[test]
    fn pieces_cover_exactly_the_range() {
        // Chunks of 10, 6 and 5 MiB.
        let mib = 1 << 20;
        let chunks = [chunk(0, 1), chunk(10 * mib, 2), chunk(16 * mib, 3)];
        let size = 21 << 20;
        let summary = |range: Range<u64>| {
            pieces(&chunks, size as u64, range)
                .into_iter()
                .map(|(id, offset, length)| (id.as_bytes()[0], offset, length))
                .collect::<Vec<_>>()
        };
        let mib = mib as u64;
        assert_eq!(
            summary(0..size as u64),
            [
                (1, 0, 4 << 20),
                (1, 4 * mib, 4 << 20),
                (1, 8 * mib, 2 << 20),
                (2, 0, 4 << 20),
                (2, 4 * mib, 2 << 20),
                (3, 0, 4 << 20),
                (3, 4 * mib, 1 << 20),
            ]
        );
        assert_eq!(
            summary(9 * mib..11 * mib),
            [(1, 9 * mib, 1 << 20), (2, 0, 1 << 20)]
        );
        assert_eq!(summary(16 * mib..16 * mib + 1), [(3, 0, 1)]);
        assert_eq!(
            summary(20 * mib..100 * mib),
            [(3, 4 * mib, 1 << 20)],
            "clamped to the file"
        );
        assert!(summary(5..5).is_empty());
    }

    #[test]
    fn zip_times() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(11_169), (2000, 7, 31));
        let time = zip_time(1_766_188_800 + 3_723); // 2025-12-20 01:02:03
        assert_eq!(
            (
                time.year(),
                time.month(),
                time.day(),
                time.hour(),
                time.minute(),
                time.second()
            ),
            (2025, 12, 20, 1, 2, 2),
            "zip seconds are even"
        );
        assert_eq!(zip_time(0), zip::DateTime::default(), "before 1980");
    }
}
