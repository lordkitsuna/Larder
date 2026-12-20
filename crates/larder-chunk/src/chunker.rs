//! Incremental content-defined chunking: feed bytes in pieces of any size, get
//! back the same chunks as chunking the whole input at once.

use fastcdc::v2020::Normalization;

use crate::chunk_id::ChunkId;
use crate::chunk_params::ChunkParams;

/// One chunk, borrowed from the chunker's buffer for the duration of a callback.
#[derive(Debug, Clone, Copy)]
pub struct ChunkRef<'buffer> {
    /// Position of the chunk's first byte in the whole input.
    pub offset: u64,
    /// The chunk's bytes.
    pub data: &'buffer [u8],
    /// BLAKE3 of `data`.
    pub id: ChunkId,
}

/// Splits a stream into content-defined chunks (FastCDC 2020, normalization
/// level 1) and hashes each one.
///
/// A boundary is only decided once `max_size` bytes past the previous one are
/// buffered (or the input has ended), so feeding the same bytes in differently
/// sized pieces always yields the same chunks. Memory use is about
/// `2 * max_size` plus the largest piece pushed.
#[derive(Debug)]
pub struct Chunker {
    params: ChunkParams,
    masks: Masks,
    buffer: Vec<u8>,
    /// Index in `buffer` of the first byte not yet emitted.
    start: usize,
    /// Offset in the whole input of `buffer[start]`.
    offset: u64,
}

#[derive(Debug, Clone, Copy)]
struct Masks {
    small: u64,
    large: u64,
}

impl Chunker {
    /// A chunker for a new input.
    pub fn new(params: ChunkParams) -> Self {
        let (small, large) =
            fastcdc::v2020::select_masks(params.avg_size() as usize, Normalization::Level1);
        Self {
            params,
            masks: Masks { small, large },
            buffer: Vec::with_capacity(2 * params.max_size() as usize),
            start: 0,
            offset: 0,
        }
    }

