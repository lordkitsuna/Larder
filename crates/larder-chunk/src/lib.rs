//! Content-defined chunking (FastCDC) and BLAKE3 chunk ids, shared by the server
//! and the browser (`wasm32-unknown-unknown`). Chunk encryption joins in phase 10.

mod chunk_id;
mod chunk_params;
mod chunker;

pub use chunk_id::ChunkId;
pub use chunk_id::ParseChunkIdError;
pub use chunk_params::ChunkParams;
pub use chunk_params::InvalidChunkParams;
pub use chunker::ChunkRef;
pub use chunker::Chunker;
