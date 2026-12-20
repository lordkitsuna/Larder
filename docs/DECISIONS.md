# Decisions and gotchas

Each entry: the decision, why, and what it rules out. Add new entries at the end;
mark superseded ones instead of deleting them.

## D-001 Stack: Rust, Axum, Leptos (SSR + hydration), PostgreSQL 19
- Leptos renders pages on the server inside Axum and hydrates them in the browser
  from a WASM bundle; `cargo-leptos` builds both halves.
- PostgreSQL 19 (`docker.io/library/postgres:19`, verified available 2026-12-19) is the
  only external dependency. It is not bundled into the binary.
- Single executable: WASM, JS glue, CSS, icons and migrations are embedded at build
  time. To verify in step 1.1: `cargo-leptos` must build the front end before the
  server crate embeds `target/site`.

## D-002 Why Seafile is slow (evidence from seafile-server, read 2026-12-19)
Verified in `scratch/ref/seafile-server` (shallow clone of master):
- Web uploads are written twice: the multipart body goes to a temp file
  (`fileserver/fileop.go:1458-1512`), then `indexBlocks` (`fileop.go:2611`) re-reads
  it, SHA-1 hashes it and writes fixed 8 MiB blocks (`fileserver/option/option.go:105`).
- Tree metadata is a Merkle tree of objects: changing one file rewrites every folder
  object on its path (`postMultiFilesRecursive`, `fileop.go:2433`), each a
  zlib-compressed JSON blob with a SHA-1 id (`fsmgr/fsmgr.go:325,396`), written as a
  temp file and renamed (`objstore/backend_fs.go:51`). One upload into a folder with
  many entries rewrites that whole folder listing.
- Every change becomes a new head commit for the whole library; concurrent changes
  retry and three-way merge (`fileop.go:2036-2073`, `genNewCommit` at `2128`).
- The desktop client's CDC averages 1 MiB chunks (`common/cdc/cdc.c:25-27`), one file
  per block.
Inferred (not measured): seahub's Python layer and its RPC hop to the file server add
latency to every listing; GC has to walk every reachable commit and object.

## D-003 Metadata: versioned rows in Postgres, not a Merkle tree
- Every library has a monotonically increasing change sequence (`library_changes`:
  seq, author, time, description). Each operation takes the next seq.
- The live tree and its history are two tables (decided 2026-12-19):
  - `entries(library_id, node_id, parent_node_id, name, kind, file_version_id,
    valid_from)`: only what exists now. Unique index on
    `(library_id, parent_node_id, name)` enforces unique names; writers to different
    files in one library don't conflict.
  - `entry_history(... same columns ..., valid_to)`: append-only. A change moves the
    old row here (`WITH old AS (DELETE ... RETURNING ...) INSERT INTO
    entry_history ...`) and writes the new row into `entries`.
  - A snapshot at seq S is the rows of both tables with
    `valid_from <= S AND (valid_to > S, or still live)`.
- Why two tables and not one table with a `valid_to IS NULL` partial index: as a
  library ages, history outgrows the live tree many times over. In one table, live
  rows are scattered among history rows in the heap, so every folder listing reads
  more pages, and vacuum and index maintenance cover the whole history. With two
  tables `entries` stays dense and hot, `entry_history` is insert-only (cheap
  vacuum, and can be partitioned by library or time later), and retention pruning
  is a plain `DELETE FROM entry_history WHERE valid_to < cutoff`.
