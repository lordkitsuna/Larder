//! Chunking and hashing throughput on incompressible data.
//! `cargo bench -p larder-chunk`

use std::convert::Infallible;
use std::hint::black_box;

use criterion::Criterion;
use criterion::Throughput;
use criterion::criterion_group;
use criterion::criterion_main;
use larder_chunk::ChunkParams;
use larder_chunk::Chunker;

const SIZE: usize = 256 << 20;
const PIECE: usize = 1 << 20;

/// Deterministic pseudo-random bytes (xorshift64*).
fn noise(length: usize) -> Vec<u8> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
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

fn chunk_all(data: &[u8], params: ChunkParams) -> usize {
    let mut count = 0;
    let mut count_chunk = |chunk: larder_chunk::ChunkRef<'_>| {
        black_box(chunk.id);
        count += 1;
        Ok::<(), Infallible>(())
    };
    let mut chunker = Chunker::new(params);
    for piece in data.chunks(PIECE) {
        chunker.push(piece, &mut count_chunk).expect("infallible");
    }
    chunker.finish(&mut count_chunk).expect("infallible");
    count
}

fn benchmarks(criterion: &mut Criterion) {
    let data = noise(SIZE);
    let mut group = criterion.benchmark_group("256 MiB");
    group.throughput(Throughput::Bytes(SIZE as u64));
    group.sample_size(10);

    group.bench_function("blake3 only", |bencher| {
        bencher.iter(|| blake3::hash(black_box(&data)));
    });
    group.bench_function("blake3 only, 4 MiB pieces", |bencher| {
        bencher.iter(|| {
            for piece in data.chunks(4 << 20) {
                black_box(blake3::hash(piece));
            }
        });
    });
    for (name, params) in [
        ("chunk+hash 1/4/16 MiB", ChunkParams::default()),
        (
            "chunk+hash 256K/1M/4M",
            ChunkParams::try_new(256 << 10, 1 << 20, 4 << 20).expect("valid sizes"),
        ),
    ] {
        group.bench_function(name, |bencher| {
            bencher.iter(|| chunk_all(black_box(&data), params));
        });
    }
    group.finish();
}

criterion_group!(chunking, benchmarks);
criterion_main!(chunking);
