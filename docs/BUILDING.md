# Building Larder

Larder is a Cargo workspace. One build makes the server and the browser
bundle (WebAssembly, CSS) and embeds the bundle in the `larder` executable.

## Tools
- **Rust 1.100** (the version Larder is built and tested with), with the
  `wasm32-unknown-unknown` target. With
  rustup: `rustup target add wasm32-unknown-unknown`. On Arch Linux, the
  `rust` and `rust-wasm` packages must be the same release.
- **cargo-leptos 0.3.13**: `cargo install --locked cargo-leptos@0.3.13`.
  The first build downloads the `wasm-bindgen` and `wasm-opt` versions it
  needs into `~/.cache/cargo-leptos`.
- A C compiler. A few dependencies have C parts: `ring` and `mimalloc`.
- **PostgreSQL 19**, to run Larder and its database tests.

Only for a static release:
- the Rust `x86_64-unknown-linux-musl` target (Arch: `rust-musl`);
- `musl-gcc` (Arch: `musl`).

Only for development:
- `sqlx-cli`, to regenerate the query cache (`cargo install --locked sqlx-cli`);
- `cargo-deny`, for licence and advisory checks;
- Chromium, for the browser tests.

## Release builds

```sh
cargo leptos build --release --precompress
```

This gives `target/release/larder`, linked against the system's glibc.
Always pass `--precompress`. Without it, an older browser bundle can end up
embedded. A plain `cargo build --release` has no browser bundle at all.

For a static binary that runs on any x86_64 Linux:

```sh
scripts/release.sh
```

This gives `target/x86_64-unknown-linux-musl/release/larder`.

## Development

`scripts/dev-db.sh` runs PostgreSQL 19 in podman on 127.0.0.1:55432:
- `up` starts it;
- `down` stops it;
- `url` prints the connection URL;
- `psql` opens a shell;
- `destroy` removes it and its data.

It generates a password into the untracked `.env` file. Pass the URL
inline, so it isn't printed:

```sh
scripts/dev-db.sh up
LARDER_DATABASE_URL="$(scripts/dev-db.sh url)" target/release/larder admin create-user dev --admin
LARDER_DATABASE_URL="$(scripts/dev-db.sh url)" cargo leptos watch
```

`cargo leptos watch` serves <http://127.0.0.1:3000> and rebuilds on changes.

SQL is checked at compile time against the committed `.sqlx/` cache, so
building needs no database. After changing a query or adding a migration
(`crates/larder-db/migrations/`), regenerate the cache:

```sh
DATABASE_URL="$(scripts/dev-db.sh url)" cargo sqlx prepare --workspace
```

Never edit a migration that has been committed. Add a new one instead.

## Checks and tests
The full list, with the exact commands, is in [AGENTS.md](../AGENTS.md)
under "Commands".

**Every change:**

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo check -p larder-chunk -p larder-odf -p larder-wasm --target wasm32-unknown-unknown
python3 scripts/check_standards.py approvals .
```

**Database tests.** Each test creates and drops its own database. Don't
run them at the same time as the regular tests:

```sh
DATABASE_URL="$(scripts/dev-db.sh url)" cargo test -p larder-db -p larder-server -p larder-service \
    --features larder-db/db-tests,larder-server/db-tests,larder-service/db-tests
```

**Browser tests.** These start the release binary and drive headless
Chromium against it. Run them after a release build:

```sh
DATABASE_URL="$(scripts/dev-db.sh url)" cargo test -p larder-e2e --features e2e --test browser
```

- Set `LARDER_CHROME` if Chromium isn't on PATH.
- Set `LARDER_E2E_SCREENSHOTS=<existing directory>` to save screenshots of
  the pages.

**Dependency changes:** `cargo deny check`. Every outside crate and every
use of `unsafe` must be listed in `standards.toml`.

## Layout

| Path | Job |
|---|---|
| `crates/larder-core` | Domain types and rules, no I/O |
| `crates/larder-chunk` | Content-defined chunking and hashing (server and browser) |
| `crates/larder-crypto` | Encrypted libraries (server and browser) |
| `crates/larder-odf` | OpenDocument files (server and browser) |
| `crates/larder-store` | The chunk store on disk |
| `crates/larder-db` | SQL queries and migrations |
| `crates/larder-service` | Server-side logic |
| `crates/larder-app` | Leptos pages, components and server functions; CSS in `style/` |
| `crates/larder-server` | The `larder` binary: router, API, configuration, command line |
| `crates/larder-wasm` | Browser entry point and upload workers |
| `crates/larder-e2e` | Browser tests and benchmarks |
