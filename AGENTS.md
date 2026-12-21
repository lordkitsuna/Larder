# Larder: project rules

Larder is a self-hosted file sync-and-share server written in Rust, modelled on
Seafile's features and web UI. It is **not** compatible with Seafile clients,
protocols or storage. Seafile is a reference for features and look and feel only.

Goals, in priority order:
1. **One executable.** `larder` holds the server, the SSR pages, the WASM bundle,
   static assets and the database migrations. The only external dependency is
   PostgreSQL 19.
2. **High performance.** Avoid Seafile's known bottlenecks (see
   `docs/DECISIONS.md` D-002). Measure against the targets in `docs/ARCHITECTURE.md`.
3. **Look and feel like Seafile's web UI** (`docs/inventory/seafile-features.md`),
   without being bound to its choices.

Licence: GPL-3.0-only (`LICENSE`). Repository: `lordkitsuna/Larder`.

## Read first
- `PROGRESS.md`: `## State` and `## Next`.
- `STYLE.md`: before your first code edit in a session, and against the staged diff
  before each commit.
- `PLAN.md`: only the section for the current step (`rg -n '^## |^### ' PLAN.md`).
- `docs/ARCHITECTURE.md` when a step touches an unfamiliar area.
- Gotchas for an area: `rg -n -i '<keyword>' docs/`.
- `HISTORY.md`: search it; never read it in full.

## Branches and commits
- **This project works directly on `main`** (owner decision 2026-12-19, overriding
  the general branch/issue/PR workflow): no feature branches, issues or pull
  requests. Commit each finished step to `main` and push it. Never force-push or
  rewrite pushed history.
- Dependency upgrades are still their own step and commit, with their own test plan.
- One commit per step, conventional-commit titles (`feat(store): ...`). Each step's
  commit includes `PROGRESS.md`, a `HISTORY.md` entry and any new lasting gotchas in
  `docs/`.

## Layout (crates exist since step 1.1; most are stubs until their step)
| Path | Job |
|---|---|
| `crates/larder-core` | Domain types and rules, no I/O: ids, `Username`, `Role`, later path names and permissions. |
| `crates/larder-chunk` | FastCDC chunking (`Chunker`, push-based), BLAKE3 `ChunkId`. Builds for the server **and** `wasm32-unknown-unknown`. |
| `crates/larder-crypto` | Encrypted libraries (D-039): Argon2id password keys, wrapped library keys, sealed chunks and names, keyed name hashes. Pure functions (callers pass randomness); builds for the server **and** WASM; known-answer tests pin the format. |
| `crates/larder-store` | Chunk store on disk: `ChunkBatch` durable batched writes, zstd per chunk (`EncodedChunk`, D-026), reads, listing for GC. Synchronous: call from `spawn_blocking`. |
| `crates/larder-db` | sqlx queries and embedded migrations (`crates/larder-db/migrations`). |
| `crates/larder-service` | Server-side application logic: accounts, sessions and their cookie (D-014), libraries and trees, uploads and the group-commit `ChunkWriter` (D-017). Used by `larder-server` and, behind `ssr`, by `larder-app`'s server functions. |
| `crates/larder-app` | Leptos components and server functions; features `ssr` and `hydrate`. `public/` is served at the site root, including the upload worker `upload-worker.js` (D-018). |
| `crates/larder-server` | The `larder` binary: Axum router, the `/api/v1` upload API, session and Origin middleware, config, CLI (`serve`, `admin create-user`), embedded assets (`build.rs` prepares `target/site`). |
| `crates/larder-e2e` | Headless-Chromium tests against the release binary (feature `e2e`). |
| `crates/larder-wasm` | Browser entry point: hydration, and the `UploadChunker` and `SealingChunker` (encrypted libraries, D-041) exports the upload worker uses. |
| `crates/larder-app/style/main.css`, `crates/larder-app/public/` | Stylesheet (served as `/pkg/larder.css`) and static files copied to the site root. |
| `scripts/` | Dev helpers, e.g. `dev-db.sh` (podman Postgres 19, from step 1.2). |
| `scratch/` | Git-ignored. Reference clones (`scratch/ref/`), experiments. |
| `.agent-tmp/` | Git-ignored. `TASK.md`, `WORK.md`. |

