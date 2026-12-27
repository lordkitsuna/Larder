//! Chunk files under `<root>/chunks`, named by their BLAKE3 id: `<id>` holds
//! the chunk as it is, `<id>.zst` one zstd frame of it (D-026).

use std::collections::BTreeSet;
use std::collections::HashSet;
use std::fs;
use std::fs::File;
use std::io;
use std::io::ErrorKind;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;
use std::process;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use larder_chunk::ChunkId;

/// How a committed batch is made durable (D-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncMode {
    /// One `syncfs` before the renames and one after: two flushes per batch,
    /// whatever its size. They flush the whole filesystem, so other heavy
    /// writers on it add latency; a dedicated volume avoids that.
    #[default]
    Filesystem,
    /// fsync every new chunk file, then each affected folder once. Far slower
    /// for many small chunks (benchmarks in D-013), but touches nothing else.
    PerFile,
}

/// Settings for [`ChunkStore::open`].
#[derive(Debug, Clone, Copy, Default)]
pub struct StoreOptions {
    pub sync: SyncMode,
}

/// Whether adding a chunk stored new bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Written,
    AlreadyPresent,
}

/// zstd level for new chunks: 3 compressed text at about 530 MiB/s on one
/// core and passed incompressible data through at 2.7 GiB/s (D-026).
const ZSTD_LEVEL: i32 = 3;

/// A compressed chunk is kept only if it saves at least this much (a
/// filesystem block) and at least 1/16 of the chunk.
const MIN_SAVING: usize = 4096;

/// Name suffix of compressed chunk files.
const COMPRESSED_SUFFIX: &str = ".zst";

/// A chunk as it will be stored: compressed with zstd when that saves
/// enough space, else as it is. Encoding is CPU work; do it before queueing
/// a chunk for the writer, so uploads compress in parallel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedChunk {
    bytes: Vec<u8>,
    compressed: bool,
}

impl EncodedChunk {
    /// Compresses `data` if that saves enough space.
    pub fn encode(data: Vec<u8>) -> Self {
        if data.len() > MIN_SAVING
            && let Ok(compressed) = zstd::bulk::compress(&data, ZSTD_LEVEL)
        {
            let saved = data.len().saturating_sub(compressed.len());
            if saved >= MIN_SAVING && saved >= data.len() / 16 {
                return Self {
                    bytes: compressed,
                    compressed: true,
                };
            }
        }
        Self {
            bytes: data,
            compressed: false,
        }
    }

    /// `data` as it is, never compressed (benchmarks, or data known not to
    /// compress).
    pub fn raw(data: Vec<u8>) -> Self {
        Self {
            bytes: data,
            compressed: false,
        }
    }

    /// Whether it is stored compressed.
    pub fn is_compressed(&self) -> bool {
        self.compressed
    }

    /// Bytes it takes in the store.
    pub fn stored_len(&self) -> usize {
        self.bytes.len()
    }

    /// The chunk's own bytes.
    fn decode(&self) -> io::Result<Vec<u8>> {
        if self.compressed {
            decompress(&self.bytes)
        } else {
            Ok(self.bytes.clone())
        }
    }
}

/// The largest chunk the store reads back: the chunker's 16 MiB maximum
/// plus the 40 bytes of nonce and tag of a sealed chunk (D-065). It matches
/// `larder_service::max_chunk_size` (tested there) and migration 0020.
pub const MAX_CHUNK_SIZE: u64 = (16 << 20) + 40;

/// The whole chunk from a zstd frame. The frame records the size, which is
/// at most [`MAX_CHUNK_SIZE`].
fn decompress(frame: &[u8]) -> io::Result<Vec<u8>> {
    let size = zstd::zstd_safe::get_frame_content_size(frame)
        .ok()
        .flatten()
        .filter(|size| *size <= MAX_CHUNK_SIZE)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "not a chunk's zstd frame"))?;
    zstd::bulk::decompress(frame, usize::try_from(size).unwrap_or_default())
}

