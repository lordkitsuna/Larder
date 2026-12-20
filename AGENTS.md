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
| `crates/larder-core` | Domain types and rules, no I/O: ids, path names, permissions, errors. |
| `crates/larder-chunk` | FastCDC chunking, BLAKE3 ids, chunk encryption. Builds for the server **and** `wasm32-unknown-unknown`. |
| `crates/larder-store` | Chunk store on disk (atomic writes, reads, GC sweep). |
| `crates/larder-db` | sqlx queries and embedded migrations (`crates/larder-db/migrations`). |
| `crates/larder-app` | Leptos components and server functions; features `ssr` and `hydrate`. |
| `crates/larder-server` | The `larder` binary: Axum router, config, CLI, embedded assets (`build.rs` prepares `target/site`). |
| `crates/larder-e2e` | Headless-Chromium tests against the release binary (feature `e2e`). |
| `crates/larder-wasm` | Browser entry point: hydration, upload worker (chunk, hash, encrypt). |
| `crates/larder-app/style/main.css`, `crates/larder-app/public/` | Stylesheet (served as `/pkg/larder.css`) and static files copied to the site root. |
| `scripts/` | Dev helpers, e.g. `dev-db.sh` (podman Postgres 19, from step 1.2). |
| `scratch/` | Git-ignored. Reference clones (`scratch/ref/`), experiments. |
| `.agent-tmp/` | Git-ignored. `TASK.md`, `WORK.md`. |

## Build and test
Tools: Arch's `rust` and `rust-wasm` packages (no rustup; both must be the same
package release, see D-011), `cargo-leptos` 0.3.13 in `~/.cargo/bin` (not on PATH:
call it as `~/.cargo/bin/cargo-leptos` or add it to PATH).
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
  `LARDER_CHROME`): `cargo test -p larder-e2e --features e2e`. Run them for any
  change that affects pages; don't ask the owner to check what headless Chromium
  can check.
- Dev server with reload: `~/.cargo/bin/cargo-leptos watch` → http://127.0.0.1:3000
- Database tests (from step 1.2): `scripts/dev-db.sh up`, then
  `LARDER_TEST_DATABASE_URL=... cargo test --workspace --features db-tests`.
  Never run at the same time as the regular suite.
- Advisory long-function check: `cargo clippy --workspace -- -W clippy::too_many_lines`.
- Baseline: 10 tests in `cargo test --workspace` (larder-server: 7 unit, 3 router),
  plus 1 e2e test. Update when the counts change.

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
- Server-only crates (`larder-db`, `larder-store`, `tokio` I/O) must never become
  dependencies of the `hydrate`/WASM build.
