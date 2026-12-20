//! Chunk compression benchmark (PLAN.md step 6.4, D-026).
//!
//! `cargo run --release -p larder-store --example compress_bench -- <empty dir> [sample files…]`
//!
//! Chunks text (the sample files concatenated, or generated text without
//! them) and noise into 4 MiB average chunks, then for each: encodes them on
//! one core, writes them in one batch, reads them back whole and in 4 MiB
//! ranges (warm cache, so this times the CPU side), and reports the space
//! they take, compressed and not.

use std::path::Path;
use std::time::Duration;
use std::time::Instant;

use larder_chunk::ChunkId;
use larder_chunk::ChunkParams;
use larder_chunk::Chunker;
use larder_store::ChunkStore;
use larder_store::EncodedChunk;
use larder_store::StoreOptions;

const SIZE: usize = 256 << 20;

fn rate(bytes: usize, elapsed: Duration) -> String {
    format!(
        "{:7.0} MiB/s",
        bytes as f64 / elapsed.as_secs_f64() / f64::from(1 << 20)
    )
}

fn chunks(data: &[u8]) -> Vec<(ChunkId, Vec<u8>)> {
    let mut chunks = Vec::new();
    let mut chunker = Chunker::new(ChunkParams::default());
    let mut collect = |chunk: larder_chunk::ChunkRef<'_>| {
        chunks.push((chunk.id, chunk.data.to_vec()));
        Ok::<(), std::convert::Infallible>(())
    };
    chunker.push(data, &mut collect).expect("chunking works");
    chunker.finish(&mut collect).expect("chunking works");
    chunks
}

fn run(root: &Path, label: &str, data: &[u8]) {
    let chunks = chunks(data);
    println!(
        "== {label}: {} MiB in {} chunks",
        data.len() >> 20,
        chunks.len()
    );
    for compress in [false, true] {
        let store_root = root.join(if compress { "compressed" } else { "raw" });
        let store = ChunkStore::open(&store_root, StoreOptions::default()).expect("store opens");
        let start = Instant::now();
        let encoded: Vec<EncodedChunk> = chunks
            .iter()
            .map(|(_, data)| {
                if compress {
                    EncodedChunk::encode(data.clone())
                } else {
                    EncodedChunk::raw(data.clone())
                }
            })
            .collect();
        let encode = start.elapsed();
        let stored: usize = encoded.iter().map(EncodedChunk::stored_len).sum();
        let start = Instant::now();
        let mut batch = store.batch();
        for ((id, _), chunk) in chunks.iter().zip(&encoded) {
            batch.add(id, chunk).expect("write");
        }
        batch.commit().expect("commit");
        let write = start.elapsed();
        let start = Instant::now();
        for (id, data) in &chunks {
            assert_eq!(
                store.read(id).expect("read").len(),
                data.len(),
                "whole chunk"
            );
        }
        let read = start.elapsed();
        let start = Instant::now();
        for (id, data) in &chunks {
            let mut offset = 0;
            while offset < data.len() {
                let length = (data.len() - offset).min(4 << 20);
                let piece = store
                    .read_range(id, offset as u64, length)
                    .expect("read range");
                assert_eq!(piece[..], data[offset..offset + length], "range");
                offset += length;
            }
        }
        let ranges = start.elapsed();
        println!(
            "  {:10} encode {}  write {}  read {}  ranges {}  stored {:5.1} %",
            if compress { "compressed" } else { "raw" },
            rate(data.len(), encode),
            rate(data.len(), write),
            rate(data.len(), read),
            rate(data.len(), ranges),
            stored as f64 * 100.0 / data.len() as f64,
        );
        drop(store);
        std::fs::remove_dir_all(&store_root).expect("cleanup");
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = std::path::PathBuf::from(
        args.next()
            .expect("usage: compress_bench <empty dir> [files…]"),
    );
    std::fs::create_dir_all(&root).expect("the folder can be made");
    let mut text = Vec::new();
    for path in args {
        if text.len() >= SIZE {
            break;
        }
        text.extend(std::fs::read(path).unwrap_or_default());
    }
    if text.is_empty() {
        text = (0_u64..)
            .flat_map(|n| {
                format!("{n} {}\n", n.wrapping_mul(0x9e37_79b9).rotate_left(7)).into_bytes()
            })
            .take(SIZE)
            .collect();
    }
    text.truncate(SIZE);
    run(&root, "text", &text);
    let mut noise = vec![0_u8; SIZE];
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    for byte in &mut noise {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state.to_le_bytes()[0];
    }
    run(&root, "noise", &noise);
}
