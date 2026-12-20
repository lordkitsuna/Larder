//! Chunking and hashing for the upload worker (`public/upload-worker.js` in
//! larder-app): the same chunks and ids as the server's `larder-chunk`, so a
//! browser upload deduplicates against everything already stored (D-004).

use larder_chunk::ChunkParams;
use larder_chunk::Chunker;
use wasm_bindgen::prelude::wasm_bindgen;

/// Splits one file into chunks as its bytes are pushed in order. After each
/// `push` or `finish`, `take_ids` and `take_lengths` drain the chunks found.
#[wasm_bindgen]
pub struct UploadChunker {
    chunker: Option<Chunker>,
    ids: Vec<String>,
    lengths: Vec<u32>,
}

#[wasm_bindgen]
impl UploadChunker {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            chunker: Some(Chunker::new(ChunkParams::default())),
            ids: Vec::new(),
            lengths: Vec::new(),
        }
    }

    /// Feeds the next bytes of the file; returns how many chunks are ready.
    pub fn push(&mut self, data: &[u8]) -> usize {
        if let Some(chunker) = &mut self.chunker {
            let (ids, lengths) = (&mut self.ids, &mut self.lengths);
            let Ok(()) = chunker.push(data, |chunk| {
                record(ids, lengths, chunk.id.to_string(), chunk.data.len());
                Ok::<(), std::convert::Infallible>(())
            });
        }
        self.ids.len()
    }

    /// Ends the file; returns how many chunks are ready. Further pushes are
    /// ignored.
    pub fn finish(&mut self) -> usize {
        if let Some(chunker) = self.chunker.take() {
            let (ids, lengths) = (&mut self.ids, &mut self.lengths);
            let Ok(()) = chunker.finish(|chunk| {
                record(ids, lengths, chunk.id.to_string(), chunk.data.len());
                Ok::<(), std::convert::Infallible>(())
            });
        }
        self.ids.len()
    }

    /// The ids (64 hex digits) of the chunks found since the last call.
    pub fn take_ids(&mut self) -> Vec<String> {
        std::mem::take(&mut self.ids)
    }

    /// The lengths of the chunks found since the last call, in the same order.
    pub fn take_lengths(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.lengths)
    }
}

impl Default for UploadChunker {
    fn default() -> Self {
        Self::new()
    }
}

fn record(ids: &mut Vec<String>, lengths: &mut Vec<u32>, id: String, length: usize) {
    ids.push(id);
    // Chunks are at most 16 MiB (ChunkParams).
    lengths.push(u32::try_from(length).unwrap_or(u32::MAX));
}
