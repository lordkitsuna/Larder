//! Chunk store benchmark on a real disk (PLAN.md step 1.3).
//!
//! `cargo run --release -p larder-store --example store_bench -- <empty dir> [large GiB]`
//!
//! Writes, reads and deletes several GiB under `<dir>`. Page cache is dropped
//! for the files read back (fadvise DONTNEED), so reads hit the disk.

use std::convert::Infallible;
use std::fs;
use std::fs::File;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use std::time::Instant;

use larder_chunk::ChunkId;
use larder_chunk::ChunkParams;
use larder_chunk::Chunker;
use larder_store::ChunkStore;
use larder_store::EncodedChunk;
use larder_store::StoreOptions;
use larder_store::SyncMode;

const PIECE: usize = 8 << 20;
const SMALL_COUNT: usize = 10_000;
const SMALL_SIZE: usize = 16 << 10;

/// Deterministic pseudo-random bytes (xorshift64*), continuing from `state`.
fn fill_noise(buffer: &mut [u8], state: &mut u64) {
    for word in buffer.chunks_mut(8) {
        *state ^= *state >> 12;
        *state ^= *state << 25;
        *state ^= *state >> 27;
        let bytes = state.wrapping_mul(0x2545_f491_4f6c_dd1d).to_le_bytes();
        word.copy_from_slice(&bytes[..word.len()]);
    }
}

fn rate(bytes: u64, elapsed: Duration) -> String {
    format!(
        "{:7.0} MiB/s",
        bytes as f64 / (1 << 20) as f64 / elapsed.as_secs_f64()
    )
}

