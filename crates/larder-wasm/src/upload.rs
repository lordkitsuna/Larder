//! Chunking and hashing for the upload worker (`public/upload-worker.js` in
//! larder-app): the same chunks and ids as the server's `larder-chunk`, so a
//! browser upload deduplicates against everything already stored (D-004).

use std::collections::VecDeque;

use larder_chunk::ChunkId;
use larder_chunk::ChunkParams;
use larder_chunk::Chunker;
use larder_crypto::LibraryKeys;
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

/// [`UploadChunker`] for encrypted libraries (D-041): the same chunks of the
/// plaintext, each sealed with the library key; ids are the BLAKE3 of the
/// sealed bytes (what the server stores and checks), and `take_sealed`
/// hands out those bytes in order.
#[wasm_bindgen]
pub struct SealingChunker {
    chunker: Option<Chunker>,
    keys: LibraryKeys,
    ids: Vec<String>,
    /// Plaintext lengths, for progress.
    lengths: Vec<u32>,
    sealed: VecDeque<Vec<u8>>,
}

#[wasm_bindgen]
impl SealingChunker {
    /// A chunker sealing with the 32-byte library key `key`.
    #[wasm_bindgen(constructor)]
    pub fn new(key: &[u8]) -> Result<SealingChunker, wasm_bindgen::JsError> {
        let key = <[u8; larder_crypto::KEY_LEN]>::try_from(key)
            .map_err(|_| wasm_bindgen::JsError::new("a library key is 32 bytes"))?;
        Ok(Self {
            chunker: Some(Chunker::new(ChunkParams::default())),
            keys: LibraryKeys::new(&larder_crypto::Key::from_bytes(key)),
            ids: Vec::new(),
            lengths: Vec::new(),
            sealed: VecDeque::new(),
        })
    }

    /// Feeds the next bytes of the file; returns how many chunks are ready.
    pub fn push(&mut self, data: &[u8]) -> usize {
        if let Some(chunker) = &mut self.chunker {
            let (keys, ids, lengths, sealed) = (
                &self.keys,
                &mut self.ids,
                &mut self.lengths,
                &mut self.sealed,
            );
            let Ok(()) = chunker.push(data, |chunk| {
                seal(keys, ids, lengths, sealed, chunk.data);
                Ok::<(), std::convert::Infallible>(())
            });
        }
        self.ids.len()
    }

    /// Ends the file; returns how many chunks are ready.
    pub fn finish(&mut self) -> usize {
        if let Some(chunker) = self.chunker.take() {
            let (keys, ids, lengths, sealed) = (
                &self.keys,
                &mut self.ids,
                &mut self.lengths,
                &mut self.sealed,
            );
            let Ok(()) = chunker.finish(|chunk| {
                seal(keys, ids, lengths, sealed, chunk.data);
                Ok::<(), std::convert::Infallible>(())
            });
        }
        self.ids.len()
    }

    /// The ids of the sealed chunks found since the last call.
    pub fn take_ids(&mut self) -> Vec<String> {
        std::mem::take(&mut self.ids)
    }

    /// The plaintext lengths of those chunks, in the same order.
    pub fn take_lengths(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.lengths)
    }

    /// The next sealed chunk, in the order of the ids.
    pub fn take_sealed(&mut self) -> Option<Vec<u8>> {
        self.sealed.pop_front()
    }
}

fn seal(
    keys: &LibraryKeys,
    ids: &mut Vec<String>,
    lengths: &mut Vec<u32>,
    sealed: &mut VecDeque<Vec<u8>>,
    plaintext: &[u8],
) {
    let bytes = keys.seal_chunk(plaintext);
    record(
        ids,
        lengths,
        ChunkId::for_data(&bytes).to_string(),
        plaintext.len(),
    );
    sealed.push_back(bytes);
}