## Build and test
Tools: Arch's `rust` and `rust-wasm` packages (no rustup; both must be the same
package release, see D-011), `cargo-leptos` 0.3.13 in `~/.cargo/bin` (not on PATH:
call it as `~/.cargo/bin/cargo-leptos` or add it to PATH), `sqlx-cli` 0.9.1 in
`~/.cargo/bin` (`cargo sqlx` needs that folder on PATH).
- Format: `cargo fmt --all --check`
- Lints: `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- WASM check: `cargo check -p larder-chunk -p larder-wasm --target wasm32-unknown-unknown`
- Tests (no database): `cargo test --workspace`
- Release build (the single binary):
  `~/.cargo/bin/cargo-leptos build --release --precompress` → `target/release/larder`.
  Always pass `--precompress`: without it the server may embed a stale bundle
  (D-011). A plain `cargo build --release` gives a binary without the browser
  bundle (it warns at startup).
- Browser end-to-end tests (after the release build; needs Chromium on PATH or
  `LARDER_CHROME`, and the database below):
  `DATABASE_URL="$(scripts/dev-db.sh url)" cargo test -p larder-e2e --features e2e`. Run them for any
  change that affects pages; don't ask the owner to check what headless Chromium
  can check. Add `LARDER_E2E_SCREENSHOTS=<dir>` (e.g. the session scratchpad) to
  save PNGs of each page and look at them after a styling change.
- Static release build: `scripts/release.sh` (needs the `rust-musl` and `musl`
  packages; D-054). Check a release by pointing the e2e suite at the binary
  copied alone: `LARDER_BIN=<copy> DATABASE_URL=... cargo test -p larder-e2e --features e2e --test browser`.
- Known advisories: `~/.cargo/bin/cargo-audit audit` (before a release and after
  dependency changes; D-053 lists what is accepted).
- Benchmarks against the performance targets (after the release build; minutes
  of disk traffic, the store in `target/bench-work` or `LARDER_BENCH_DIR`):
  `DATABASE_URL="$(scripts/dev-db.sh url)" cargo test -p larder-e2e --features e2e --release --test bench -- --ignored --nocapture`.
  Results go in a decision (D-051 has the first ones).
- Dev server with reload:
  `LARDER_DATABASE_URL="$(scripts/dev-db.sh url)" ~/.cargo/bin/cargo-leptos watch`
  → http://127.0.0.1:3000
- Build output: run `scripts/clean-builds.sh` after every step (after the
  commit) and whenever `target/` grows past ~20 GB. Each edit of a workspace
  crate leaves a new ~700 MB build directory that Cargo never removes; the
  script deletes Larder's own artifacts and incremental caches but keeps the
  compiled dependencies. `cargo clean` (everything) only after dependency
  changes. The machine is shared with other projects: don't leave builds,
  temp folders or databases behind.
- Advisory long-function check: `cargo clippy --workspace -- -W clippy::too_many_lines`.
- Benchmarks (only when touching chunking or the store): `cargo bench -p larder-chunk`;
  `cargo run --release -p larder-store --example store_bench -- <new empty dir> [GiB]`
  (writes and deletes several GiB there; results in D-013);
  `cargo run --release -p larder-store --example compress_bench -- <new empty dir> [text files]`
  (results in D-026).

### Database
- Dev PostgreSQL 19: `scripts/dev-db.sh up|down|url|psql|destroy` (podman,
  127.0.0.1:55432, database `larder`; password generated into the untracked `.env`).
  Never print `scripts/dev-db.sh url` into logs or commits: pass it inline as below.
  `psql` is interactive (no arguments); for a one-off query from a script use
  `podman exec larder-dev-db psql -U postgres -d larder -Atc '...'`.
- A local account for the dev server: `LARDER_DATABASE_URL="$(scripts/dev-db.sh url)"
  target/release/larder admin create-user <name> [--admin]` (asks for the password).
- Database tests (never at the same time as the regular suite):
  `DATABASE_URL="$(scripts/dev-db.sh url)" cargo test -p larder-db -p larder-server -p larder-service --features larder-db/db-tests,larder-server/db-tests,larder-service/db-tests`.
  `#[sqlx::test]` creates and drops a database per test. Add each new crate with
  a `db-tests` feature to this command.
- Queries use `sqlx::query!`-style macros checked against the committed `.sqlx/`
  cache (`SQLX_OFFLINE=true` in `.cargo/config.toml`). After adding or changing a
  query or a migration, regenerate and commit it:
  `DATABASE_URL="$(scripts/dev-db.sh url)" PATH="$HOME/.cargo/bin:$PATH" cargo sqlx prepare --workspace`.
- Migrations: `crates/larder-db/migrations/NNNN_description.sql`, embedded and run
  at startup. Never edit a committed migration (see its README).

### Baseline
110 tests in `cargo test --workspace` (larder-app 17, larder-chunk 11, larder-core 16,
larder-crypto 4, larder-db 5, larder-server 21 unit + 8 router, larder-service 21,
larder-store 7); database suite 56 (larder-db 2, larder-server 1 healthz + 5 login
+ 11 upload_api, larder-service 4 admin + 5 auth + 1 favorites + 18 libraries + 1 search + 8 uploads; the
command runs 111 including those crates' other tests); e2e 27
(`tests/browser.rs`: login flow, libraries and folders). Update when the
counts change.

## Rules specific to this project
- **No code copied from Seafile.** seafile-server is AGPLv3, the client GPLv2 and
  seahub Apache-2.0. Read them for behaviour only; write everything fresh. Reference
  clones live in `scratch/ref/` and are never committed.
- **Folder and version metadata lives in Postgres**, content in the chunk store.
  Never store tree structure as files (D-002, D-003).
- A chunk is durable (written, fsynced, renamed) **before** any database row that
  references it commits (D-005).
- SQL goes through `sqlx::query!`/`query_as!` with the offline cache in `.sqlx/`
  committed; regenerate with `cargo sqlx prepare --workspace` after changing a query.
- Never commit database URLs or passwords. The dev database password lives in an
  untracked `.env`.
- Server-only crates (`larder-db`, `larder-service`, `larder-store`, `tokio` I/O) must never become
  dependencies of the `hydrate`/WASM build.