/// Distinguishes temp files written by concurrent writers in one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A directory of content-addressed chunk files, `<root>/chunks/ab/<id>`.
///
/// Durability (D-005, D-013): chunks are added to a [`ChunkBatch`], which writes
/// them to `<root>/tmp` without flushing. [`ChunkBatch::commit`] flushes them,
/// renames them into place and flushes again; only then may a database row
/// referencing them commit. A chunk file under `chunks/` therefore always holds
/// complete, durable data. Only one process may use a store.
#[derive(Debug)]
pub struct ChunkStore {
    chunks: PathBuf,
    tmp: PathBuf,
    sync: SyncMode,
}

impl ChunkStore {
    /// Opens (creating if needed) the store under `root` and deletes temp files
    /// left by a crashed writer.
    pub fn open(root: &Path, options: StoreOptions) -> io::Result<Self> {
        let chunks = root.join("chunks");
        let tmp = root.join("tmp");
        fs::create_dir_all(&chunks)?;
        fs::create_dir_all(&tmp)?;
        for entry in fs::read_dir(&tmp)? {
            fs::remove_file(entry?.path())?;
        }
        Ok(Self {
            chunks,
            tmp,
            sync: options.sync,
        })
    }

    /// Whether the chunk is stored.
    pub fn contains(&self, id: &ChunkId) -> io::Result<bool> {
        Ok(self.path(id).try_exists()? || self.compressed_path(id).try_exists()?)
    }