fn evict(path: &Path) {
    let file = File::open(path).expect("file to evict exists");
    rustix::fs::fadvise(&file, 0, None, rustix::fs::Advice::DontNeed).expect("fadvise works");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: store_bench <empty dir> [large GiB]");
    let large_gib: u64 = args
        .next()
        .map_or(4, |value| value.parse().expect("GiB is a number"));
    let root = Path::new(&dir);
    assert!(
        !root.exists() || fs::read_dir(root).expect("readable").next().is_none(),
        "{dir} must be empty or absent: the benchmark deletes what it creates"
    );
    fs::create_dir_all(root).expect("benchmark dir can be created");
    let large_bytes = large_gib << 30;
    println!(
        "dir {dir}, large file {large_gib} GiB, {SMALL_COUNT} x {} KiB small files",
        SMALL_SIZE >> 10
    );

    // Disk ceiling: one plain file, written, fsynced, read back.
    let plain = root.join("plain");
    let mut buffer = vec![0_u8; PIECE];
    let mut state = 1_u64;
    let start = Instant::now();
    let mut file = File::create(&plain).expect("plain file");
    let mut written = 0;
    while written < large_bytes {
        fill_noise(&mut buffer, &mut state);
        file.write_all(&buffer).expect("write");
        written += PIECE as u64;
    }
    file.sync_all().expect("fsync");
    drop(file);
    println!(
        "plain file write+fsync         {}",
        rate(large_bytes, start.elapsed())
    );
    evict(&plain);
    let start = Instant::now();
    let mut file = File::open(&plain).expect("plain file");
    while file.read(&mut buffer).expect("read") > 0 {}
    println!(
        "plain file read (cold)         {}",
        rate(large_bytes, start.elapsed())
    );
    fs::remove_file(&plain).expect("cleanup");

    // Noise generation alone, to read the chunked numbers against.
    let start = Instant::now();
    let mut state = 2_u64;
    for _ in 0..(large_bytes / PIECE as u64) {
        fill_noise(&mut buffer, &mut state);
    }
    println!(
        "noise generation only          {}",
        rate(large_bytes, start.elapsed())
    );

    // Large file: every chunk committed on its own, versus one batch per file.
    for (label, sync, one_batch) in [
        ("commit each, filesystem", SyncMode::Filesystem, false),
        ("one batch, filesystem", SyncMode::Filesystem, true),
        ("one batch, per-file", SyncMode::PerFile, true),
    ] {
        let store_root = root.join("large");
        let store = ChunkStore::open(&store_root, StoreOptions { sync }).expect("store opens");
        let mut ids: Vec<ChunkId> = Vec::new();
        let mut state = 3_u64;
        let start = Instant::now();
        let mut chunker = Chunker::new(ChunkParams::default());
        let mut batch = store.batch();
        let mut store_chunk = |chunk: larder_chunk::ChunkRef<'_>| {
            ids.push(chunk.id);
            if one_batch {
                batch
                    .add(&chunk.id, &EncodedChunk::raw(chunk.data.to_vec()))
                    .map(drop)
            } else {
                store.write(&chunk.id, chunk.data).map(drop)
            }
        };
        let mut written = 0;
        while written < large_bytes {
            fill_noise(&mut buffer, &mut state);
            chunker
                .push(&buffer, &mut store_chunk)
                .expect("chunk write");
            written += PIECE as u64;
        }
        chunker.finish(&mut store_chunk).expect("chunk write");
        batch.commit().expect("commit");
        let elapsed = start.elapsed();
        println!(
            "large {label:<24} {}  ({} chunks)",
            rate(large_bytes, elapsed),
            ids.len()
        );
        if one_batch && sync == SyncMode::Filesystem {
            for id in &ids {
                evict(&store.path(id));
            }
            let start = Instant::now();
            let mut read = 0_u64;
            for id in &ids {
                let mut file = store.open_chunk(id).expect("chunk opens");
                loop {
                    let count = file.read(&mut buffer).expect("read");
                    if count == 0 {
                        break;
                    }
                    read += count as u64;
                }
            }
            assert_eq!(read, large_bytes, "read back everything");
            println!(
                "large read chunks (cold)       {}",
                rate(large_bytes, start.elapsed())
            );
        }
        drop(store);
        fs::remove_dir_all(&store_root).expect("cleanup");
    }

    let mut small: Vec<Vec<u8>> = Vec::with_capacity(SMALL_COUNT);
    let mut state = 4_u64;
    for _ in 0..SMALL_COUNT {
        let mut data = vec![0; SMALL_SIZE];
        fill_noise(&mut data, &mut state);
        small.push(data);
    }
    let small_batch: Vec<(ChunkId, &[u8])> = small
        .iter()
        .map(|data| (ChunkId::for_data(data), data.as_slice()))
        .collect();
    let small_bytes = (SMALL_COUNT * SMALL_SIZE) as u64;
    for (label, sync, batch_size) in [
        ("commit each, filesystem", SyncMode::Filesystem, 1),
        ("batches of 1000, per-file", SyncMode::PerFile, 1000),
        ("batches of 1000, filesystem", SyncMode::Filesystem, 1000),
    ] {
        let store_root = root.join("small");
        let store = ChunkStore::open(&store_root, StoreOptions { sync }).expect("store opens");
        let start = Instant::now();
        for group in small_batch.chunks(batch_size) {
            let mut batch = store.batch();
            for (id, data) in group {
                batch
                    .add(id, &EncodedChunk::raw(data.to_vec()))
                    .expect("write");
            }
            batch.commit().expect("commit");
        }
        let elapsed = start.elapsed();
        println!(
            "small {label:<28} {:7.0} files/s {}",
            SMALL_COUNT as f64 / elapsed.as_secs_f64(),
            rate(small_bytes, elapsed)
        );
        drop(store);
        fs::remove_dir_all(&store_root).expect("cleanup");
    }

    // Dedup after edits: how much of a changed 1 GiB file is new data?
    let mut original = vec![0_u8; 1 << 30];
    fill_noise(&mut original, &mut 5_u64);
    for (label, params) in [
        ("1M/4M/16M", ChunkParams::default()),
        (
            "256K/1M/4M",
            ChunkParams::try_new(256 << 10, 1 << 20, 4 << 20).expect("valid"),
        ),
    ] {
        let before: std::collections::HashSet<ChunkId> = chunk_ids(&original, params)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut inserted = original.clone();
        inserted.splice(1 << 29..1 << 29, *b"inserted");
        let mut overwritten = original.clone();
        overwritten[1 << 29..(1 << 29) + (1 << 20)].fill(0x55);
        for (edit, data) in [("insert 8 B", &inserted), ("overwrite 1 MiB", &overwritten)] {
            let new_bytes: usize = chunk_ids(data, params)
                .into_iter()
                .filter(|(id, _)| !before.contains(id))
                .map(|(_, length)| length)
                .sum();
            println!(
                "{label:<10} dedup {edit:<16} new data {:6.2} MiB of 1024 MiB",
                new_bytes as f64 / (1 << 20) as f64
            );
        }
    }
    fs::remove_dir_all(root).expect("cleanup");
}

fn chunk_ids(data: &[u8], params: ChunkParams) -> Vec<(ChunkId, usize)> {
    let mut ids = Vec::new();
    let mut record = |chunk: larder_chunk::ChunkRef<'_>| {
        ids.push((chunk.id, chunk.data.len()));
        Ok::<(), Infallible>(())
    };
    let mut chunker = Chunker::new(params);
    for piece in data.chunks(PIECE) {
        chunker.push(piece, &mut record).expect("infallible");
    }
    chunker.finish(&mut record).expect("infallible");
    ids
}
