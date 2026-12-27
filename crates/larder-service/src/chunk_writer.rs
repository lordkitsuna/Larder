//! Durable chunk writes with group commit: one thread owns the store's write
//! side and commits everything queued while the previous batch was flushing in
//! one batch (D-013, D-017).

use std::fmt;
use std::io;
use std::sync::Arc;

use larder_chunk::ChunkId;
use larder_store::ChunkStore;
use larder_store::EncodedChunk;
use larder_store::WriteOutcome;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

/// Chunks waiting for the writer; senders wait when it is full, which bounds
/// the memory uploads can hold (16 × at most `max_chunk_size()`).
const QUEUE_LENGTH: usize = 16;

struct Job {
    id: ChunkId,
    chunk: EncodedChunk,
    done: oneshot::Sender<io::Result<Stored>>,
}

/// What [`ChunkWriter::write`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    /// Wrote the chunk file, taking this many bytes.
    Written { stored_size: usize },
    /// The store already had the chunk.
    AlreadyPresent,
}

/// Handle to the writer thread. Cheap to clone; the thread ends when the last
/// handle is dropped.
#[derive(Clone)]
pub struct ChunkWriter {
    queue: mpsc::Sender<Job>,
    store: Arc<ChunkStore>,
}

impl fmt::Debug for ChunkWriter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ChunkWriter")
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl ChunkWriter {
    /// Starts the writer thread for `store`.
    ///
    /// # Panics
    /// If the operating system cannot start a thread.
    pub fn start(store: ChunkStore) -> Self {
        let store = Arc::new(store);
        let (queue, receiver) = mpsc::channel(QUEUE_LENGTH);
        let writer_store = Arc::clone(&store);
        std::thread::Builder::new()
            .name("larder-chunk-writer".to_owned())
            .spawn(move || run(&writer_store, receiver))
            .expect("the chunk writer thread must start");
        Self { queue, store }
    }

    /// The store, for reading.
    pub fn store(&self) -> &Arc<ChunkStore> {
        &self.store
    }

    /// Stores a chunk and waits until it is durable. `id` must be the BLAKE3
    /// of `data` (verify ids received from clients first). The chunk is
    /// compressed (if that pays) on a blocking thread of the caller's, so
    /// the writer thread only writes (D-026).
    pub async fn write(&self, id: ChunkId, data: Vec<u8>) -> io::Result<Stored> {
        let chunk = tokio::task::spawn_blocking(move || EncodedChunk::encode(data))
            .await
            .map_err(io::Error::other)?;
        let (done, result) = oneshot::channel();
        self.queue
            .send(Job { id, chunk, done })
            .await
            .map_err(|_| io::Error::other("the chunk writer has stopped"))?;
        result
            .await
            .map_err(|_| io::Error::other("the chunk writer has stopped"))?
    }
}

/// The writer thread: take one job, plus every job already waiting, write them
/// all to the temp folder, then commit once.
fn run(store: &ChunkStore, mut receiver: mpsc::Receiver<Job>) {
    while let Some(first) = receiver.blocking_recv() {
        let mut jobs = vec![first];
        while let Ok(job) = receiver.try_recv() {
            jobs.push(job);
        }
        let mut batch = store.batch();
        let mut results = Vec::with_capacity(jobs.len());
        for job in &jobs {
            results.push(batch.add(&job.id, &job.chunk).map(|outcome| match outcome {
                WriteOutcome::Written => Stored::Written {
                    stored_size: job.chunk.stored_len(),
                },
                WriteOutcome::AlreadyPresent => Stored::AlreadyPresent,
            }));
        }
        let committed = batch.commit();
        for (job, result) in jobs.into_iter().zip(results) {
            let outcome = match (&committed, result) {
                (Ok(()), result) => result,
                (Err(error), _) => Err(io::Error::new(error.kind(), error.to_string())),
            };
            // The waiting request may have gone away; that is fine.
            let _ = job.done.send(outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use larder_store::StoreOptions;

    use super::*;

    #[tokio::test]
    async fn concurrent_writes_all_become_durable() {
        let root = std::env::temp_dir().join(format!("larder-writer-test-{}", std::process::id()));
        let writer = ChunkWriter::start(ChunkStore::open(&root, StoreOptions::default()).unwrap());
        let chunks: Vec<Vec<u8>> = (0..40_u8).map(|n| vec![n; 1000 + usize::from(n)]).collect();
        let writes = chunks.iter().map(|data| {
            let writer = writer.clone();
            let data = data.clone();
            async move { writer.write(ChunkId::for_data(&data), data).await }
        });
        for result in futures::future::join_all(writes).await {
            result.unwrap();
        }
        for data in &chunks {
            assert_eq!(
                &writer.store().read(&ChunkId::for_data(data)).unwrap(),
                data
            );
        }
        // A compressible chunk is stored compressed; tiny ones are not.
        let text = b"the writer compresses what pays\n".repeat(10_000);
        let id = ChunkId::for_data(&text);
        let stored = writer.write(id, text.clone()).await.unwrap();
        assert!(
            matches!(stored, Stored::Written { stored_size } if stored_size < text.len() / 10),
            "{stored:?}"
        );
        assert_eq!(
            writer.write(id, text.clone()).await.unwrap(),
            Stored::AlreadyPresent
        );
        assert!(writer.store().compressed_path(&id).exists(), "compressed");
        assert_eq!(writer.store().read(&id).unwrap(), text, "reads back");
        assert!(
            writer.store().path(&ChunkId::for_data(&chunks[0])).exists(),
            "tiny chunks stay as they are"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
