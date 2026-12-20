//! Chunk files under `<root>/chunks`, named by their BLAKE3 id.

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
        self.path(id).try_exists()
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

    /// Stores one chunk durably: a batch of one.
    pub fn write(&self, id: &ChunkId, data: &[u8]) -> io::Result<WriteOutcome> {
        let mut batch = self.batch();
        let outcome = batch.add(id, data)?;
        batch.commit()?;
        Ok(outcome)
    }

    /// The whole chunk.
    pub fn read(&self, id: &ChunkId) -> io::Result<Vec<u8>> {
        fs::read(self.path(id))
    }

    /// `length` bytes starting at `offset`; fails if the chunk is shorter.
    pub fn read_range(&self, id: &ChunkId, offset: u64, length: usize) -> io::Result<Vec<u8>> {
        use std::io::Read;
        use std::io::Seek;

        let mut file = File::open(self.path(id))?;
        file.seek(SeekFrom::Start(offset))?;
        let mut data = vec![0; length];
        file.read_exact(&mut data)?;
        Ok(data)
    }

    /// The chunk file opened for reading, for streaming it out.
    pub fn open_chunk(&self, id: &ChunkId) -> io::Result<File> {
        File::open(self.path(id))
    }

    /// Deletes a chunk; `false` if it wasn't there. Only the GC sweep calls this.
    pub fn remove(&self, id: &ChunkId) -> io::Result<bool> {
        match fs::remove_file(self.path(id)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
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
                } else if let Some(id) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse().ok())
                {
                    ids.push(id);
                }
            }
        }
        Ok(ids)
    }

    /// The final path of a chunk.
    pub fn path(&self, id: &ChunkId) -> PathBuf {
        let mut path = self.folder(id);
        path.push(id.to_string());
        path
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
    /// Chunks written to the temp folder, with their temp paths.
    pending: Vec<(ChunkId, PathBuf)>,
    seen: HashSet<ChunkId>,
    /// Folders of chunks found already present (per-file mode): another
    /// writer's rename into them may not be durable yet.
    present_folders: BTreeSet<PathBuf>,
}

impl ChunkBatch<'_> {
    /// Writes `data` to the temp folder unless the chunk is already stored or
    /// already in this batch. `id` must be the BLAKE3 of `data`: a caller
    /// holding an id from a client verifies it first.
    pub fn add(&mut self, id: &ChunkId, data: &[u8]) -> io::Result<WriteOutcome> {
        debug_assert_eq!(
            *id,
            ChunkId::for_data(data),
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
        let temp = self.store.write_temp(id, data)?;
        self.seen.insert(*id);
        self.pending.push((*id, temp));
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
    /// renamed by a concurrent batch whose final flush hasn't run yet.
    pub fn commit(mut self) -> io::Result<()> {
        let store = self.store;
        let pending = std::mem::take(&mut self.pending);
        match store.sync {
            SyncMode::Filesystem => {
                if !pending.is_empty() {
                    store.sync_filesystem()?;
                }
                for (id, temp) in &pending {
                    store.ensure_folder(id)?;
                    fs::rename(temp, store.path(id))?;
                }
                store.sync_filesystem()
            }
            SyncMode::PerFile => {
                // Temp files were fsynced as they were written.
                let mut folders = std::mem::take(&mut self.present_folders);
                for (id, temp) in &pending {
                    folders.insert(store.ensure_folder(id)?);
                    fs::rename(temp, store.path(id))?;
                }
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
        for (_, temp) in &self.pending {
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
                let outcome = batch.add(id, data).unwrap();
                let expected = if *id == ids[0] {
                    WriteOutcome::AlreadyPresent
                } else {
                    WriteOutcome::Written
                };
                assert_eq!(outcome, expected, "{sync:?}: first add of {id}");
            }
            assert_eq!(
                batch.add(&ids[1], &payloads[1]).unwrap(),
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

    #[test]
    fn dropped_batch_leaves_nothing_behind() {
        let root = TempRoot::new("dropped");
        let store = store(&root, SyncMode::default());
        let mut batch = store.batch();
        batch
            .add(&ChunkId::for_data(b"abandoned"), b"abandoned")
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
