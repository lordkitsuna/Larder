//! The on-disk chunk store: content-addressed chunk files, written durably in
//! batches (D-005, D-013), read whole or by range, listed and removed for
//! garbage collection.

mod chunk_store;

pub use chunk_store::ChunkBatch;
pub use chunk_store::ChunkStore;
pub use chunk_store::EncodedChunk;
pub use chunk_store::MAX_CHUNK_SIZE;
pub use chunk_store::StoreOptions;
pub use chunk_store::SyncMode;
pub use chunk_store::WriteOutcome;