    /// Starts a batch of chunk writes, made durable together by
    /// [`ChunkBatch::commit`].
    pub fn batch(&self) -> ChunkBatch<'_> {
        ChunkBatch {
            store: self,
            pending: Vec::new(),
            seen: HashSet::new(),
            present_folders: BTreeSet::new(),
        }
    }

    /// Stores one chunk durably (compressed if that pays): a batch of one.
    pub fn write(&self, id: &ChunkId, data: &[u8]) -> io::Result<WriteOutcome> {
        let mut batch = self.batch();
        let outcome = batch.add(id, &EncodedChunk::encode(data.to_vec()))?;
        batch.commit()?;
        Ok(outcome)
    }

    /// The whole chunk.
    pub fn read(&self, id: &ChunkId) -> io::Result<Vec<u8>> {
        match fs::read(self.path(id)) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                decompress(&fs::read(self.compressed_path(id))?)
            }
            result => result,
        }
    }

    /// `length` bytes starting at `offset`; fails if the chunk is shorter. A
    /// compressed chunk is decoded from its start up to the end of the range,
    /// without holding more than the range.
    pub fn read_range(&self, id: &ChunkId, offset: u64, length: usize) -> io::Result<Vec<u8>> {
        use std::io::Read;
        use std::io::Seek;

        let mut data = vec![0; length];
        match File::open(self.path(id)) {
            Ok(mut file) => {
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(&mut data)?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let file = File::open(self.compressed_path(id))?;
                let mut decoder = zstd::stream::read::Decoder::new(file)?;
                io::copy(&mut (&mut decoder).take(offset), &mut io::sink())?;
                decoder.read_exact(&mut data)?;
            }
            Err(error) => return Err(error),
        }
        Ok(data)
    }

    /// The uncompressed chunk file opened for reading, for the store
    /// benchmark's cold reads; fails for a compressed chunk.
    pub fn open_chunk(&self, id: &ChunkId) -> io::Result<File> {
        File::open(self.path(id))
    }

    /// Deletes a chunk; `false` if it wasn't there. Only the GC sweep calls this.
    pub fn remove(&self, id: &ChunkId) -> io::Result<bool> {
        let mut removed = false;
        for path in [self.path(id), self.compressed_path(id)] {
            match fs::remove_file(path) {
                Ok(()) => removed = true,
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(removed)
    }

    /// When the chunk's file was last written.
    pub fn modified(&self, id: &ChunkId) -> io::Result<std::time::SystemTime> {
        match fs::metadata(self.path(id)) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                fs::metadata(self.compressed_path(id))?.modified()
            }
            result => result?.modified(),
        }
    }

    /// Every stored chunk id, for the GC sweep. File names that aren't chunk ids
    /// are skipped.
    pub fn ids(&self) -> io::Result<Vec<ChunkId>> {
        let mut ids = Vec::new();
        let mut folders = vec![self.chunks.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    folders.push(entry.path());
                } else if let Some(id) = entry.file_name().to_str().and_then(|name| {
                    name.strip_suffix(COMPRESSED_SUFFIX)
                        .unwrap_or(name)
                        .parse()
                        .ok()
                }) {
                    ids.push(id);
                }
            }
        }
        Ok(ids)
    }

    /// The final path of an uncompressed chunk.
    pub fn path(&self, id: &ChunkId) -> PathBuf {
        let mut path = self.folder(id);
        path.push(id.to_string());
        path
    }

    /// The final path of a compressed chunk.
    pub fn compressed_path(&self, id: &ChunkId) -> PathBuf {
        let mut path = self.folder(id);
        path.push(format!("{id}{COMPRESSED_SUFFIX}"));
        path
    }

    /// Where a chunk stored as `chunk` goes.
    fn final_path(&self, id: &ChunkId, compressed: bool) -> PathBuf {
        if compressed {
            self.compressed_path(id)
        } else {
            self.path(id)
        }
    }

    /// One level of 256 folders: benchmarks showed two levels (65,536 folders)
    /// several times slower for small chunks (D-013).
    fn folder(&self, id: &ChunkId) -> PathBuf {
        self.chunks.join(format!("{:02x}", id.as_bytes()[0]))
    }

    /// Creates the chunk's folder if needed. The new folder entry is made
    /// durable by the commit's flush of `chunks/` (filesystem mode) or here.
    fn ensure_folder(&self, id: &ChunkId) -> io::Result<PathBuf> {
        let folder = self.folder(id);
        if !folder.try_exists()? {
            fs::create_dir_all(&folder)?;
            sync_dir(&self.chunks)?;
        }
        Ok(folder)
    }

    /// Writes a temp file and closes it (so a large upload doesn't hold one
    /// descriptor per chunk); in per-file mode it is fsynced first.
    fn write_temp(&self, id: &ChunkId, data: &[u8]) -> io::Result<PathBuf> {
        use std::io::Write;

        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = self.tmp.join(format!("{id}.{}.{counter}", process::id()));
        let mut file = File::create_new(&path)?;
        let written = file.write_all(data).and_then(|()| {
            if self.sync == SyncMode::PerFile {
                file.sync_data()
            } else {
                Ok(())
            }
        });
        if let Err(error) = written {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        Ok(path)
    }

    fn sync_filesystem(&self) -> io::Result<()> {
        let directory = File::open(&self.chunks)?;
        rustix::fs::syncfs(&directory)?;
        Ok(())
    }
}

/// Chunks being written together; see [`ChunkStore`] for the durability rules.
/// Dropping a batch without committing deletes its temp files.
#[must_use = "chunks are not stored until the batch is committed"]
pub struct ChunkBatch<'store> {
    store: &'store ChunkStore,
    /// Chunks written to the temp folder: id, temp path, whether compressed.
    pending: Vec<(ChunkId, PathBuf, bool)>,
    seen: HashSet<ChunkId>,
    /// Folders of chunks found already present (per-file mode): another
    /// writer's rename into them may not be durable yet.
    present_folders: BTreeSet<PathBuf>,
}

