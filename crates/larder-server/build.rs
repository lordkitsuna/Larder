//! Prepares `target/site` for `rust-embed` (see `src/assets.rs`).

use std::fs;
use std::path::Path;

fn main() {
    let site = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/site");
    // Plain `cargo build`/`clippy`/`test` run without cargo-leptos, so the
    // folder may not exist yet; rust-embed refuses to compile without it.
    fs::create_dir_all(&site).expect("target/site must be creatable");
    // Re-embed when cargo-leptos rewrites the site: cargo scans the directory
    // for changed, added or removed files.
    println!("cargo::rerun-if-changed={}", site.display());
    println!("cargo::rerun-if-changed=build.rs");
}