- **Deleting a folder moves the folder and every descendant row into history** in one
  set-based statement (recursive CTE), with the same seq. This is O(subtree), but
  it keeps the invariant "a row in `entries` is live and reachable", so library
  size, quota, search, GC reachability and "list all files" stay simple indexed
  queries with no reachability walk. The rejected O(1) option (close only the
  folder's row) leaves orphaned "live" rows forever: every whole-library query
  would need a recursive reachability check, and orphans would bloat the hot table.
  Deleting is rare compared with reading; restoring from trash moves the rows back
  the same way. If deleting a huge folder (around a million rows) is too slow when
  measured in step 3.1, batch it inside the transaction instead of changing the
  model.
- Consequences: rename and move are O(1) (one row moved to history, one written);
  copy is metadata-only (chunks are shared); restore-to-snapshot and file history
  are queries.

## D-004 Content: content-defined chunks, BLAKE3, files on disk (user decision 2026-12-19)
- FastCDC with large chunks (start at min 1 MiB / avg 4 MiB / max 16 MiB; tune
  with the step 1.3 benchmarks). Chunk id = BLAKE3 of the plaintext (unencrypted
  libraries) or keyed BLAKE3 with the library key (encrypted libraries).
- A file smaller than the minimum chunk is a single chunk, so small files behave
  like whole-file blobs.
- Hashing happens in one pass while streaming; nothing is written twice.
- No compression in v1: most large files are already compressed, and zlib was part of
  Seafile's cost. Can be added per chunk later with a header flag.
- Layout: `<data>/chunks/<2 hex>/<2 hex>/<64 hex>`.
- Rejected: whole-file blobs (a 1-byte edit to a 10 GB file stores 10 GB again;
  encryption needs chunk framing anyway). Deferred: pack files as a second backend
  if millions of small files become a problem.

## D-005 Durability ordering and garbage collection
- A chunk is written to a temp file in the same filesystem, fsynced, renamed into
  place, and its directory fsynced before the database transaction that references it
  commits. A crash can leave unreferenced chunks, never dangling references.
- GC is a sweep: chunks not referenced by any retained file version and older than a
  grace period (covers in-flight uploads) are deleted. No reference-count columns,
  which would make shared chunks a write hotspot.

## D-006 Upload protocol: client-side chunking with dedup negotiation
- The browser chunks and hashes in WASM (a Web Worker), asks the server which
  chunks it needs, uploads only those, then commits the file version as an ordered
  chunk list. Resuming an upload means asking again.
- Existence oracle: the server only reports a chunk as present if it is already
  referenced in **the same library**; otherwise it asks for the upload (and may
  discard it if the bytes already exist). This keeps one user from probing whether
  another user has a given file.
- A plain HTTP upload (one streamed request body, chunked on the server) is kept for
  share upload links, scripts and fallbacks.

## D-007 Encrypted libraries: end-to-end in the browser
- Password → Argon2id (in WASM) → key-encryption key, which unwraps a random
  library key stored wrapped in Postgres. The server never sees the password or the
  library key.
- Each chunk is sealed with XChaCha20-Poly1305; chunk ids are keyed BLAKE3, so
  dedup works only inside the library and plaintext hashes don't leak.
- No server-side previews, thumbnails or search for encrypted libraries.
- File and folder names are encrypted too (Seafile leaves them in plaintext).
  A hash alone isn't enough: it is one-way, so the browser couldn't show the name,
  and an unkeyed hash of a guessable name (`IMG_0001.jpg`) can be found by a
  dictionary attack. Each entry stores both:
  - `name` = XChaCha20-Poly1305 encryption of the name under the library key
    (random nonce), padded to a multiple of 16 bytes so the length leaks less;
  - `name_key` = keyed BLAKE3 of the normalised name under the library key: the
    unique index and lookups by name use this, so the server can still reject
    duplicates without learning names.
  Sorting by name and name search happen in the browser for encrypted libraries.
  Still visible to the server: tree shape, entry counts, sizes, timestamps.

## D-008 Not compatible with Seafile
No Seafile sync protocol, API, storage format or client support. Its features and
web UI are a reference only, and no Seafile code is copied (AGPLv3/GPLv2).

## D-009 Licence and repository
GPL-3.0-only (`LICENSE`), repository `lordkitsuna/Larder` on GitHub. GPLv3 has no
network clause, so it doesn't oblige hosted instances to publish changes (AGPLv3
would). Compatible with D-008: no Seafile code is used.