impl ChunkBatch<'_> {
    /// Writes `chunk` to the temp folder unless it is already stored or
    /// already in this batch. `id` must be the BLAKE3 of the chunk's data: a
    /// caller holding an id from a client verifies it first.
    pub fn add(&mut self, id: &ChunkId, chunk: &EncodedChunk) -> io::Result<WriteOutcome> {
        debug_assert_eq!(
            Some(*id),
            chunk.decode().ok().map(|data| ChunkId::for_data(&data)),
            "chunk id does not match its data"
        );
        if self.seen.contains(id) {
            return Ok(WriteOutcome::AlreadyPresent);
        }
        if self.store.contains(id)? {
            if self.store.sync == SyncMode::PerFile {
                self.present_folders.insert(self.store.folder(id));
            }
            return Ok(WriteOutcome::AlreadyPresent);
        }
        let temp = self.store.write_temp(id, &chunk.bytes)?;
        self.seen.insert(*id);
        self.pending.push((*id, temp, chunk.compressed));
        Ok(WriteOutcome::Written)
    }

    /// Number of chunks this batch will write.
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Whether the batch writes nothing (every chunk was already stored).
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Makes every chunk added to this batch durable and visible.
    ///
    /// Even an empty batch flushes: a chunk found already present may have been
    /// renamed by a concurrent batch whose final flush hasn't run yet. If it
    /// fails, the temp files not yet renamed are deleted as on drop.
    pub fn commit(mut self) -> io::Result<()> {
        let store = self.store;
        // `pending` stays in `self` until every rename is done, so a failure
        // part way leaves the rest for `Drop` to delete.
        let pending = &self.pending;
        match store.sync {
            SyncMode::Filesystem => {
                if !pending.is_empty() {
                    store.sync_filesystem()?;
                }
                for (id, temp, compressed) in pending {
                    store.ensure_folder(id)?;
                    fs::rename(temp, store.final_path(id, *compressed))?;
                }
                self.pending.clear();
                store.sync_filesystem()
            }
            SyncMode::PerFile => {
                // Temp files were fsynced as they were written.
                let mut folders = std::mem::take(&mut self.present_folders);
                for (id, temp, compressed) in pending {
                    folders.insert(store.ensure_folder(id)?);
                    fs::rename(temp, store.final_path(id, *compressed))?;
                }
                self.pending.clear();
                for folder in &folders {
                    sync_dir(folder)?;
                }
                Ok(())
            }
        }
    }
}

impl Drop for ChunkBatch<'_> {
    fn drop(&mut self) {
        for (_, temp, _) in &self.pending {
            // Best effort: leftovers are also removed when the store reopens.
            let _ = fs::remove_file(temp);
        }
    }
}

