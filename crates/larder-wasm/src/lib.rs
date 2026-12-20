//! Browser entry point: hydrates the server-rendered page. Later also hosts the
//! upload worker (PLAN.md phase 4).
//!
//! Compiled only for `wasm32`; on other targets the crate is empty (see its
//! Cargo.toml).

#[cfg(target_arch = "wasm32")]
mod hydrate;
