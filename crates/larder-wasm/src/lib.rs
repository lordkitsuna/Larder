//! Browser entry point: hydrates the server-rendered page, and chunks and hashes
//! files for the upload worker.
//!
//! Compiled only for `wasm32`; on other targets the crate is empty (see its
//! Cargo.toml).

#[cfg(target_arch = "wasm32")]
mod hydrate;
#[cfg(target_arch = "wasm32")]
mod upload;