fn sync_dir(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("larder-store-{name}-{}", process::id()));
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn store(root: &TempRoot, sync: SyncMode) -> ChunkStore {
        ChunkStore::open(&root.0, StoreOptions { sync }).unwrap()
    }

    #[test]
    fn write_then_read_back() {
        let root = TempRoot::new("roundtrip");
        for sync in [SyncMode::Filesystem, SyncMode::PerFile] {
            let store = store(&root, sync);
            let data = b"some chunk bytes";
            let id = ChunkId::for_data(data);
            assert!(!store.contains(&id).unwrap(), "fresh store must be empty");
            assert_eq!(store.write(&id, data).unwrap(), WriteOutcome::Written);
            assert_eq!(
                store.write(&id, data).unwrap(),
                WriteOutcome::AlreadyPresent
            );
            assert!(store.contains(&id).unwrap(), "written chunk must exist");
            assert_eq!(store.read(&id).unwrap(), data);
            assert_eq!(store.read_range(&id, 5, 5).unwrap(), b"chunk");
            assert!(
                store.read_range(&id, 10, 100).is_err(),
                "range past the end must fail"
            );
            assert!(store.remove(&id).unwrap(), "first removal finds it");
            assert!(!store.remove(&id).unwrap(), "second removal finds nothing");
        }
    }

    #[test]
    fn the_largest_chunk_reads_back_compressed() {
        let root = TempRoot::new("largest");
        let store = store(&root, SyncMode::default());
        let largest = vec![7; usize::try_from(MAX_CHUNK_SIZE).unwrap()];
        let id = ChunkId::for_data(&largest);
        store.write(&id, &largest).unwrap();
        assert_eq!(store.read(&id).unwrap(), largest);
        assert_eq!(
            store.read_range(&id, MAX_CHUNK_SIZE - 3, 3).unwrap(),
            [7; 3]
        );
    }

    #[test]
    fn chunk_path_is_one_folder_level() {
        let root = TempRoot::new("layout");
        let id = ChunkId::for_data(b"x");
        let hex = id.to_string();
        let path = store(&root, SyncMode::default()).path(&id);
        assert!(
            path.ends_with(format!("chunks/{}/{hex}", &hex[..2])),
            "{path:?}"
        );
    }

    #[test]
    fn batch_commit_and_listing() {
        let root = TempRoot::new("batch");
        for sync in [SyncMode::Filesystem, SyncMode::PerFile] {
            let store = store(&root, sync);
            for id in store.ids().unwrap() {
                store.remove(&id).unwrap();
            }
            let payloads: Vec<Vec<u8>> = (0..50_u32).map(|n| n.to_le_bytes().repeat(10)).collect();
            let ids: Vec<ChunkId> = payloads
                .iter()
                .map(|data| ChunkId::for_data(data))
                .collect();
            store.write(&ids[0], &payloads[0]).unwrap();

            let mut batch = store.batch();
            for (id, data) in ids.iter().zip(&payloads) {
                let outcome = batch.add(id, &EncodedChunk::encode(data.clone())).unwrap();
                let expected = if *id == ids[0] {
                    WriteOutcome::AlreadyPresent
                } else {
                    WriteOutcome::Written
                };
                assert_eq!(outcome, expected, "{sync:?}: first add of {id}");
            }
            assert_eq!(
                batch
                    .add(&ids[1], &EncodedChunk::encode(payloads[1].clone()))
                    .unwrap(),
                WriteOutcome::AlreadyPresent,
                "{sync:?}: a repeat inside a batch is written once"
            );
            assert_eq!(batch.len(), 49, "{sync:?}: pending count");
            assert!(
                !store.contains(&ids[1]).unwrap(),
                "{sync:?}: invisible before commit"
            );
            batch.commit().unwrap();

            let mut listed = store.ids().unwrap();
            listed.sort();
            let mut expected = ids.clone();
            expected.sort();
            assert_eq!(listed, expected, "{sync:?}: listing must match");
            for (id, data) in ids.iter().zip(&payloads) {
                assert_eq!(
                    store.read(id).unwrap(),
                    *data,
                    "{sync:?}: content must match"
                );
            }
            assert_eq!(
                fs::read_dir(&store.tmp).unwrap().count(),
                0,
                "{sync:?}: temp folder empty"
            );
        }
    }

    /// Text-like bytes that compress well.
    fn text(length: usize) -> Vec<u8> {
        (0_u32..)
            .flat_map(|n| format!("line {n}: the quick brown fox\n").into_bytes())
            .take(length)
            .collect()
    }

    /// Noise that does not compress.
    fn noise(length: usize) -> Vec<u8> {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()[0]
            })
            .collect()
    }

    #[test]
    fn compressible_chunks_are_stored_compressed() {
        let root = TempRoot::new("compressed");
        let store = store(&root, SyncMode::default());
        let text = text(3 << 20);
        let noise = noise(1 << 20);
        let small = text[..4096].to_vec();
        let encoded = EncodedChunk::encode(text.clone());
        assert!(encoded.is_compressed());
        assert!(
            encoded.stored_len() < text.len() / 4,
            "{}",
            encoded.stored_len()
        );
        assert!(!EncodedChunk::encode(noise.clone()).is_compressed());
        assert!(
            !EncodedChunk::encode(small.clone()).is_compressed(),
            "a block or less is never worth it"
        );

        for data in [&text, &noise, &small] {
            let id = ChunkId::for_data(data);
            assert_eq!(store.write(&id, data).unwrap(), WriteOutcome::Written);
            assert_eq!(
                store.write(&id, data).unwrap(),
                WriteOutcome::AlreadyPresent
            );
            assert!(store.contains(&id).unwrap());
            assert_eq!(&store.read(&id).unwrap(), data);
            let end = data.len() - 10;
            assert_eq!(store.read_range(&id, 0, 10).unwrap(), data[..10]);
            assert_eq!(store.read_range(&id, 1000, 3000).unwrap(), data[1000..4000]);
            assert_eq!(store.read_range(&id, end as u64, 10).unwrap(), data[end..]);
            assert!(
                store.read_range(&id, end as u64, 11).is_err(),
                "past the end"
            );
        }
        let text_id = ChunkId::for_data(&text);
        assert!(store.compressed_path(&text_id).exists());
        assert!(!store.path(&text_id).exists());
        assert!(store.path(&ChunkId::for_data(&noise)).exists());

        let mut listed = store.ids().unwrap();
        listed.sort();
        let mut expected: Vec<ChunkId> = [&text, &noise, &small]
            .iter()
            .map(|data| ChunkId::for_data(data))
            .collect();
        expected.sort();
        assert_eq!(listed, expected, "compressed chunks are listed by id");
        assert!(store.remove(&text_id).unwrap());
        assert!(!store.contains(&text_id).unwrap());
        assert!(!store.remove(&text_id).unwrap());
    }

    #[test]
    fn a_raw_chunk_that_looks_like_zstd_stays_raw() {
        // An uploaded .zst file: incompressible, starts with the zstd magic.
        let root = TempRoot::new("zstd-lookalike");
        let store = store(&root, SyncMode::default());
        let data = zstd::bulk::compress(&noise(100_000), 3).unwrap();
        let id = ChunkId::for_data(&data);
        store.write(&id, &data).unwrap();
        assert!(store.path(&id).exists(), "stored as it is");
        assert_eq!(store.read(&id).unwrap(), data, "and read as it is");
    }

    #[test]
    fn dropped_batch_leaves_nothing_behind() {
        let root = TempRoot::new("dropped");
        let store = store(&root, SyncMode::default());
        let mut batch = store.batch();
        batch
            .add(
                &ChunkId::for_data(b"abandoned"),
                &EncodedChunk::encode(b"abandoned".to_vec()),
            )
            .unwrap();
        drop(batch);
        assert!(store.ids().unwrap().is_empty(), "nothing committed");
        assert_eq!(
            fs::read_dir(&store.tmp).unwrap().count(),
            0,
            "temp file removed"
        );
    }

    #[test]
    fn failed_commit_leaves_no_temp_files() {
        let root = TempRoot::new("failed-commit");
        for sync in [SyncMode::Filesystem, SyncMode::PerFile] {
            let store = store(&root, sync);
            let mut batch = store.batch();
            for data in [&b"first, whose rename fails"[..], b"second, never renamed"] {
                batch
                    .add(
                        &ChunkId::for_data(data),
                        &EncodedChunk::encode(data.to_vec()),
                    )
                    .unwrap();
            }
            // The first temp file vanishing makes its rename, and the commit, fail.
            fs::remove_file(&batch.pending[0].1).unwrap();
            assert!(batch.commit().is_err(), "{sync:?}: the rename must fail");
            assert_eq!(
                fs::read_dir(&store.tmp).unwrap().count(),
                0,
                "{sync:?}: the second temp file is removed after the failed commit"
            );
        }
    }

    #[test]
    fn open_removes_leftover_temp_files() {
        let root = TempRoot::new("leftover");
        let store = store(&root, SyncMode::default());
        let leftover = store.tmp.join("crashed-writer");
        fs::write(&leftover, b"partial").unwrap();
        drop(store);
        let _reopened = self::store(&root, SyncMode::default());
        assert!(
            !leftover.exists(),
            "temp files from a crash must be cleaned up"
        );
    }
}
