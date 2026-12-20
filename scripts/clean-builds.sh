#!/usr/bin/env bash
# Removes Larder's own build output (every crate in this workspace, all profiles
# and targets) and the incremental caches, keeping compiled third-party crates.
# Each edit of a workspace crate leaves a new build directory behind; run this
# after every step so they don't pile up (AGENTS.md). The next build recompiles
# only Larder's crates.
set -euo pipefail
cd "$(dirname "$0")/.."

before=$(du -sh target 2>/dev/null | cut -f1 || echo 0)
packages=()
for manifest in crates/*/Cargo.toml; do
  packages+=(-p "$(basename "$(dirname "$manifest")")")
done
for triple in "" "--target=wasm32-unknown-unknown"; do
  for profile in "" "--release" "--profile=wasm-release"; do
    # shellcheck disable=SC2086
    cargo clean -q "${packages[@]}" $triple $profile 2>/dev/null || true
  done
done
rm -rf target/debug/incremental target/release/incremental \
  target/*/debug/incremental target/*/release/incremental target/*/wasm-release/incremental
echo "target: $before -> $(du -sh target | cut -f1)"
