#!/usr/bin/env bash
# Builds a release (D-054): the site (WASM, CSS, precompressed) with
# cargo-leptos, then a static x86_64 musl binary that embeds it. Needs the
# Rust musl target (Arch: `rust-musl`) and musl-gcc (`musl`).
#
# Output: target/x86_64-unknown-linux-musl/release/larder
set -euo pipefail
cd "$(dirname "$0")/.."

leptos=$(command -v cargo-leptos || echo "$HOME/.cargo/bin/cargo-leptos")
"$leptos" build --release --precompress --frontend-only
# The C parts (ring, mimalloc) are compiled against musl's headers.
CC_x86_64_unknown_linux_musl=musl-gcc \
    cargo build --release -p larder-server --bin larder --target x86_64-unknown-linux-musl

binary=target/x86_64-unknown-linux-musl/release/larder
"$binary" --version
file "$binary" | grep -Eq "statically linked|static-pie linked" || { echo "$binary is not static" >&2; exit 1; }
ls -l "$binary"