## D-010 Leptos 0.8 stable, not 0.9 (step 1.1, 2026-12-19)
leptos 0.8.23 with leptos_axum 0.8.10, leptos_meta 0.8.7, leptos_router 0.8.17
(the sub-crates have their own version numbers) and cargo-leptos 0.3.13. 0.9 was at
0.9.0-rc2; move to it in a separate `deps` step once it is stable.

## D-011 Build gotchas found in step 1.1
- **Front end before server.** cargo-leptos 0.3.13 builds the WASM front end and the
  server in parallel unless `release && precompress`
  (`cargo-leptos/src/command/build.rs`, `build_proj`). `precompress` is only a CLI
  flag (`--precompress`/`-P`, `src/config/cli.rs`); a `precompress` key in the
  workspace metadata is silently ignored. So release builds must use
  `cargo leptos build --release --precompress`; then `rust-embed` sees the fresh
  `target/site`, and the `.br`/`.gz` copies are embedded and served (the WASM
  bundle goes from 372 KB to 105 KB with brotli).
- **Executable name.** cargo-leptos looks for the server executable under the
  package name (`larder-server`) unless `bin-exe-name = "larder"` is set.
- **`target/site` must exist** for `rust-embed` to compile; `larder-server/build.rs`
  creates it and tells cargo to rebuild when it changes. The embed path is relative
  to the crate (`../../target/site`), so a custom `CARGO_TARGET_DIR` breaks it.
- **WASM file name.** leptos 0.8's `HydrationScripts` links `<name>.wasm` only when
  `LEPTOS_OUTPUT_NAME` was set at compile time, `<name>_bg.wasm` otherwise
  (`leptos/src/hydration/mod.rs`). `.cargo/config.toml` sets it for every build.
- **Feature unification.** `larder-wasm` depends on `larder-app/hydrate` only under
  `cfg(target_arch = "wasm32")`, so `cargo clippy --workspace` on the host never
  enables `hydrate` and `ssr` together.
- **AutoReload** renders only when `LEPTOS_WATCH` is set (`cargo leptos watch`), so
  the shell can always include it.
- **Arch toolchain.** `rust` and `rust-wasm` must be the same package release
  (`1:1.100.1-1` with `-2` fails with E0514 "compiled by an incompatible version
  of rustc"). Upgrade both together.
- **Hydration marker.** `larder-wasm` sets `data-hydrated` on `<body>` after
  hydrating; e2e tests wait for it instead of sleeping. Keep it.
- **chromiumoxide** does no PATH lookup for the browser; the e2e test resolves
  `chromium` from PATH itself.
- **Leptos options** are built in code (`router.rs`), not read from Cargo.toml or
  `LEPTOS_*` variables, so the binary runs anywhere without them.

## D-012 Database plumbing (step 1.2, 2026-12-19)
- sqlx 0.9.1 (`runtime-tokio`, `tls-rustls`, `postgres`, `macros`, `migrate`), with
  sqlx-cli 0.9.1 for `cargo sqlx prepare`. Queries are compile-time checked
  against the committed `.sqlx/` cache, so builds need no database.
- `larder serve` requires a database URL; it connects (failing at once if the
  database is unreachable), applies migrations, then listens.
- `DatabaseUrl` (larder-db) hides the password in `Debug` and has no `Display`, so
  logging a `Config` can't leak it.
- Pool acquire timeout is 5 s instead of sqlx's 30 s; `/healthz` gives up after 2 s
  and answers 503 `database unavailable`.
Gotchas:
- sqlx 0.9 refuses a `String` as SQL: dynamic SQL must be wrapped in
  `sqlx::AssertSqlSafe(...)`, with a comment on why it is safe.
- PostgreSQL runs a multi-statement simple query as one transaction, and
  `CREATE/DROP DATABASE` refuse to run in one: send them one per call.
- `postgres:18+` images keep data under `/var/lib/postgresql/<major>/docker`; mount
  the volume at `/var/lib/postgresql` (as `dev-db.sh` does), not at `.../data`.
- The first `#[sqlx::test]` run on a fresh server took 35 s (it sets up its
  `_sqlx_test` bookkeeping schema); later runs take under a second.