    /// Appends `data` and calls `on_chunk` for every chunk that is now complete,
    /// in order. Stops at the first error `on_chunk` returns.
    pub fn push<E>(
        &mut self,
        data: &[u8],
        mut on_chunk: impl FnMut(ChunkRef<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let max = self.params.max_size() as usize;
        // Drop emitted bytes before growing, so the buffer stays near 2 * max.
        if self.start > 0 && self.buffer.len() + data.len() > self.buffer.capacity() {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        self.buffer.extend_from_slice(data);
        while self.buffer.len() - self.start >= max {
            self.emit_one(max, &mut on_chunk)?;
        }
        Ok(())
    }

    /// Ends the input: calls `on_chunk` for the remaining chunks. An empty input
    /// produces no chunks.
    pub fn finish<E>(
        mut self,
        mut on_chunk: impl FnMut(ChunkRef<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        while self.start < self.buffer.len() {
            let available = self.buffer.len() - self.start;
            self.emit_one(available, &mut on_chunk)?;
        }
        Ok(())
    }

    /// Cuts one chunk from the first `window` unemitted bytes and emits it.
    fn emit_one<E>(
        &mut self,
        window: usize,
        on_chunk: &mut impl FnMut(ChunkRef<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let source = &self.buffer[self.start..self.start + window];
        let (_, length) = fastcdc::v2020::cut(
            source,
            self.params.min_size() as usize,
            self.params.avg_size() as usize,
            self.params.max_size() as usize,
            self.masks.small,
            self.masks.large,
            self.masks.small << 1,
            self.masks.large << 1,
        );
        debug_assert!(
            length > 0 && length <= window,
            "cut returned {length} for a window of {window}"
        );
        let data = &source[..length];
        let chunk = ChunkRef {
            offset: self.offset,
            data,
            id: ChunkId::for_data(data),
        };
        self.start += length;
        self.offset += length as u64;
        on_chunk(chunk)
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    /// Deterministic pseudo-random bytes (xorshift64*).
    fn noise(length: usize, seed: u64) -> Vec<u8> {
        let mut state = seed | 1;
        let mut out = Vec::with_capacity(length + 8);
        while out.len() < length {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            out.extend_from_slice(&state.wrapping_mul(0x2545_f491_4f6c_dd1d).to_le_bytes());
        }
        out.truncate(length);
        out
    }

    fn small_params() -> ChunkParams {
        ChunkParams::try_new(1024, 4096, 16384).unwrap()
    }

    /// (offset, length, id) of every chunk, pushing `data` in pieces of `piece`.
    fn chunks(data: &[u8], piece: usize, params: ChunkParams) -> Vec<(u64, usize, ChunkId)> {
        let mut out = Vec::new();
        let mut record = |chunk: ChunkRef<'_>| {
            out.push((chunk.offset, chunk.data.len(), chunk.id));
            Ok::<(), Infallible>(())
        };
        let mut chunker = Chunker::new(params);
        for part in data.chunks(piece.max(1)) {
            chunker.push(part, &mut record).unwrap();
        }
        chunker.finish(&mut record).unwrap();
        out
    }

    #[test]
    fn matches_fastcdc_over_the_whole_input() {
        let data = noise(1_000_000, 7);
        let params = small_params();
        let expected: Vec<(u64, usize)> = fastcdc::v2020::FastCDC::new(
            &data,
            params.min_size() as usize,
            params.avg_size() as usize,
            params.max_size() as usize,
        )
        .map(|chunk| (chunk.offset as u64, chunk.length))
        .collect();
        let actual: Vec<(u64, usize)> = chunks(&data, 1 << 20, params)
            .into_iter()
            .map(|(offset, length, _)| (offset, length))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn piece_size_does_not_change_chunks() {
        let data = noise(300_000, 11);
        let whole = chunks(&data, data.len(), small_params());
        for piece in [1, 7, 4096, 16384, 16385, 100_000] {
            assert_eq!(
                chunks(&data, piece, small_params()),
                whole,
                "pushing {piece}-byte pieces changed the chunks"
            );
        }
    }

    #[test]
    fn chunks_cover_the_input_and_respect_bounds() {
        let data = noise(500_000, 3);
        let params = small_params();
        let all = chunks(&data, 9999, params);
        let mut expected_offset = 0;
        for (index, (offset, length, id)) in all.iter().enumerate() {
            assert_eq!(*offset, expected_offset, "chunk {index} is not contiguous");
            let end = *offset as usize + length;
            assert_eq!(
                *id,
                ChunkId::for_data(&data[*offset as usize..end]),
                "chunk {index} id"
            );
            assert!(
                *length <= params.max_size() as usize,
                "chunk {index} too large"
            );
            if index + 1 < all.len() {
                assert!(
                    *length >= params.min_size() as usize,
                    "chunk {index} too small"
                );
            }
            expected_offset = end as u64;
        }
        assert_eq!(
            expected_offset,
            data.len() as u64,
            "chunks must cover the input"
        );
    }

    #[test]
    fn empty_input_has_no_chunks_and_tiny_input_one() {
        assert!(
            chunks(&[], 10, small_params()).is_empty(),
            "no data, no chunks"
        );
        let tiny = chunks(b"hello", 10, small_params());
        assert_eq!(tiny, vec![(0, 5, ChunkId::for_data(b"hello"))]);
    }

    #[test]
    fn an_edit_only_changes_nearby_chunks() {
        let original = noise(2_000_000, 5);
        let mut edited = original.clone();
        edited.splice(1_000_000..1_000_000, *b"inserted");
        let before: std::collections::HashSet<ChunkId> = chunks(&original, 65536, small_params())
            .into_iter()
            .map(|c| c.2)
            .collect();
        let after = chunks(&edited, 65536, small_params());
        let new = after.iter().filter(|c| !before.contains(&c.2)).count();
        assert!(
            new <= 3,
            "{new} of {} chunks changed after one insertion",
            after.len()
        );
    }

    #[test]
    fn callback_error_stops_chunking() {
        let data = noise(200_000, 9);
        let mut seen = 0;
        let mut chunker = Chunker::new(small_params());
        let result = chunker.push(&data, |_| {
            seen += 1;
            if seen == 2 { Err("stop") } else { Ok(()) }
        });
        assert_eq!(result, Err("stop"));
        assert_eq!(seen, 2, "no chunk may be emitted after an error");
    }
}
