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
- Amended by D-015 (step 3.1): no `nodes` table, no foreign key from
  `entries.parent_node_id`, and the measured cost of a large folder delete.
- Consequences: rename and move are O(1) (one row moved to history, one written);
  copy is metadata-only (chunks are shared); restore-to-snapshot and file history
  are queries.

## D-004 Content: content-defined chunks, BLAKE3, files on disk (user decision 2026-12-19)
- FastCDC 2020 (normalization level 1) with min 1 MiB / avg 4 MiB / max 16 MiB,
  kept after the step 1.3 benchmarks (D-013); these are fastcdc 5.0's upper limits.
  Changing them changes every boundary: treat it as a data-format change. Chunk id = BLAKE3 of the plaintext (unencrypted
  libraries) or keyed BLAKE3 with the library key (encrypted libraries).
- A file smaller than the minimum chunk is a single chunk, so small files behave
  like whole-file blobs.
- Hashing happens in one pass while streaming; nothing is written twice.
- No compression in v1: most large files are already compressed, and zlib was part of
  Seafile's cost. Can be added per chunk later with a header flag.
  Amended by D-026: zstd per chunk, marked by the file name, not a header.
- Layout: `<data>/chunks/<2 hex>/<64 hex>` (one folder level, D-013).
- Rejected: whole-file blobs (a 1-byte edit to a 10 GB file stores 10 GB again;
  encryption needs chunk framing anyway). Deferred: pack files as a second backend
  if millions of small files become a problem.

## D-005 Durability ordering and garbage collection
- A chunk is written to a temp file in the same filesystem, made durable, renamed
  into place, and the rename made durable before the database transaction that
  references it commits (batched since step 1.3, D-013). A file under `chunks/`
  always holds complete data. A crash can leave unreferenced chunks, never
  dangling references.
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

## D-013 Chunk store write path, from the step 1.3 benchmarks (2026-12-19)
Measured with `store_bench` (4 GiB of incompressible data, 10,000 × 16 KiB files)
on the owner's machine: NVMe = xfs root (Samsung MZVLV256, 88 % full), SATA =
bcachefs over three SATA SSDs (`/mnt`, 91 % full). Both disks sustain only about
100-120 MiB/s for one plain file with one fsync, so ratios matter more than
absolute numbers.

| What | NVMe | SATA |
|---|---|---|
| plain file write + one fsync | 117 MiB/s | 99 MiB/s |
| plain file read, cold | 1229 MiB/s | 950 MiB/s |
| large: commit per chunk (2 flushes per chunk) | 41 MiB/s | 40 MiB/s |
| large: one batch per file, `syncfs` | **68 MiB/s** | - |
| large: one batch per file, fsync per file | 42 MiB/s | - |
| large: read chunks back, cold | 704 MiB/s | 581 MiB/s |
| small: commit per file | 79 files/s | 99 files/s |
| small: batches of 1000, fsync per file | 112 files/s | 160 files/s |
| small: batches of 1000, `syncfs` | **2429 files/s** | **2811 files/s** |
| small, two folder levels, batches, `syncfs` | 211 files/s | 261 files/s |

Chunking + BLAKE3 (Criterion, one core, 7900X3D): 2.0 GiB/s with 1/4/16 MiB,
2.2 GiB/s with 256K/1M/4M; BLAKE3 alone 6.1 GiB/s. Dedup after one edit in the
middle of a 1 GiB file: 11 MiB new data with 1/4/16 MiB, 1.8-5 MiB with
256K/1M/4M.

Decisions:
- **Batches.** Writers add chunks to a `ChunkBatch` (written to `tmp/`, not
  flushed, file closed at once) and `commit` it before the database commit: one
  `syncfs`, rename everything into place, one more `syncfs`. An upload is one batch;
  many small files share one. Even an empty batch flushes once, because a chunk
  found "already present" may have been renamed by a concurrent batch whose last
  flush hasn't run.
- **`SyncMode::Filesystem` (syncfs) is the default**; `PerFile` (fsync each file,
  then each affected folder) stays for filesystems shared with heavy unrelated
  writers, where `syncfs` would also wait for their dirty data. Expose it in the
  config when uploads are wired up (phase 4).
- **One folder level** (256 folders): two levels were 9-11× slower for small files
  because of folder creation and flushes.
- **Chunk sizes stay 1/4/16 MiB**: 4× fewer chunks and rows than 256K/1M/4M,
  faster reads, and the extra ~6-9 MiB per edit doesn't matter for web uploads.
Open (phase 4 and phase 12): batched large writes reach 58 % of a plain file and
cold chunk reads 57 %; try reading the next chunk ahead while streaming one,
`fallocate`, and io_uring before changing the format.

## D-014 Accounts, sessions and request forgery protection (2026-12-19)
- **Passwords**: Argon2id with the `argon2` crate defaults, m = 19 MiB, t = 2,
  p = 1 (OWASP's first recommended setting), stored as PHC strings so the
  parameters can be raised later without a migration. Hashing runs on a blocking
  thread. 8 characters minimum (NIST SP 800-63B), 1024 bytes maximum (bounds the
  work one request can force). Unknown usernames are checked against a dummy hash,
  so a failed login takes the same time whether or not the user exists, and the
  error never says which part was wrong.
- **Usernames**: `[a-z0-9][a-z0-9._-]{0,63}`, lowercased on input, enforced by
  `larder_core::Username` and a `CHECK` constraint. Lowercasing on input instead
  of a `citext`/`lower()` index keeps one spelling in the table and one plain
  unique index.
- **Sessions**: 32 random bytes from the OS as the cookie value (64 hex digits);
  the table stores only its BLAKE3 hash, so a database leak gives no live
  sessions. Sliding expiry of 30 days; `last_seen_at`/`expires_at` are updated at
  most once an hour per session, so ordinary requests do no write.
  `delete_expired_sessions` exists; a periodic sweep comes with the other
  background jobs. Server-side sessions instead of signed tokens, so logout and
  account removal take effect at once.
- **Cookie**: `larder_session`, `Path=/; HttpOnly; SameSite=Lax`, `Secure` when
  the new `public_url` setting starts with `https://`.
- **Forgery protection**: every request other than GET/HEAD/OPTIONS must carry an
  `Origin` equal to its own `Host` or to `public_url`. Without `Origin`, a
  `Sec-Fetch-Site: cross-site` is refused and anything else passes (non-browser
  clients); SameSite=Lax already keeps browsers from sending the cookie on
  cross-site POSTs. No CSRF tokens: every supported browser sends `Origin` on
  POST.
- **Access**: one middleware resolves the cookie into a `CurrentUser` request
  extension. Signed-out GETs of anything but `/login`, `/healthz`, `/favicon.svg`,
  `/pkg/*` and `/api/*` redirect to `/login`. Server functions check the user
  themselves, because server functions like login must work signed out.
- **Not yet**: login rate limiting (phase 12), password change (2.2), admin user
  management in the web UI (phase 9).

## D-015 Library schema details and the cost of deleting a folder (2026-12-19)
- **Change numbers come from the library row**: `UPDATE libraries SET head_seq =
  head_seq + 1 ... RETURNING head_seq`. The row lock lasts until commit, so the
  changes to one library are serialised and their numbers follow commit order,
  which snapshots (`valid_from <= S < valid_to`) need. A PostgreSQL sequence was
  rejected: it is not transactional, so numbers would have gaps and could commit
  out of order. Metadata transactions are short (chunks are stored before them,
  D-005), so serialising per library is cheap; different libraries never wait on
  each other. The D-003 line "writers to different files in one library don't
  conflict" now means: they don't fail, they queue for milliseconds.
- **No `nodes` table**: node ids come from the `node_ids` sequence. A table with
  only ids would add one row per file for nothing.
- **No foreign keys checked per moved row**: `entries.parent_node_id` →
  `entries` and `entry_history` → `libraries` were dropped after measuring.
  Their per-row triggers dominated the subtree move. The service keeps every live
  row's parent a live folder (changes lock the library first), and the DB tests
  run an orphan check. `entries` → `libraries` stays (checked on insert only).
- **Folder delete** stays one set-based statement (D-003). The recursive walk
  expands only folders, since files have no children, so a 1,000,000-entry
  subtree with 1,000 folders needs about 1,000 index probes, not 1,000,000.
  Measured on the dev container (default settings, a disk busy with other
  work), subtree 1,000 folders × 999 files plus 200,000 other rows:

  | Variant | 200,000 rows | 1,000,000 rows |
  |---|---|---|
  | First version (walk every node, both FKs) | 12.7 s | cancelled after 13 min |
  | Walk folders only, no per-row FKs | 4.7 s | 38 s |
  | ... without the two history indexes | 1.4 s | not run |
  | `DELETE` alone, no history insert | 0.09 s | not run |

  The remaining cost is writing the history rows and their two indexes, linear in
  the subtree (about 26,000 rows a second here). Batching inside the transaction
  would not shorten it or the library lock, so the model stays. A 1,000-entry
  folder takes about 40 ms. When phase 5 connects deletion to the UI, deletes of
  large subtrees (count the folder's descendants first) run as a background job
  so the request returns at once; the library is locked for writes meanwhile.
- **Library delete** only sets `deleted_at` (instant, frees the name, and the
  later library trash can undo it); `purge_library` removes the rows, for now in
  one transaction, later in batches from a background job.
- **File tables move to phase 4** (`file_versions`, `file_version_chunks`,
  `chunks`), with the upload protocol, so they are designed with the code that
  uses them. `entries.file_version_id` gets its foreign key then.
- Library ids are random UUIDs (`gen_random_uuid()`), so URLs reveal nothing
  about other libraries; node ids stay internal.

## D-016 Folder URLs and the browsing UI (2026-12-19)
- **The folder path goes in the query string**: `/library/<id>?p=/Photos/2026`,
  not in the path as Seafile does (`/library/<id>/<name>/Photos/2026`). In
  leptos_router 0.8 the server percent-decodes path parameters fully, while the
  browser uses `decodeURI`, which leaves `%3F`, `%23`, `%40` and the other
  reserved characters encoded. A folder named `a?b` or `#1` would then resolve
  differently during hydration than on the server. Query strings are
  form-decoded the same way on both sides (`url` crate and `URLSearchParams`).
  `format::folder_href` escapes everything except unreserved characters and
  `/`, so links stay readable.
- **Relative times** ("5 minutes ago") are computed against a `now` that the
  server sends with each listing, so the server render and hydration produce the
  same text. Absolute times show as UTC in tooltips and the details panel; local
  time zones can come with user settings.
- **Details panel**: beside the table on wide windows, sliding over it below
  1100 px (as Seafile does). It repeats the row actions, because it covers them
  on narrow windows.
- **List/grid toggle** waits for thumbnails (phase 7): a grid of identical
  folder icons shows nothing a list doesn't.
- Measured: listing a 10,000-entry folder through the service (path resolve,
  access check, listing joined with library_changes for the times) takes 43 ms,
  fastest of 5, on the busy dev machine. The target is under 50 ms. A DB test
  guards against regressions with a 250 ms bound.

## D-017 Upload storage and API (2026-12-20)
- **Tables** (migration 0003):
  - `chunks (id, size, created_at)`: a row exists only after the chunk file is
    durable.
  - `library_chunks (library_id, chunk_id)`: chunks whose bytes were uploaded
    into a library and checked against their BLAKE3 id.
  - `file_versions (id, library_id, size, content_hash, author_id, created_at)`.
  - `file_version_chunks (file_version_id, chunk_offset, chunk_id)`: the
    primary key gives byte-range lookups. There is no length column: a chunk's
    length is the next offset minus its own.
  - `entries.file_version_id` now references `file_versions`.
- **The existence check is one primary-key lookup** in `library_chunks`, not a
  join through every file version that uses the chunk. A popular chunk (zeros,
  a common library file) would otherwise scan millions of references.
- **Proof of possession**: a commit may only use chunks in `library_chunks` for
  its library, and only uploading the bytes puts a chunk there. Knowing a hash
  is not enough to put someone else's content into your library. This is the
  D-006 rule for commits as well as for the existence check.
- **Sizes and offsets come from the `chunks` rows**, computed in SQL during the
  commit; the client sends only the ordered chunk ids.
- **Group commit**: one writer thread owns the store's write side. It takes every
  chunk queued while the previous batch was flushing and commits them all with
  one syncfs, rename, syncfs. The queue holds at most 16 chunks (bounded memory).
  A streamed upload keeps 8 chunks in flight, so chunking overlaps with disk
  writes and the writer can batch.
- **HTTP API** under `/api/v1` (JSON errors `{"error": ...}`, 401 without a
  session):
  - `POST /libraries/{id}/chunks/needed` `{"chunks": [...]}` returns
    `{"needed": [...]}`.
  - `PUT /libraries/{id}/chunks/{chunk}` with the bytes (at most 16 MiB):
    413 if too large, 422 if the bytes don't match the id.
  - `POST /libraries/{id}/files` `{"path", "chunks"}` returns `{"size",
    "replaced"}`; 409 if a chunk wasn't uploaded or the path is a folder.
  - `PUT /libraries/{id}/upload?path=...` streams the whole file, chunked on
    the server, with no body limit (quotas in phase 11).
- **New setting** `chunk_sync = "filesystem" | "per_file"` (`LARDER_CHUNK_SYNC`).
- **Measured**: 1 GiB of random data streamed through the release server with
  curl.

  | Where | New data | Same data again (all chunks known) | Plain copy + fsync |
  |---|---|---|---|
  | tmpfs, one chunk at a time | 418 MiB/s | 1.2 GB/s | 3.7 GB/s |
  | tmpfs, 8 in flight | 865 MiB/s | 1.2 GB/s | 3.7 GB/s |
  | NVMe, one chunk at a time | 34 MiB/s | 1.2 GB/s | 62 MiB/s |
  | NVMe, 8 in flight, `filesystem` | 43 MiB/s (67 %) | 1.2 GB/s | 64 MiB/s |
  | NVMe, 8 in flight, `per_file` | 36 MiB/s | 1.3 GB/s | 96 MiB/s |

  The machine was busy with other projects (load average 6 to 22), and plain
  copies on the same disk varied from 62 to 96 MiB/s between runs, so the two
  sync modes can't be ranked yet. CPU is not the limit: 865 MiB/s on tmpfs is
  far above the disk. Large writes stay an open item (D-013, target 80 %). A
  re-run on an idle machine comes first, then read-ahead, `fallocate` and
  io_uring.

## D-018 Browser uploader (2026-12-20)
- **One module Web Worker** (`crates/larder-app/public/upload-worker.js`,
  served at `/upload-worker.js`) imports the page's own WASM bundle and uses
  its `UploadChunker` export (larder-wasm, built on `larder-chunk`). There is
  no second WASM build: cargo-leptos builds one bundle, and the worker never
  calls `hydrate`. The network code is a small JS file because it is only
  fetch calls; chunking and hashing, the part that must match the server,
  are Rust.
- **Per file**: read 8 MiB slices and chunk them; ask `/chunks/needed` for
  every 16 chunks (about 64 MiB), so sending starts soon after hashing; PUT
  the needed chunks, at most 4 in flight. Each PUT body is `File.slice()` of
  the chunk's range, so the browser streams from disk and nothing is held in
  memory. Chunks repeated within a file are sent once. The file is committed
  when all PUTs are done. Files go one at a time, in order.
- **Retries**: network failures and 5xx are retried up to 4 times with
  backoff. A failed file can be retried from the panel. Retry asks
  `/chunks/needed` again, so it resumes where it stopped.
- **Folders**: `POST /api/v1/libraries/{id}/folders` `{"path"}` creates
  missing folders, like `mkdir -p`; an existing folder is fine and a file in
  the way is 400. Only the first file of each new folder asks for it. Dropped
  empty folders become jobs of their own. "Upload Folder" uses `webkitdirectory`.
  Drops walk `webkitGetAsEntry()` trees, falling back to plain files when the
  browser offers no entries.
- **The queue belongs to the frame** (context `Uploads`): uploads continue
  while the user browses other folders and libraries. Folder views refetch
  when files land, at most once a second plus once when the queue empties.
  While anything is uploading, leaving the page asks first (`beforeunload`).
  Browser-only state (the worker, kept messages) is in a `thread_local`, never
  in reactive storage, so server rendering stays free of it.
- **Cancel** ends the worker, which aborts its requests. A worker error fails
  the files in flight and the next upload starts a new worker.
- **Commits** may carry up to 32 MiB of JSON (chunk ids for files of about
  2 TiB).
- **Measured**: chunking and hashing in Chromium's WASM runs at 701 MiB/s on
  this machine, far above the 200 MB/s target, so one worker thread is
  enough. No SIMD build needed for now.

## D-019 Downloads (2026-12-20)
- **`GET /api/v1/libraries/{id}/download?path=`** streams the file's chunks in
  order. Reads go through `spawn_blocking` in pieces of at most 4 MiB, one
  piece ahead, so a download holds about 8 MiB whatever the file's size. A
  range is mapped onto the chunk list by binary search on
  `file_version_chunks.chunk_offset`; only the overlapping pieces are read.
- **Headers**:
  - `ETag` is the quoted BLAKE3 content hash: strong, and equal for equal
    content.
  - `Last-Modified` is the change that last wrote the entry.
  - `Accept-Ranges: bytes`, `Cache-Control: private, no-cache` and
    `X-Content-Type-Options: nosniff`.
  - `Content-Type` is `application/octet-stream` with
    `Content-Disposition: attachment`, with an ASCII fallback in `filename`
    and the exact name in `filename*` (RFC 8187). Inline types come with the
    previews in phase 7.
- **Ranges**: one byte range (`a-b`, `a-`, `-n`) gets 206 with
  `Content-Range`. A start at or past the end gets 416 with `bytes */size`.
  Several ranges, malformed ranges and other units get 200 with the whole
  file, as RFC 9110 allows; this avoids multipart/byteranges.
  `If-None-Match` gives 304. `If-Range` honours the range only on a strong
  ETag match: a date is ignored, because a file can change twice within a
  second.
- **`GET .../zip?path=/folder&names=a/b`**: the folder's contents, or the named
  entries in it (names never contain `/`, so the list needs no other
  escaping). One recursive query (`Database::subtree`) lists everything below,
  parents first. The `zip` crate (9.10, default features off) runs in stream
  mode on a blocking thread: entries are stored, not compressed, and each has
  a data descriptor, with zip64 for entries from 4 GiB. Output goes through a
  channel of 4 × 1 MiB pieces, so memory stays bounded and the thread stops
  when the client disconnects. Empty folders are directory entries. Times are
  UTC (zip has no time zone). The zip is named after the single named entry,
  the folder, or the library at the root. No temporary file is used and no
  Content-Length is sent.
- **UI**: a file's name downloads it (`<a download rel="external">`, so the
  router leaves it alone). Rows and the details panel have a Download action;
  for folders it gives the zip.
- **Measured** (1 GiB of random data through the release server with curl, page
  cache hot):
  - one download: 2.1 GiB/s;
  - zip: 2.4 GiB/s;
  - a plain `cat` of the same chunk files: 3.2 GiB/s.

  So a download reaches 67 % of a plain read with the cache hot. The target in
  ARCHITECTURE.md (80 % of a plain cold read) needs the page cache dropped,
  which needs root, so that measurement is part of the phase 12 benchmarks.
  `unzip -t` accepts the zip. Chunk contents are not re-hashed on download;
  bit rot is the job of a scrub, planned with GC.

## D-020 Rename, move and copy (2026-12-20)
- **Rename and move** are one `Database::move_entry`: the old row goes to
  `entry_history` with `valid_to` set to the change, and the live row gets
  its new parent and name. A folder's contents are untouched (their parent
  id doesn't change), so a move costs the same for any folder size.
  Renaming within the same folder fails on a taken name. Moving picks the
  first free "name (n).ext". Moving or renaming to where an entry already
  is does nothing and records no change.
- **Copy** is one statement: a recursive CTE collects the subtree, and a
  `MATERIALIZED` CTE draws one new id from `node_ids` per row. A self-join
  maps every old parent to its copy, and the copy's top row goes into the
  target under its free name. Copied files point at the same
  `file_versions`: no chunks or versions are copied. GC (phase 6) must
  count every entry and history row that references a version, not assume
  one entry per version.
- **Guards**: the target must be a live folder. A folder cannot go into
  itself or anything below it: one recursive walk up from the target. The
  root cannot be renamed, moved or copied.
- **Free names**: `EntryName::numbered` (larder-core) puts " (n)" before a
  file's last extension. Folders and names that only start with a dot get it
  at the end, and the stem is shortened to keep 255 bytes. The free number
  is picked after `begin_change`, whose library row lock keeps other changes
  in the library from taking it meanwhile.
- **UI**:
  - A row's "More" menu and the details panel offer Rename, Move and Copy.
  - Rename is a dialog with the name prefilled.
  - Move and Copy share one dialog and one server function
    (`transfer_entry`, mode "move" or "copy"). It shows a folder tree that
    loads each level when it is opened.
- **Measured**: copying a folder of 10,101 entries takes 106 ms, and moving
  it takes 59 ms (most of it resolving paths).

## D-021 Batch actions and large deletes (2026-12-20)
- **Batches are one change.** `move_entries`, `copy_entries` and
  `delete_entries` (larder-db) check every entry first, then run in one
  transaction under one `begin_change` ("Moved 3 items"). One bad entry
  (missing, or a folder into itself) fails the whole batch and records
  nothing. The single-entry versions call the batch ones, except a rename,
  which keeps its own path (it fails on a taken name instead of numbering).
- **The browser names entries, not ids**: a folder path plus `/`-separated
  names (names never contain `/`), the same form as `/zip?names=`.
- **New File** commits an empty file (no chunks) and fails on a taken name,
  like New Folder.
- **Selection UI**: a checkbox column with select-all. While anything is
  checked, the toolbar shows the count and total size and Download (one zip),
  Move, Copy and Delete. The selection clears when the folder changes or an
  action succeeds.
- **Deletes stay synchronous for now.** Deleting a folder of 100,101 entries
  took 2.9 s (about 35,000 rows a second), all in one statement. That is
  slow but within a request's time, and a background job needs the job
  runner that phase 6 brings for GC. Revisit there: folders of millions of
  entries would take tens of seconds.

## D-022 Retention (2026-12-20)
Decided with the user.
- **Trash**: deleted entries can be restored for 30 days; then they leave
  the history and their space is freed.
- **File history**: old versions are kept for one year. The version before
  the current one is always kept, however old. A library can be set to keep
  everything ("unlimited"). The setting is per library.
- **Snapshots** follow the same rule: a library can be browsed and restored
  as it was at any change within the kept period.
- **Why not unlimited by default**: most history is never used. Documents
  under 1 MiB are one chunk, so each version is a full copy (zstd from step
  6.4 makes text versions small, but Office files are zips and don't
  shrink). Large files only store changed chunks, so their versions are
  cheap anyway.

## D-023 Trash (2026-12-20)
- **No trash table.** The trash is derived from `entry_history` (D-003): an
  item is a history row whose node is not live, from the node's latest
  change, whose parent the same change did not also remove. So a deleted
  folder is one item, and a file deleted earlier from that folder is its
  own item.
- **Original folder**: walked up through the tree as it was just before the
  delete (rows that started before the change and ended with it or later),
  so it is right even if the folder was later moved or deleted.
- **Restore** puts back the item's subtree as that delete removed it, with
  the same node ids, as one change ("Restored \"x\""). The history rows stay
  as the record of the past. It goes into its old folder if that is live,
  else into the root, under a numbered name if its own is taken.
- **Measured** with a folder of 100,101 entries: listing the trash after
  deleting it took 49 ms, and restoring it took 1.4 s.
- Purging after 30 days comes with the job runner (6.5).

## D-024 File history (2026-12-20)
- **No version table of its own.** A file's versions come from its live row
  and its `entry_history` rows (same node id), ordered by change. Rows in a
  row with the same `file_version_id` are one version, so renames and moves
  don't show as versions. A version that is restored shows again, as of its
  restore. The time and author shown are the change's that made it current.
- **Overwriting keeps the node**: an upload to an existing file's path moves
  the old row to history and gives the node a new version (since 4.1), so
  history follows the file through renames and moves. A file deleted and
  uploaded again at the same path is a new node with its own history.
- **Downloads of earlier versions**: `GET .../download?path=&version=`. Only
  versions the file at that path has had are served; the ETag is the
  version's content hash as before.
- **Restore** makes an earlier version current as one change ("Restored an
  earlier version of \"x\""); the replaced version goes to history, so a
  restore can itself be undone. Restoring the current version does nothing.
- **UI**: a History page per file (`/library/:id/history?p=`), linked from
  the row's More menu and the details panel.

## D-025 Library snapshots (2026-12-20)
- **A snapshot is a change number.** The library after change `seq` is every
  row with `valid_from <= seq` that is live or has `valid_to > seq`; no
  snapshot is stored. Listing a folder of one is the live listing's query
  plus the same on `entry_history` (indexed by parent): 1,000 entries in
  about 6 ms next to 100,101 history rows.
- **The library's History page** lists its changes, newest first, 50 a page
  (`/library/:id/changes?before=`), each with "View snapshot"
  (`/library/:id/snapshot?at=&p=`). Downloads from a snapshot are the normal
  download and zip endpoints with `at=`.
- **Restoring an entry** is one change ("Restored \"x\" from a snapshot"):
  - a file that is live now gets its content back where it is now (moves
    since are kept); nothing happens if it is unchanged;
  - a file that is not live comes back with its node, so its history goes
    on, into the folder it was in if that is live, else the root, under a
    numbered name if taken (as the trash does, D-023);
  - a folder is copied from the snapshot with new nodes, as a copy is
    (D-020), into the same place; restoring it again gives "x (1)". Merging
    into a live folder was left out: what should win on each name is a
    question per file.
- **Restoring the library** is one change ("Restored the library to how it
  was after \"...\""). Live rows that started after `seq` and differ from the
  node's row then go to history (so new entries show in the trash); then the
  rows that were live then and aren't now come back with their nodes. Rows
  that are as they were are untouched, so a second restore changes nothing
  and makes no change. A live row that started at or before `seq` was live
  then too, so no other rows need comparing. Restoring 100,101 entries took
  0.68 s. A restore can be undone by restoring to the change before it.
- Retention (6.5) will hide snapshots whose versions are gone.

## D-026 Chunk compression (2026-12-20)
- **zstd level 3 per chunk**, through the `zstd` crate (the C library; `cc`
  is already built for `ring`). A chunk is kept compressed only if that
  saves at least 4 KiB and 1/16 of it; chunks of 4 KiB or less are never
  compressed.
- **Marked by the file name**: `chunks/ab/<id>` is the chunk as it is,
  `chunks/ab/<id>.zst` one zstd frame of it. Chunks written before stay
  readable. A header or a sniffed zstd magic number was rejected: an
  uploaded `.zst` file is incompressible, so it is stored raw, and would
  start with the magic number; a test checks it stays raw. Reads try the
  raw name first, then `.zst`; `contains`, `ids` and `remove` know both.
- **Compression happens before the writer queue**, on a blocking thread of
  the uploading request, so parallel uploads compress in parallel and the
  single writer thread (D-017) only writes.
- **Range reads** of a compressed chunk decode from its start up to the end
  of the range with a streaming decoder: memory stays at the range's size,
  and a 16 MiB chunk read in 4 MiB pieces decodes 40 MiB in all.
- Codec choice, on 4 MiB chunks of C headers (text) and noise, one core:

| Codec | Text compress | Text decompress | Text size | Noise compress |
|---|---|---|---|---|
| zstd (C) level 1 | 590 MiB/s | 2.0 GiB/s | 21 % | 4.5 GiB/s |
| zstd (C) level 3 | 534 MiB/s | 2.4 GiB/s | 18 % | 2.7 GiB/s |
| ruzstd 0.9 fastest (pure Rust) | 147 MiB/s | 0.5 GiB/s | 32 % | 90 MiB/s |
| lz4_flex | 805 MiB/s | 4.0 GiB/s | 32 % | 4.8 GiB/s |

  ruzstd's other levels were not implemented (it panicked). The C decoder
  reads ruzstd's frames, so a pure-Rust encoder in the WASM client stays
  possible if encrypted libraries (phase 7) want compression before
  encryption.
- Measured with `compress_bench` (256 MiB, warm cache for the reads) on the
  bcachefs SATA disk:

| Data | Stored | Encode | Write | Read whole | Read 4 MiB ranges | Space |
|---|---|---|---|---|---|---|
| text | raw | – | 416 MiB/s | 12.9 GiB/s | 14.0 GiB/s | 100 % |
| text | compressed | 525 MiB/s | 960 MiB/s | 2.3 GiB/s | 1.2 GiB/s | 19 % |
| noise | raw | – | 375 MiB/s | 18.7 GiB/s | 13.4 GiB/s | 100 % |
| noise | tried, kept raw | 3.2 GiB/s | 435 MiB/s | 25 GiB/s | 12.5 GiB/s | 100 % |

  Text writes go 2.3 times faster because less reaches the disk; noise is
  unchanged. Reads stay well above disk and network speeds.
- `chunks.size` stays the plain size. Showing the space a library really
  takes (6.5) will need the stored size.

## D-027 Retention, the job loop and GC (2026-12-20)
Carries out D-022.
- **Setting**: `libraries.history_days`, 365 by default, at least 30; NULL
  is "unlimited" and keeps everything, deleted entries too (migration 0004).
- **Cutoffs are change numbers**: the newest change older than 30 days (the
  trash) and the newest older than `history_days`. Rows are compared by the
  change that ended them (`valid_to`, newly indexed).
- **Trash purge**: every history row of a node that is not live and whose
  last row ended at or before the trash cutoff.
- **History pruning**: rows that ended at or before the history cutoff,
  except a trash item's last row and, for a live file, the latest row with a
  version other than the current one (the previous version is always kept).
- **Snapshots** are listed and served from the history cutoff on: the
  snapshot at the cutoff change is still whole, since every row live then
  ended later. Older changes are hidden, and asking for one is NotFound.
  Files deleted more than 30 days ago are gone from every snapshot, so the
  trash frees space after 30 days as decided. The `library_changes` rows
  themselves are kept: live rows still join them for their times.
- **Locking**: each library is pruned in one transaction holding its row
  lock (`FOR UPDATE`), so no change, restore or other pruning runs on it
  meanwhile.
- **Job loop**: `larder serve` runs maintenance a minute after startup, then
  hourly (`jobs.rs`); stopping mid-run loses nothing.
- Measured: purging 300,303 history rows (a 100,101-entry folder deleted
  three times, 40 days ago) took 0.5 s; with the GC sweep after it, 0.9 s.
- **GC sweep**, after retention in the same run:
  1. libraries deleted more than 30 days ago are purged (`purge_library`);
  2. file versions no live or history row refers to are deleted, with their
     chunk lists (copies share versions, so this is by reference, D-020);
     migration 0005 indexes `entries.file_version_id` for the foreign key's
     check;
  3. chunks no version uses, recorded longer ago than the grace period, are
     deleted 1,000 at a time: the rows are deleted (`FOR UPDATE SKIP
     LOCKED`), their files removed, then the transaction commits;
  4. chunk files with no row (a crash between the rename and the row) are
     removed if their mtime is older than the grace period.
  The server's grace period is 24 hours: an upload's chunks are unused until
  its file is committed.
- **Uploads against the sweep**: `record_chunk` now refreshes the row's
  `created_at` (and records `stored_size`), so a recorded chunk is safe from
  the sweep for the grace period, and a recording waits while a sweep holds
  the row. An upload that did not write the chunk file itself (the row or
  the file already existed) checks after recording that the file is still
  there, and writes it again if a sweep removed it in between. A commit
  that names chunks the client was told were present, and that a sweep
  removed meanwhile, fails cleanly (foreign key and library check): the
  client uploads again.
- **UI**: "History settings" in the library's details panel (and a row
  action) chooses one year or keep everything, and shows the space the
  library's chunk files take: what current files use and what only history
  uses, each chunk counted once, at its stored size (`stored_size`, else the
  plain size for chunks from before 6.5). The trash, file history and
  library history pages say what the library keeps.
- **Big deletes stay synchronous**: deleting 100,101 entries takes under a
  second (D-021), so the planned background delete was not needed.

## D-028 File viewer and inline content (2026-12-20)
- **File page** `/library/:id/file?p=`: a file's name opens it (it used to
  download; Download stays in the row, the menu, the details panel and the
  page). Previous and next files of the folder, History, Download, size
  and time. The viewer is chosen by extension (`larder_core::preview_kind`).
- **`GET /api/v1/libraries/{id}/view`**: the download endpoint's streaming,
  Range and ETag handling, but `inline`, with the type from an allowlist
  (`larder_core::inline_type`) and 415 for anything else. Every inline
  response has `nosniff`, `Cross-Origin-Resource-Policy: same-origin` and
  `Content-Security-Policy: sandbox; default-src 'none'; img-src 'self'
  data:; media-src 'self'; style-src 'unsafe-inline'`, so opened directly
  it is a script-less unique origin. HTML, SVG and XML are on the list only
  as `text/plain`: served as pages or images they could run scripts as the
  site. Downloads stay `attachment` with `application/octet-stream`.
- **Text and Markdown** are read on the server (the first 1 MiB; a NUL byte
  means "not text" and no preview) and sent in the server function's
  answer. Markdown is rendered by `pulldown-cmark` and put in the page as
  HTML, so the renderer makes it inert: raw HTML becomes text, link targets
  keep only relative URLs and http, https and mailto (else `#`), and images
  become links, so a document can't load anything from elsewhere.
- **Images, audio and video** use `<img>`, `<audio>` and `<video>` on the
  view endpoint; seeking uses the existing Range support.
- Gotcha (third time): a `#[server]` function `foo_bar` generates a struct
  `FooBar` in the same module, so the data it returns needs another name
  (`FileShown` for `file_preview`, `FileVersions`, `HistorySettings`).
- Gotcha: a link with `on:click=stop_propagation` is not seen by the
  router's click handler, so it does a full page load.

## D-029 PDFs use the browser's viewer, without a CSP (2026-12-20)
- Tested in Chromium 159 headless: an iframe on a PDF with any
  `Content-Security-Policy` (the D-028 sandbox, a strict one without
  `sandbox`, even `frame-ancestors 'self'` alone) never loads the built-in
  viewer. Headless shows only the viewer's frame, not page contents, with
  or without headers, so the e2e test checks the frame and the headers,
  not the rendering.
- The owner chose the browser's viewer over a bundled pdf.js (Apache-2.0,
  2-3 MB of JavaScript) and over rasterizing on the server. So `view`
  serves `application/pdf` inline with `nosniff` and CORP but no CSP; every
  other inline type keeps the D-028 sandbox. Current browsers run PDFs in
  an isolated viewer (Chromium's extension, Firefox's pdf.js, Safari's
  PDFKit), so a PDF's scripts can't reach Larder's origin; the remaining
  risk is old browsers or third-party PDF plugins.
- The file page shows a PDF in `<iframe class="preview-pdf">`.

## D-030 Thumbnails (2026-12-20)
- **Decoder**: the `image` crate 0.25 (MIT OR Apache-2.0), no default
  features, only `png`, `jpeg` (zune-jpeg), `gif`, `webp` and `bmp`. Only
  `larder-service` (server only) uses it, so the WASM build stays without it.
  `larder_core::has_thumbnail` lists those extensions; SVG is never
  rendered (D-028), AVIF has no pure-Rust decoder in `image`.
- **Made on demand** by `GET /api/v1/libraries/{id}/thumbnail?path=&size=`
  with `size` 64 (folder table) or 256 (details panel, grid). At most two
  are made at once (a semaphore); decoding stops at 16384 px a side or
  512 MiB, and files over 64 MiB are not decoded. EXIF orientation is
  applied. Images with transparency become PNG, others JPEG at quality 82;
  smaller images are not enlarged.
- **Cache**: `<data_dir>/thumbnails/<size>/<hh>/<content hash>`, written
  through `thumbnails/tmp` and a rename. The key is the version's content
  hash (BLAKE3 over its chunk ids), so copies and versions with equal
  content share one. Users only reach a thumbnail through a file they can
  read with that content, so sharing across libraries shows nothing new.
- **Undecodable images** (and images over 64 MiB) get an empty cache file
  (tried once) and a blank: a light grey square of the asked size, PNG,
  with `x-larder-thumbnail: none`. Not a 404, which every browser logs as
  an error; and not a transparent pixel over the file icon, which would
  need the icon under every thumbnail (showing through transparent ones)
  or an `onerror` handler (inline script, which a future CSP will forbid).
  Files that are not thumbnail types get 404; the page never asks for them.
- **HTTP**: ETag `"t<size>-<hash>"` with `If-None-Match` (304),
  `Cache-Control: private, max-age=86400`, nosniff, the D-028 sandbox CSP
  and CORP. The page adds `&t=<modified time>` to the URL, so a changed
  file gets a new URL and a day's caching is never stale.
- **Sweep**: after maintenance, the job loop lists the cached hashes and
  deletes those no file version has (`content_hashes_without_versions`,
  1000 at a time; migration 0006 indexes `file_versions.content_hash`). A
  thumbnail deleted just as a new version with that content appears is
  simply made again.
- `Services` has a `thumbnails: Thumbnails` handle (cache dir, semaphore).
- **Grid view** (7.3b): a List/Grid toggle in the folder toolbar. Tiles
  show the 256 px thumbnail (at most 120 px on screen, so sharp on 2x
  screens) or a large file or folder icon; the picture and name open the
  entry, the checkbox (shown on hover or when checked) checks it, the rest
  of the tile selects it for the details panel. Sorting follows the table's
  last choice. The choice is the `larder_view` cookie (a year, `SameSite=Lax`),
  read from the request when the server renders and from `document.cookie`
  when the browser hydrates, so both render the same view; localStorage
  would make the server render the table and the browser swap it.
- Gotcha: in a Leptos `view!`, an element's children are built before its
  own attributes, so clippy can call a `.clone()` in an attribute redundant
  when a child uses the value afterwards in the source.

## D-031 Access levels and library shares (2026-12-20)
- **One check**: `larder_core::Access` is `Read < ReadWrite < Owner`.
  Every service operation on a library starts with `library_with(...,
  needed)` (through `library`, `writable` or `owned`), which loads the
  library and the user's access in one query (`Database::library_access`).
  No access at all is `LibraryNotFound` (404), so ids can't be probed;
  too little is `ReadOnly` or `OwnerOnly` (403).
- **What needs what**: reading (listing, downloads, zips, previews,
  thumbnails, file history, changes, snapshots, the trash, space used) is
  `Read`. Changing contents (uploads and chunk checks, create, rename,
  move, copy, delete, restoring trash items, snapshot entries and file
  versions) is `ReadWrite`. Renaming or deleting the library, history
  settings, restoring the whole library and sharing are `Owner`.
- **Storage**: `library_shares (library_id, user_id, permission 'r'|'rw')`.
  PLAN.md 8.1 imagined one table for every kind of share; groups (8.2) and
  folders (8.3) get their own tables instead, so each keeps simple keys
  and foreign keys, and the access query unions them.
- **Choosing people**: `find_users` matches the start of a username or
  display name (case-insensitive, `%` and `_` taken literally), at most 10,
  never the asker; the Share dialog offers them in a `<datalist>` as the
  owner types. Sharing names the user by username; sharing with yourself
  or an unknown name is a 400.
- **Interface**: `LibraryInfo.access` (`"r"`, `"rw"`, `"owner"`) and
  `owner` (who shared it). Read-only users see no Upload, New, Rename,
  Move, Copy, Delete or Restore, and dropping files does nothing (the
  page still takes the drop, so the browser doesn't open the file);
  "Restore library" is shown to owners only. The server refuses either way.
  "Shared with me" (`/shared`) lists libraries with who shared them and
  the permission.

## D-032 Groups (2026-12-20)
- **Roles** (`larder_core::GroupRole`, with the rules as methods): any
  user may create a group and is its one owner (a partial unique index).
  Admins add members and remove plain members; only the owner makes or
  unmakes admins, removes admins, renames and deletes the group. The owner
  can't leave (delete instead; handing a group over is not offered yet).
  No one removes themselves except by leaving.
- **Names**: trimmed, 1-80 characters, no control characters, unique
  whatever their case (an index on `lower(name)`), so a name picks one
  group.
- **Privacy**: a group is "not found" to non-members; its members and
  libraries are shown to members only.
- **Sharing**: `group_library_shares (library_id, group_id, permission)`.
  The library's owner shares it with a group they are in (others are
  `NoSuchGroup`, 400). The access check takes the best of the user's own
  share and their groups' (`max` over a union; `'rw'` sorts after `'r'`).
  Deleting a group or leaving it ends the access at once.
- **Pages**: "Groups" (`/groups`) lists the user's groups with their role
  and member count; a group's page (`/groups/:id`, under `/groups` so the
  sidebar marks it) lists its libraries and members, with the actions the
  user's role allows (mirrored in `groups_api` for the interface; the
  server decides). "Shared with me" stays for direct shares; group
  libraries are on the group's page, as in Seafile. The Share dialog has a
  group row (the owner's groups) next to the user row, and lists group
  shares with their permission.

## D-033 Folder shares (2026-12-20)
- **Table** `folder_shares (id uuid, library_id, node_id, user_id | group_id,
  permission)`: exactly one recipient, one share per folder and recipient
  (two partial unique indexes). The share names the folder's node, so
  moving or renaming the folder keeps it; while the folder is deleted the
  share leads nowhere (and comes back with a restore).
- **Addressing**: the share's id stands in for a library id (it has the
  `LibraryId` type), so every page, server function and HTTP endpoint
  works on a shared folder unchanged. The service resolves an id to a
  `Scope` (library, access, root path): a library id gives the root, a
  share id the folder; then every path the user gives is joined below the
  scope's root, so nothing outside it can be named (names can't be `..`).
  The scope's root can't be renamed, moved or deleted (`IsRoot`).
- **Whole-library things** (trash, library history, snapshots, space)
  refuse a folder scope (`WholeLibraryOnly`, 403): they show the whole
  library. A file's own history works inside the share.
- **Who shares**: the library's owner, from the folder's "More" menu (not
  the root: share the library). Recipients can't share further. A group
  must have the owner as a member, as for libraries.
- **Where it shows**: direct folder shares in "Shared with me" with a
  folder icon; group folder shares on the group's page. The Share dialog
  is the library's, with a `path` (the server functions take `/` for the
  whole library).

## D-034 Shared with all and Share Admin (2026-12-20)
- **Shared with all**: `library_public_shares (library_id, permission)`,
  whole libraries only (folders go to users or groups). Only the owner
  sets it, in the Share dialog's "Everyone on this server" select (not
  shared, read-only, read-write). The access check takes the best of the
  user's own share, their groups' and this one. Every user sees such
  libraries on "Shared with all" (not their own), not in "Shared with me".
- **Share Admin** (`/share-admin`) lists everything the user has shared,
  in one query over the four share tables: library shares to users,
  groups and everyone, then each folder's. Each row changes its
  permission or removes it in place. A share of a deleted folder stays
  listed (without a link or a permission choice) so it can be removed;
  it would come back with the folder.
- Phase 8 is done: groups, library and folder shares to users, groups and
  everyone, all through one access check (`Scope`).

## D-035 Share links (2026-12-20)
- **What a link is**: a row in `share_links` (token, library, `scope_id`,
  node, maker, kind, optional Argon2id password hash and expiry, view and
  download counts). The token is 128 random bits as 32 hex digits, in the
  URL (`/d/<token>`) and stored as is, so the maker can see the link again.
- **Acting as the maker**: opening a link resolves it to the maker, the
  scope they made it through (their library, or the folder share they
  used) and the item's path inside that scope; the public pages and
  endpoints then call the ordinary service functions as the maker. So a
  link reaches exactly what its maker can still read: it stops when the
  maker loses access, the item is deleted (it comes back with a restore),
  or the item leaves the maker's scope. It follows moves and renames (it
  names the node).
- **Who makes links**: the owner or anyone with read-write access, within
  their scope. One download link per maker and item; delete it to make
  another. Only the maker deletes it (owners get the management page in
  9.4).
- **Passwords**: 8 to 1024 characters, hashed like account passwords. The
  right password sets a cookie `larder_link_<token>` for a day whose value
  is a keyed BLAKE3 hash of the token under a key derived from the
  password hash: it can't be made without the database, it is per link,
  and changing the password ends it. Comparison is constant-time.
- **Expiry**: 1 to 3650 days, or never. An expired link answers 410 and
  its page says it expired; unknown, deleted and unreachable links all say
  "doesn't exist or was removed" (404), so visitors learn nothing more.
- **Endpoints**: `/api/v1/links/{token}/download` and `/view` need no
  session (the link is the permission), with the same range, ETag,
  allowlist and sandbox handling as the signed-in ones (`send_file` is
  shared). A download counts unless it continues one (`Range`); a page
  load counts a view. `/d/` is a public path; the page asks for the
  password, then shows the file with its preview and a Download button.
- **Making one**: "Share link" in a file's menu (read-write users) opens a
  dialog with optional password and expiry, then the full link with Copy,
  its expiry, password state and counts, and Delete.

## D-036 Folder links (2026-12-20)
- A download link to a folder opens at `/d/<token>`; `?p=` is a path
  inside the folder. Every path a visitor gives is joined below the
  link's folder (names can't be `..`, so nothing above can be named) and
  then below the maker's scope, as for any request.
- The page lists folders then files by name, each with Download (a zip for
  folders); "Download all" zips the folder being shown. A file inside
  opens with its preview and breadcrumbs back up the link.
- Endpoints: `/api/v1/links/{token}/download` and `/view` take `?path=`
  inside a folder link (a file link has nothing below it: 404);
  `/api/v1/links/{token}/zip?path=&names=` zips, like the signed-in zip
  (`send_zip` is shared). Each zip counts as a download; a view is
  counted when the link's own folder is opened, not each subfolder.
- "Share link" is in folders' menus too.

## D-037 Upload links (2026-12-20)
- A folder's upload link (`kind = 'upload'` in `share_links`) opens at
  `/u/<token>` (public, like `/d/`): a drop zone and file picker, nothing
  of the folder's contents. Folders offer both a download and an upload
  link in their "Share link" dialog; files only a download link.
- Files go one at a time as a plain streamed `PUT
  /api/v1/links/{token}/upload?name=` (the browser streams the `File`;
  the server chunks it like any streamed upload, as the link's maker). Only
  names, no paths: the file lands in the link's folder itself.
- **Nothing is replaced**: `commit_file` takes `SaveAs::NewFile`, which
  picks the first free "name (n).ext" inside the same transaction and
  library lock as the commit, so two visitors can't race into one name.
  The page shows "Uploaded as …" when the name changed.
- The kinds are kept apart: download endpoints answer 404 for upload links
  and the upload endpoint 404 for download links. Upload links count
  visits only.
- Same rules as download links otherwise: password, expiry, acting as the
  maker (who needs write access when uploading, so a maker who lost it
  stops the link).

## D-038 Wrong-password limits and link management (2026-12-20)
- Wrong passwords for logging in and for share links are counted in
  memory (`larder_service::Attempts`, in `Services`) per target
  (`login:<username>` or `link:<token>`) and client address, and per
  address over all targets. After 10 failures against one target, or 50
  from one address, within 15 minutes, further tries are refused (even
  with the right password) until the window from the first failure ends;
  the right password clears that target's count. Others are not locked
  out of an account by someone else's guessing.
- Memory, not the database: no writes on the login path, nothing to
  clean up; a restart forgets the counts, which is acceptable for slowing
  guessing. Old counters are swept when there are 10,000.
- The client address is the TCP peer (`ConnectInfo`), or with
  `trust_proxy` (`LARDER_TRUST_PROXY`) the last `X-Forwarded-For` entry,
  the one the proxy itself added. The session middleware records it in
  the request as `ClientAddress`; server functions read it from the
  request parts.
- Share Admin gains a Links section: each link with its item (as the
  maker reaches it, or "a deleted or unreachable item"), kind, expiry and
  counts; Copy and Delete stay visible (a short list, unlike file rows).

## D-039 Encrypted libraries: keys, sealing and unlocking (2026-12-20)
Refines D-007 for phase 10.
- `larder-crypto` holds all of it, pure (callers pass salts, nonces and
  new keys from `crypto.getRandomValues`), built natively and for WASM,
  with known-answer tests so stored data stays readable.
- Password → Argon2id (64 MiB, 3 passes, 1 lane by default; the costs are
  stored per library, accepted 19 MiB to 1 GiB, 2 to 16 passes) → a key
  that wraps the random 32-byte library key with XChaCha20-Poly1305
  (`library_keys.wrapped_key`, 72 bytes). Wrong passwords fail the tag;
  there is no separate check value to guess against offline.
- `key_check` = a BLAKE3-derived fingerprint of the library key: a new
  password must present the same one, so a faulty browser can't wrap a
  different key and lose the library. It reveals nothing about the key.
- Subkeys come from the library key by BLAKE3 `derive_key`, one per use
  (chunk nonce, chunk seal, name seal, name hash).
- **Chunks are sealed deterministically** (SIV-style): the nonce is the
  keyed BLAKE3 of the plaintext. Equal chunks in a library seal to equal
  bytes, so the store keeps addressing chunks by the plain BLAKE3 of what
  it holds (and can still check uploads) while dedup works inside the
  library only and plaintext hashes never leave the browser. This replaces
  D-007's "chunk ids are keyed BLAKE3" with the same guarantees.
- Names: random nonce, ISO/IEC 7816-4 padding to 16-byte blocks, keyed
  BLAKE3 hash of the exact name for lookups (names aren't normalised, as
  in plaintext libraries).
- Library names stay plaintext (lists, shares and Share Admin show them).
- Unlocked keys live in `sessionStorage` (the tab), or with "Remember this
  device" in `localStorage`; logging out removes every stored key. The
  "Lock" button forgets one.
- The server refuses every path operation on an encrypted library
  (`Scope::real` fails with `FilesError::Encrypted`, 409) until the
  encrypted routes of steps 10.2 to 10.4 replace them; the listing is empty
  and the page shows the lock or unlocked state.

## D-040 Encrypted names: hash-named entries and a sealed-name dictionary (2026-12-20)
Refines D-007's two columns per entry.
- An encrypted library's entries are named by the hex keyed hash of their
  name (64 lowercase hex digits, a valid `EntryName`). Every existing tree
  operation (lookups, uniqueness, move, delete, trash, history, snapshots)
  works on those names unchanged; paths in URLs and requests carry hashes
  only, so plaintext names never reach the server or its logs.
- `sealed_names (library, name_hash, sealed)` holds one sealed copy of each
  name ever used in the library. Equal names have equal hashes, so one
  copy serves live entries, trash and history, and no tree code had to
  carry a second column. The first sealing of a hash stays; later ones are
  ignored.
- The browser opens each sealed name and recomputes its hash: a name that
  doesn't match (damaged, or swapped by the server) shows as "(unreadable
  name)". Name rules are checked in the browser.
- The server enforces the form: `Scope::real` refuses any non-hash name in
  an encrypted library (new folders, renames, upload targets included),
  and `free_name` never numbers a name there (a taken name fails instead of
  becoming "hash (1)").
- Change descriptions name entries by hash; the browser can show them
  decrypted (step 10.5). Contents stay closed (`Scope::plain`: downloads,
  zips, previews, thumbnails, links, plaintext uploads).
- Small leaks accepted: the number of distinct names ever used, the tree's
  shape, sizes and times (as D-007 says).
- In the app, `LibraryPage`'s listing stops following the path once a
  library is known to be encrypted; the encrypted view loads its folders
  itself (otherwise every folder change rebuilt it, closing dialogs).

## D-041 Encrypted upload (2026-12-20)
- The upload worker gets the library key (hex) in each job of an
  encrypted library and uses `SealingChunker` (larder-wasm): the same
  FastCDC chunks of the plaintext, each sealed deterministically (D-039);
  a chunk's id is the plain BLAKE3 of its sealed bytes, so the chunk API,
  its id check, `chunks/needed` and dedup work unchanged. The sealed bytes
  come from WASM memory instead of file slices.
- Before queueing, the page hashes every name on the items' paths, stores
  the sealed names in one request (`keep_sealed_names`), and queues the
  jobs on hash paths; the panel shows the real names. If the names can't
  be stored, every item is listed as failed and nothing is sent.
- The server can't tell sealed bytes from plaintext, so it relies on the
  browser here; it does refuse what would make it handle plaintext: the
  streamed upload (`PUT .../upload`, server-side chunking) and plaintext
  names (409).
- Chunk boundaries (plaintext chunk sizes plus 40 bytes) are visible to
  the server, as sizes are (D-007).
- For now file sizes are the stored ones (each chunk adds 40 bytes);
  step 10.4 shows the plaintext size when it lists the chunks to decrypt.

## D-042 Encrypted download and preview (2026-12-20)
- Two API routes, for encrypted libraries only (404 otherwise):
  `GET .../sealed/chunks?path=` gives the current version, its stored size
  and where each sealed chunk starts; `GET .../sealed?path=&version=`
  streams the stored bytes of that version (ranges and ETag as for
  downloads, D-019). Pinning the version keeps the list and the bytes in
  step if the file changes in between.
- The page reads the stream, cuts it at the chunk boundaries and opens
  each chunk with the library key; a chunk that doesn't open fails the
  whole file ("damaged or was changed"), so nothing unauthenticated is
  ever shown or saved.
- Saving: files over 256 MiB go through `showSaveFilePicker` and are
  written chunk by chunk where the browser has it (Chromium); otherwise
  the file is built as a `Blob` in memory and saved through a download
  link. Browsers without the picker therefore need the file's size in
  memory; a service-worker stream can lift that later if it matters.
- Preview, up to 100 MiB, from a `Blob` URL: images, audio, video, PDF
  (browser viewer, D-029) and text (Markdown shown as text). Pages carry
  no CSP, so `blob:` URLs load; the preview never runs the content as
  HTML.
- Listings show the plaintext size: stored size less 40 bytes per chunk
  (`plain_sizes`, one count query per listing).

## D-043 Encrypted folder downloads (2026-12-20)
- A folder of an encrypted library downloads as a zip built in the
  browser: the server fn `sealed_tree` gives every entry under the folder
  (name-hash paths, plaintext sizes) and their sealed names; the page
  opens the names, then fetches and decrypts the files one after another
  (D-042) and writes the zip as it goes, to a picked file over 256 MiB
  where the browser offers one, else to memory.
- The zip writer (larder-app `zip_stream`) is a small format-only module
  of our own: entries stored, not compressed (most large files are
  compressed already, and it keeps memory flat), CRC and sizes in data
  descriptors after each file, zip64 sizes in every file header and zip64
  end records when there are 65535 or more entries or offsets pass 4 GiB;
  UTF-8 names, Unix modes, DOS times in UTC. The `zip` crate reads its
  output back in tests.
- Names in the zip: a name that doesn't open (or verify) is written as its
  hash; `/`, `\`, `.` and `..` can't appear as path parts, so nothing
  unpacks outside the folder.
- The library root has no zip yet (no row to click); one file failing
  fails the whole zip.

## D-044 Sharing encrypted libraries (2026-12-20)
- Library and folder shares work as for plain libraries (D-031, D-033);
  the server already gives the wrapped key to anyone with read access, so
  recipients unlock with the library's password, which the owner passes on
  outside Larder. The key is kept under the id the recipient opened (the
  library's, or the folder share's).
- Links stay off for encrypted libraries (the owner's choice): the folder
  view offers none and the service refuses them (D-040).
- Owners share folders from the encrypted folder view (a Share row
  action); the share dialog takes the folder's opened name for its title.
- A folder share's name is its name hash. Wherever it shows outside the
  folder view (Shared with me, the view's title and first crumb, Share
  Admin paths) `SealedText` swaps each hash for its name, opened with a
  key this browser holds, else "Encrypted folder"; the server fn
  `sealed_names_of` gives the sealed names. It is used for encrypted
  libraries only, so plain names that look like hashes stay as they are.
- A recipient who knows the password can read the whole library's sealed
  names dictionary but no entries outside the share: names of other
  folders are no more than they could learn from the owner anyway.

## D-045 Moving and copying in encrypted libraries (2026-12-20)
- Move and Copy use the same server fn as plain libraries
  (`transfer_entries`): entries are named by hashes, so moving needs no
  re-encryption, and a copy shares the sealed chunks (same library key).
- The folder picker has a sealed mode: each level comes from
  `sealed_folder`, names are opened with the key in this browser and
  sorted by them; paths stay hashes. Its dialog title shows opened names.
- A copy into a folder that has the name already is refused rather than
  numbered ("name (1)" can't be made without the key: D-040).
- Rows of the encrypted view show Download and a "More" menu (Share, Move,
  Copy, Rename, Delete), as plain rows keep their actions in a menu.

## D-046 Encrypted trash, history and snapshots (2026-12-20)
- These pages take the same server fns as for plain libraries; the server
  returns name hashes, which the page opens. `SealedText` replaces every
  64-hex token between non-alphanumeric characters, so it works for
  names, paths and change descriptions (`Created folder "<hash>"`) alike.
- One name cache per library and page (`NameBook`, in the browser): every
  `SealedText` registers its hashes and one request (per 10000) fetches the
  sealed names after the current tick; names are verified against their
  hashes as everywhere (D-040), and the cache is cleared when the library
  is locked or the user logs out. Without the key a name shows as
  "(encrypted name)".
- Sizes before sealing in file history and snapshots (`plain_sizes`); the
  trash shows none for encrypted libraries.
- File history downloads old versions decrypted in the browser
  (`GET .../sealed?version=`, D-042). Snapshots can be browsed and
  restored, entry by entry or whole; downloading from them (files and
  "Download all") was left out here and added in D-069.
- The encrypted folder view links to History and Trash (whole libraries
  only, as D-033) and offers History in file rows' menus.

## D-047 Administering users (2026-12-20)
- The owner's choices for phase 11 (PLAN.md): quotas count current files
  of owned libraries at listed sizes; no quota until an admin sets one;
  deleting a user transfers or deletes their libraries; admins see
  metadata only.
- An admin area at `/admin/users`, linked from the user menu for admins;
  its server fns check the role (`AdminError::NotAdmin` otherwise).
- Users: add (as `larder admin create-user` does), reset password (ends
  all of their sessions), make admin or member, set quota, delete. The
  last administrator can't be made a member or deleted: the admin rows are
  locked (`FOR UPDATE`) while checking, so two changes can't both pass.
  Admins can't delete themselves.
- Quotas are `users.quota_bytes` (NULL: none). The dialog takes sizes such
  as "10 GiB"; KB/MB/GB/TB mean the binary units the interface shows.
  Usage is computed on demand: current files of live owned libraries,
  less 40 bytes per chunk in encrypted ones (D-042). Enforcement is step
  11.2.
- Deleting with an heir moves every library (deleted ones too) to the heir
  in one transaction; a live library whose name the heir uses becomes
  "Name (from user)" (numbered, shortened to fit 255 bytes); shares of
  those libraries with the heir go. Deleting without one marks and purges
  the user's libraries at once (no 30-day wait: the admin chose to delete
  them), then the user; chunk GC frees the space later. Either way the
  user's links go (links act as their maker, D-035), as do their shares
  and memberships (cascades); authorship in history becomes empty.

## D-048 Enforcing quotas (2026-12-20)
- A user's quota (D-047) bounds the current files of the libraries they
  own, at listed sizes. Whoever writes (a share member, a link upload),
  the library owner's quota counts.
- Checked before the change, in the service: a commit adds the new
  version's listed size less the version it replaces (chunk sizes from
  the `chunks` table, less 40 bytes each in encrypted libraries); a copy
  adds the listed size of the copied subtrees. A restore's size is not
  known beforehand, so restores (trash, snapshot, library, file version)
  are refused only while the owner is at or past the quota, and may go
  past it. Checks are not serialised: changes made at the same moment can
  together go a little past the quota. Deleting frees room at once
  (trash doesn't count).
- `FilesError::QuotaExceeded`, 413 in the API; the upload panel shows the
  message.
- Users with a quota see "X of Y used" in the user menu; usage is
  computed only for them.

## D-049 Administering libraries and storage (2026-12-20)
- An "Admin" section in the side nav for administrators: Users, Libraries,
  Storage (`/admin/users`, `/admin/libraries`, `/admin/storage`).
- Libraries: every live library with owner, encrypted or not, current
  file count and size (listed sizes) and last change; metadata only, no
  way into the files (D-047).
- Transfer gives a library to another user in one transaction. A name the
  new owner already uses becomes "Name (from <former owner>)", as when a
  deleted user's libraries go to an heir; the new owner's own shares of it
  go; the former owner's links to it go too, since links act as their
  maker (D-035), who has lost the library. Encrypted libraries keep their
  password: the new owner needs it from someone.
- Delete marks the library deleted as its owner would; maintenance purges
  it after the 30-day trash period.
- Storage: chunk files on disk (stored bytes and count); current files of
  live libraries (copies counted each); all versions kept, history and
  trash included, each once (what the store would hold without
  deduplication); saved by deduplication = versions' bytes - chunks'
  bytes; saved by compression = chunks' bytes - stored bytes; both shown
  as at least 0 (unused chunks wait for maintenance). Computed on demand
  with one query.

## D-050 Favorites (2026-12-20)
- A star beside the name of every file and folder (list view, plain and
  encrypted libraries) and every library (My Libraries, Shared with me,
  Shared with all) adds it to the user's favorites; it changes at once
  and goes back if saving fails. Unset stars show on hover only. The grid
  view has none yet.
- Table `favorites (user, scope, node, library)`: the scope is what the
  user reached the item through, a library or a folder share, as for
  links (D-035), so a star follows its item through renames and moves.
  A library's star is its scope's root node.
- "Favorites" in the side nav lists what the user can still reach, newest
  first: name, location (scope name and folder), when starred. Items in
  the trash, moved out of a shared folder, or no longer shared are left
  out but keep their row: restored or shared again, they come back.
  Deleting the user or the library removes the rows.
- Encrypted libraries: names in the list are opened in the browser
  (`SealedText`); a starred encrypted file links to its folder, which can
  decrypt it.

## D-051 End-to-end benchmarks (2026-12-20)
`tests/bench.rs` in larder-e2e (ignored; AGENTS.md has the command) runs the
release binary on a throwaway database, logs in over loopback HTTP and
measures what the targets name. The store is on `target/bench-work`
(bcachefs over three SATA SSDs, shared with other work); PostgreSQL runs in
its container on the same array. First results, and on tmpfs for
comparison (database still on the array):

| What | Disk | tmpfs | Target |
|---|---|---|---|
| plain file write + fsync (baseline) | 586 MiB/s | 4152 MiB/s | |
| 1 GiB streamed upload | 129 MiB/s (22 %) | 858 MiB/s (21 %) | 80 % of plain: missed |
| 1 GiB download, cached | 6163 MiB/s (63 % of a cached read) | 4623 MiB/s | 80 % of plain: missed, but far past any network |
| 10,000 × 16 KiB uploads, 16 at a time | 32 files/s | 68 files/s | one transaction per batch: missed |
| listing 10,000 entries, request to last byte | 19 ms | 21 ms | under 50 ms: met |
| rename / move a 10,000-file folder | 12 / 15 ms | 14 / 8 ms | constant: met |

- **Small files.** Each file is its own commit, and every commit of a
  library updates the library's row (`begin_change`), so commits of one
  library run one after another, each waiting for the WAL flush
  (`fdatasync` on the array): the rate is that of serial commits, whatever
  the concurrency, on disk or tmpfs alike. Fix (step 12.1b): commit many
  files as one change, through a batch commit the upload worker uses.
- **Large upload.** A fifth of the disk's rate, on tmpfs too, so not the
  disk: the server-side pipeline (chunking, one database row per chunk,
  chunk batches) is the limit. Recorded for now; the browser upload path
  (chunks hashed in the browser, several in flight) is what people use and
  is measured separately when 12.1b is done.
- The 1.3 store benchmarks (D-013) measured the store alone; these include
  HTTP, the database and the server, so they are the ones the targets
  should be judged by from now on.

## D-052 Group commit of uploaded files (2026-12-21)
- `Database::commit_file` no longer commits by itself: it queues the
  commit by library and author (`commit_queue.rs`). A task per queue
  commits the first at once and whatever arrived meanwhile together, as one
  change ("Saved "a" and N more files") in one transaction, up to 1,000
  files. No call waits for others, so a lone upload is not slower.
- Each file of a batch is in a savepoint: one that fails (a folder has the
  name, chunks missing) is left out with its own error; the others go in.
  If the transaction itself fails, each is committed on its own. Two
  versions of one path never share a change (`valid_from < valid_to`):
  the second waits for the next batch.
- The upload worker runs four files at once (it ran one), so a folder of
  small files reaches the server concurrently and is committed in groups.
- Measured with the D-051 benchmark (10,000 × 16 KiB, 16 at a time): 32
  files/s before; 84 to 175 files/s after, on a disk shared with other
  work (its plain read rate varied from 969 to 3370 MiB/s between the
  runs). Still far from "one transaction per batch" of a whole upload: each
  file's chunk is still its own store batch and database row. Recorded;
  the next gain would be batching `needed`/chunk PUTs across files in the
  worker.

## D-053 Security review (2026-12-21)
Went through authentication, sessions and CSRF, authorization of routes and
server functions, names and paths, uploads and quotas, response headers,
rate limits, logs and dependencies.

Found sound, unchanged:
- Login verifies a dummy hash for unknown users (no timing difference),
  answers the same for both, and is rate limited (D-036); passwords are
  Argon2id; sessions are random tokens stored hashed, cookie `HttpOnly`,
  `SameSite=Lax`, `Secure` over HTTPS; logout and every change is a POST.
- CSRF: non-safe requests need a same-origin `Origin` (or no cross-site
  `Sec-Fetch-Site`), D-014.
- Every server function calls `signed_in()` except login, logout,
  `current_user` and the two link functions, which a link token
  authorizes; every API route but links takes `SignedIn`; admin functions
  check the role in the service; libraries and shares check access in
  `scope`/`owned`.
- Names refuse `.`, `..`, `/` and control characters, and never reach the
  filesystem (chunks are stored by hash); assets refuse `..` and `\`.
- Served files: attachments by default; inline views get nosniff and the
  sandbox CSP (D-028), PDFs excepted (D-029).
- Encrypted libraries: the server never sees keys or plaintext (D-039).

Fixed:
- **Headers on every response** (`security_headers.rs`), unless the
  handler set them: `X-Frame-Options: SAMEORIGIN` (pages could be framed
  by other sites: clickjacking), `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: same-origin` (link pages' URLs hold their token and
  would go to other sites as the referrer); pages (text/html) also get
  `frame-ancestors 'self'; object-src 'none'; base-uri 'self';
  form-action 'self'`. Scripts weren't limited here: hydration uses inline
  scripts; a nonce-based `script-src` came later (D-070).
- **Quota while streaming**: streamed and link uploads stored every
  chunk before the quota check at commit, so an upload link could fill the
  disk. They now stop at the first piece past the owner's remaining room
  (`quota::room`); the commit still checks exactly.
- **Link tokens out of logs**: the rejected-cross-origin warning logged the
  path, which holds a link token for `/api/v1/links/…`; it is redacted.

Dependencies: `cargo audit` (cargo-audit 0.23, 1,667 advisories) finds no
vulnerability; one warning, `paste` unmaintained (RUSTSEC-2024-0436), a
compile-time macro Leptos uses: accepted.

## D-055 Install and operations docs (2026-12-21)
- `docs/INSTALL.md`: database and role, system user and directories,
  configuration (secrets in a root-only environment file or a 0640 config),
  the first administrator (`admin create-user --admin`, with `systemd-run`
  when the URL is in the environment file), the service, reverse proxy
  (Caddy, nginx with unbuffered unlimited bodies and long timeouts),
  upgrades (migrations at start; no downgrade but from a backup).
- `dist/larder.service`: runs as `larder` in `/var/lib/larder`, hardened
  (`ProtectSystem=strict` with only the data directory writable, no
  capabilities, `MemoryDenyWriteExecute`, address families limited).
- `docs/BACKUP.md`: the database dump first, then the chunk directory, so a
  live backup has every chunk its dump names (chunks are written before
  their rows and never change; maintenance removes only chunks nothing
  uses, so at worst a version being pruned that hour). Thumbnails and
  `tmp` are left out.
- Tried end to end on the dev database: a live installation with a 20 MiB
  file was dumped (`pg_dump -Fc`) and its chunks copied with rsync, then
  restored into a new database and data directory (`pg_restore
  --no-owner`); the file downloaded identical.

## D-054 Static release build (2026-12-21)
- The owner chose a static musl binary, and nothing published yet.
- `scripts/release.sh`: cargo-leptos builds the site only
  (`--frontend-only`, release, precompressed), then cargo builds
  `larder` for `x86_64-unknown-linux-musl` with `musl-gcc` for the C parts
  (ring, mimalloc); the script checks `--version` and that the result is
  static. Needs the `rust-musl` and `musl` packages (this machine's Rust is
  the distribution's, without rustup).
- musl builds use mimalloc as the global allocator (musl's own is slow
  with many threads); glibc builds keep the system allocator.
- Release profile: fat LTO, one codegen unit, and now `strip = true`.
  Result: a 36 MiB static-pie binary, `larder 0.1.0` (the CLI is now named
  `larder`, not after the package).
- Checked by copying the binary alone into an empty directory and running
  the e2e suite against it (`LARDER_BIN`): 23 of 23, four times. The D-051
  benchmark against it matches the glibc build (108 small files/s on the
  shared disk; listing 20 ms; rename and move 7-8 ms).
- Found meanwhile: `share_with_all_and_share_admin` could log out while
  Share Admin refetched its list, which then answered 500 for want of a
  session; the test now checks the saved permission after a reload (its
  old check passed trivially), which also lets the request finish.

## D-056 Phone and narrow-window layout (2026-12-21)
- Up to 900 px wide (phones, upright tablets, half-screen windows) the
  side nav is a drawer: a menu button in the top bar opens it, the page
  beside it or going to a page closes it (`aria-expanded`, `aria-controls`).
- Title bars wrap: the title keeps its width and the toolbar moves under
  it instead of squeezing the title to a word per line.
- Every table stacks with the same CSS and no markup change: each row is a
  line of checkbox, icon, name and size, then the row's actions on a line of
  their own, always visible. Lists of files drop the time; history tables
  keep it (no icon column) and drop their header.
- No `hover: none` rule: headless Chromium reports itself as a touch device,
  and the width rule already covers phones. On wide touch screens, tapping
  a row selects it, which shows its actions and star.
- The name column's minimum width was on the second cell, which in tables
  with checkboxes is the icon: the 180 px gap between icons and names on
  desktop. It now applies to the cell after the icon.
- e2e: the harness opens a 1280 by 800 window (Chromium's default was
  800 by 600, which hid the overflow); `phone_layout` checks the drawer,
  that nothing sticks out at 390 and 820 px or on desktop, and that row
  actions show without hovering.

## D-057 Polish batch (2026-12-21)
From the headless tour (phase 13):
- Not found: a GET for HTML that no route or embedded asset answers gets the
  app's "Page not found" card with status 404 (the router's fallback
  renders the app); other misses (assets, API) stay a bare 404. Signed-out
  visitors are still sent to the login page first.
- File icons by kind, from the name's extension: image, video, audio, PDF,
  archive, spreadsheet, document, slides, text and code, or a plain page
  (`FileKind`, `data-kind` on the icon). Sealed names show the plain page.
- Delete dialogs: files and folders say they stay in the trash for 30
  days; libraries say it can't be undone (deleted libraries are purged
  later, with no way back in the interface); every delete button is red.
- An unlocked encrypted library has one header: its breadcrumbs, with a
  lock, and the Lock button in its toolbar.
- Empty folders that can be written to say files can be dropped there.
- Snapshots list folders first; their breadcrumbs read library / History /
  Snapshot.
- The move and copy tree starts at the library's name ("Library root" in
  encrypted libraries, whose tree doesn't know it).
- Text links are a darker orange (#b35300) instead of browser blue; the
  group icon uses the orange palette.
- Trash: checkboxes and "Restore N" (one request, restoring in order and
  saying how many came back before any failure); "Empty trash" for the
  owner, which deletes every history row of the trash's entries in one
  transaction under the library's lock, as retention does after 30 days,
  so they leave the snapshots too; the root folder shows as the
  library's name.
- e2e changes that follow the markup: the Lock button is found in the
  folder bar, and the opened name of a shared encrypted folder is checked
  in the breadcrumbs (the check on the removed title was the same check).

## D-058 Search (2026-12-21)
- Folder filter: a "Filter" box in a folder's toolbar keeps the entries
  whose names contain its text (ignoring case), in the browser; "select
  all" takes what it shows; going to another folder clears it.
- Search: a box in the top bar opens `/search?q=…` (the router's form, so
  no page load), which lists entries whose names contain the term, in
  every library the user can open: their own, shared with them, their
  groups or everyone, and folder shares (found through the share, with
  paths inside it; through the whole library when shared both ways).
  Exact names first, then shorter names; at most 100; terms under two
  characters find nothing. Each hit shows where it is, linking to that
  folder.
- One query: the scopes, the matching entries (`ILIKE`, wildcards
  escaped), then each hit's ancestors walked up to the scope's top folder
  to build its path. A trigram index (`pg_trgm`, migration 0016) serves
  `ILIKE '%term%'`; pg_trgm is a trusted extension, so the database owner
  creates it (INSTALL.md).
- Encrypted libraries aren't searched: their names are sealed (D-044), and
  searching them would mean fetching and opening every name in the
  browser. The empty result says so.
- Benchmark: searching 10,000 names takes 1-2 ms (D-051's setup).

## D-059 Space warnings and sizes (2026-12-21)
- Levels: a user with a quota is "nearly full" from 90 % of it and "full"
  at 100 %. The user menu then shows a badge on the name, a meter and the
  warning; the upload panel says "Your storage is nearly full". The frame
  fetches the user again as uploads land and on each page change, so the
  numbers follow.
- Out of space: `FilesError::QuotaExceeded` answers 507 Insufficient
  Storage in the API (was 413, which chunks too large also answer), and the
  upload worker doesn't retry it. A failed upload for space puts a note on
  the upload panel: deleted files stop counting at once (usage counts
  current files only, D-048), or ask an administrator. The message reads
  "Not enough space: the library owner's quota is used up.", readable even
  cut short in the panel's row.
- Sizes: My Libraries has a Size column (current files at listed sizes,
  one grouped query). A folder's details panel counts what it holds at any
  depth, size and files and folders, fetched when the folder is selected
  (`folder_contents`). Encrypted libraries' panels are drawn in the browser
  and don't count yet.- The extra user fetches made the 26 browser tests, run side by side with
  16-connection pools each, pass PostgreSQL's 100-connection limit at
  times; test servers now keep pools of 3 (the benchmark keeps 16). The
  usage query runs only for users with a quota.

## D-060 Links: download and upload, changing, copying with the password (2026-12-21)
- Download and upload: not a third kind of link but a setting of a
  folder's download link, `allows_upload` (migration 0017; a check keeps it
  off other links). Visitors browse and download as before and get an
  Upload button in every folder of the link; files go into the folder
  they are viewing (`PUT /links/{token}/upload?name=&path=`), and a taken
  name gets a number, as with upload links (D-037). Upload links still
  take files into their own folder only and show nothing.
- Changing a link: its maker opens Edit in the link dialog: a new password
  or none, an expiry counted from now or none, and for a folder's download
  link whether it takes uploads. Empty fields keep what was. A new
  password (or none) ends the unlocking of browsers that gave the old one,
  as the unlock cookie is derived from the password's hash (D-038).
  Allowing uploads checks the maker still has write access, as making the
  link did.
- Copying with the password: only the hash is stored, so right after a
  link is made or given a new password the dialog offers "Copy link and
  password" (the link, a newline, "Password: …") and says the password
  can't be shown later.
- Share Admin lists such links as "Download and upload".

## D-061 History by day, filtered, with each change's files (2026-12-21)
- The library history groups changes under their day ("Monday, 21
  December 2026") with the time of each; like the rest of the interface,
  in UTC, so the server and the browser draw the same page.
- "Up to" a date and a file name narrow the list (`date` and `q` in the
  query; "Older changes" keeps them). The name matches any name an entry
  had in the change, before or after it: rows starting at the change in
  `entries` or `entry_history`, or ending at it. Migration 0018 indexes
  `valid_from` and adds a trigram index on history names. Encrypted
  libraries' names are sealed, so they get the date only.
- "Files" on a change lists what it did, entry by entry: added, deleted,
  renamed (old → new), moved or changed, at most 200, folders first. What
  is inside an added or deleted folder came or went with it and isn't
  listed. Entries whose history retention removed are missing.
- On phones the day headings stay; the e2e harness waits for a save's
  request to answer before reloading (a reload could cancel it).

## D-062 The file page acts on its file (2026-12-21)
- The file page has the star next to the file's name, and for users who
  may write: Share (the link dialog), Rename (the page follows the new
  name) and Delete (back to the folder). Read-only users see History and
  Download as before.
- Images: "Actual size" (or a click on the image) shows the image at its
  own size, scrolling; "Full screen" fills the screen with it (the
  browser's Fullscreen API).
- CSV and TSV files show as a table, the first row as its header (RFC
  4180 quoting), at most 1,000 rows, with "Show as text". The preview
  holds the first 1 MiB, so a cut-off last line is dropped. Share links'
  file pages show tables the same way.
- "Icons" in the plan were done in 13.2 (D-057, file kinds).
- History Settings takes its choice from the setting it fetches, not
  from the library list it was opened from: reopened straight after a
  save, before the list reloaded, it showed the old choice (a rare e2e
  failure under load).

## D-063 Two-factor sign-in (2026-12-26)
- **Codes**: TOTP as RFC 6238 and every common authenticator app expect:
  HMAC-SHA1, 30-second steps, six digits, a 160-bit secret. Written in
  `larder-service/src/totp.rs` on the `hmac`, `sha1` and `data-encoding`
  crates (the owner's choice, 2026-12-26; all three were already in the
  build through other crates), pinned by RFC 6238's test vectors. The
  setup page shows a QR code made on the server as SVG by `qrcode`
  (owner's choice; no dependencies of its own with `svg` only), the key in
  base32 and an `otpauth://` link.
- **Steps accepted**: the one before, the current one and the next, for
  clocks a little apart. Each user's newest used step is stored, and a
  code is taken only by `UPDATE ... WHERE last_step < step`, so a code
  works once, even when two requests race.
  Confirming the setup also requires the secret the code was checked
  against to still be the stored one, so a newer start in another tab
  can't be switched on by the older tab's code.
- **Recovery codes**: ten, 10 letters from a 32-letter alphabet without
  `0 1 l o` (50 random bits), shown as `xxxxx-xxxxx` once, stored as
  BLAKE3 hashes (random codes need no slow hash), typed in any case with
  or without the dash, each used up by one conditional `UPDATE`. New ones
  replace the old.
- **Sign-in**: after the right password, an account with two-factor on
  gets a challenge instead of a session: a random token, its BLAKE3 hash
  in `login_challenges` for five minutes, the token in an `HttpOnly`,
  `SameSite=Strict` cookie, and the page moves to `/login?step=code`.
  The code form takes an app code or a recovery code; the challenge is
  deleted and the session made in one transaction, so one challenge
  starts one session. Wrong codes count against the attempt limits per
  account and address, as passwords do (D-038). "Start again" drops the
  challenge. Expired challenges are deleted when the next one is made.
- **Settings**: turning it on, new recovery codes and turning it off each
  need the current password, so a stolen session can't lock the owner
  out or remove the protection. Turning it on ends the user's other
  sessions, as a password change does. An unconfirmed setup changes
  nothing at sign-in and is replaced by the next start.
- **Administrators** see a "2FA" mark in the users list and can turn it
  off for a user who has lost both app and recovery codes.
- **The secret** is stored as it is: checking a code needs it. Anyone who
  can read the database could make codes, but would also need the
  password, which is stored only as an Argon2id hash. Encrypting secrets
  with a key from the configuration is possible later.
- Security keys (WebAuthn) were left for later, as the plan said; added in
  D-071.


## D-064 Correctness audit (2026-12-27)
At the owner's request, seven agents read the code by area (small crates,
larder-db, accounts and sharing, files and uploads, larder-server, the
app's server functions, its pages) for functions not called where they
should be, or not doing what they say. Each fixed what it confirmed on
its own branch without building; the branches were merged, then a fresh
review and all checks ran. Fixed, each with a test where one can be set
up:
- **Sessions**: the browser's cookie is sent again on signed-in page views,
  so the 30-day expiry slides with use as D-014 meant (the cookie only had
  its login-time `Max-Age`); such pages get `Cache-Control: private,
  no-cache` if they set none. Expired sessions are deleted by the hourly
  job (D-014 promised it; nothing called it). A password change or reset
  also ends sign-ins waiting for their two-factor code (D-063).
- **Tree changes** take the library's row lock before checking the source
  and target, not after, so a change committed in between can no longer
  make a cycle or leave live rows below a deleted folder (D-015, D-020).
- **Names**: a numbered name ("keep both") stays within 255 bytes and keeps
  the start of its stem when the extension is long; the taken names are
  fetched by the shortest stem any number width leaves, so a long name
  with ten or more copies no longer picks one that is taken.
- **Trash**: entries a library restore removed inside folders it kept,
  renamed since the snapshot, now show in the trash (D-025).
- **Chunks**: a failed batch commit deletes its temporary files; the GC
  sweep commits its row deletions even when removing one file fails, so no
  row outlives its file (D-005, D-027).
- **Links**: a HEAD request is not counted as a download (axum answers
  HEAD with the GET handler).
- **Config**: `database_max_connections = 0` is refused from the file too.
- **Errors**: server functions log storage failures and show the generic
  message, as the API does, also to link visitors.
- **Sizes**: just under a unit shows as the next one ("1.0 MiB", not
  "1024.0 KiB").
- **Pages**: files dropped on an encrypted library are sealed like those
  from its Upload menu (plain chunks were sent, then the commit refused);
  a drop waits for the listing of the library it lands in; the encrypted
  view isn't rebuilt as uploads land; every upload job waits for its
  folder to exist, one request per folder (D-018's "first file asks" no
  longer holds with four jobs at once, D-052); cancelled uploads refresh
  the folder; dialogs (link password, file page rename and delete, restore
  library) start fresh; names opened while the library was being locked
  stay forgotten; group pages show encrypted shared folders' names.
Found but left for the owner (they need a decision or a migration):
sealed chunks of a 16 MiB plaintext chunk are 40 bytes over every 16 MiB
limit; current-password checks have no attempt limit (D-038); deleting a
group's owner leaves the group ownerless (D-032); search's limit applies
before folder-share scopes are filtered, so results can come back short.

## D-065 Sealed chunks may be 40 bytes over 16 MiB (2026-12-27)
The browser seals each chunk of an encrypted library (D-041), adding a
24-byte nonce and a 16-byte tag, and chunks with no cut point (long runs
of one byte) reach the chunker's 16 MiB maximum. Every limit was exactly
16 MiB, so such uploads failed with 413. The owner chose to raise the
limits rather than chunk encrypted files smaller, which would change
their chunk boundaries (2026-12-27):
- `chunks.size` may be up to 16 MiB + 40 (migration 0020).
- The chunk upload's body limit is 16 MiB + `CHUNK_OVERHEAD`; the service
  accepts the overhead only into encrypted libraries, so plain chunks
  stay at 16 MiB.
- The store's zstd frame limit allows the same 40 bytes.

## D-066 Current-password checks are limited like signing in (2026-12-27)
Changing the password, starting two-factor setup, new recovery codes and
turning two-factor off each ask for the current password. These checks
had no limit, so a stolen session could guess the password at full
speed. The owner chose the same limits as signing in (2026-12-27): each
check counts against the account's `login:<username>` target and the
client's address in `Attempts` (D-038), so guesses here and at the login
page share one budget, and while the limit holds even the right password
is refused, with the same "Too many wrong passwords" message.

## D-067 Search counts only what the user can open (2026-12-27)
Search took its 100 matches from every library holding one of the user's
scopes, then dropped those outside a shared folder, so a user with only a
folder share in a big library could get few results or none while real
matches existed. The owner asked for a rewrite (2026-12-27):
- Matches in libraries the user opens whole are taken as before, sorted,
  at most 100.
- Matches in libraries reached only through folder shares are sorted
  first, then kept only if a walk up from each reaches a shared folder,
  until 100 are kept; the two sets are merged and cut to 100.
- Ties on the sort key are broken by node id in both sets and at the
  end, so the cut at 100 is the same from run to run.
- Benchmark (D-051's setup: the owner's own library, so the first set;
  same session, on a shared and noisy machine): "f04242" 4.8 → 7.6 ms,
  "0424" 3.8 → 6.6 ms, and a new term in all 10,000 names, "f0", 9.2 →
  11.9 ms. A first try that walked up from every match in every library
  took 43 ms for "f0". The second set is not benchmarked: a user with only
  a folder share in a library with thousands of matches outside it pays a
  short walk per match until 100 are kept.

## D-068 A deleted owner's groups (2026-12-27)
Deleting a user removed their memberships by cascade, the owner's
included, and only a group's owner can rename or delete it or appoint
admins (D-032), so their groups were left with no one able to manage
them. The owner chose to let the administrator decide (2026-12-27):
- The admin users list knows how many groups each user owns. When the
  user being deleted owns any, the delete dialog asks, beside the
  libraries' heir: make a chosen user the owner of all of them (added,
  or promoted if already a member), or delete them (their members lose
  the libraries shared with those groups).
- Both happen in the deletion's transaction, before the user's row goes;
  the old owner's membership row is removed first, as a group has one
  owner. The groups' heir can't be the user being deleted.

## D-069 Downloads from snapshots of encrypted libraries (2026-12-27)
Left out in D-046; done as D-042 and D-043 do them for live files:
- `/sealed` and `/sealed/chunks` take `at`, as `/download` does: the file
  as it was after that change (whole libraries only, kept snapshots only).
  The browser asks for the chunk list with `at`, then for the bytes with
  the version it was given and `at` again, so a file deleted or renamed
  since is still found.
- `sealed_tree` takes `at` too, and the root as well as a folder: the
  root's zip holds what is in it, named after the library ("Download all"
  on a snapshot's root).
- On the snapshot page an encrypted file's name downloads it, decrypted
  here, and "Download all" zips the folder shown. Without the key the
  page says the library is locked.

## D-070 Pages allow only Larder's scripts (2026-12-27)
Left for later in D-053; the owner chose it (2026-12-27).
- Leptos's axum integration already makes a random nonce for each page
  (its `nonce` feature, 128 bits) and puts it on every inline script it
  writes: hydration, streamed resources, `leptos_meta` scripts. No new
  dependency.
- `shell` sets the page's policy with that nonce
  (`larder_app::page_policy`): `script-src 'self' 'nonce-…'
  'wasm-unsafe-eval'` beside D-053's directives. The security-headers
  middleware keeps it, and gives any other HTML response the same policy
  without a nonce.
- `'self'` and no `'strict-dynamic'`: Leptos's `modulepreload` link
  carries no nonce, so `'strict-dynamic'` would block it, and the upload
  worker is started from a URL. `'self'` is safe because user files are
  never served as scripts: downloads are `application/octet-stream` and
  previews come from an allowlist without script types (D-028), all with
  `nosniff`.
- Styles stay unlimited: components use `style` attributes.

## D-071 Security keys as a second sign-in step (2026-12-27)
Left for later in D-063; the owner chose it, with the dependency route and
the keys' role (2026-12-27).
- **Role**: a second step beside the authenticator app, not instead of the
  password. Keys can be added only while two-factor sign-in is on, so the
  recovery codes always exist; turning it off (by the user or an
  administrator) removes the keys too. At the code step, "Use a security
  key" appears when the account has one.
- **Code**: the relying party's checks are Larder's own
  (`larder-service/src/webauthn.rs`, about 300 lines), on `ring` for
  signatures (already compiled in through the database TLS) and
  `ciborium` for CBOR (already in Cargo.lock); both now direct
  dependencies with the owner's yes. ES256, EdDSA (Ed25519) and RS256
  (2048 bits or more). Attestation is not checked ("none"): any key the
  browser accepts may be added.
- **Client data** is checked with the specification's limited
  verification algorithm (level 3, 5.8.1.3) instead of a JSON parser:
  browsers write `type`, `challenge` and `origin` first, in that order, so
  the JSON must start with exactly those; `crossOrigin` must be absent or
  `false`. No JSON crate is needed.
- **Site**: keys are bound to the host the page was opened at (the relying
  party id), taken from the request's `Origin`, which the origin check
  already requires to be this site. A key added at one host name doesn't
  work at another, and WebAuthn refuses IP addresses: open Larder by name
  (`localhost` works) to use keys.
- **Challenges**: 32 random bytes. Adding: one per user in
  `key_registrations`, five minutes, taken by one `DELETE`. Signing in: a
  column of the sign-in's `login_challenges` row, taken by one `UPDATE`,
  so each works once, right or wrong.
- **Counters**: a key's signature counter must go up (or stay 0 for keys
  without one); otherwise the answer is refused as a copied key or a
  replay. Refused answers count against the same per-account limit as
  wrong codes (D-038).
- **Adding** needs the current password (limited as signing in is,
  D-066); removing a key doesn't, as the app still guards the account.
  Credential ids are unique per user, so someone else's id can't block a
  registration. User verification (PIN, fingerprint) is "discouraged":
  the password is the first factor.
- **Limits**: at most 20 keys per user; client data 4 KiB, authenticator
  data and attestation objects 16 KiB, signatures 1 KiB, credential ids
  1023 bytes, RSA moduli 8192 bits, all checked before any CBOR is read.
  Answers at sign-in may not carry a credential, so no CBOR is read from
  them before the signature check.
- **Browser**: `navigator.credentials` through `js_sys`; bytes travel in
  hex. Tested end to end with Chromium's virtual authenticator.

## D-072 OpenDocument: packages and lossless XML (2026-12-29)
Phase 14 starts with `larder-odf`, a pure crate (server and WASM) that
reads and writes OpenDocument (ISO 26300) files. It's for the editors,
previews and search of Phases 14 to 16.
- **Nothing lost**: each XML part is read into a generic tree (`Element`,
  `Node`) that keeps every element, attribute, comment, processing
  instruction and piece of text, whitespace included. Typed views (the
  text and spreadsheet models) are built over this tree and change only
  what they understand, so whatever the editor doesn't know yet is
  written back untouched. Only the spelling can change: `<a></a>` becomes
  `<a/>`, quotes become double, and CDATA becomes escaped text.
- **Namespaces**: names are matched by namespace URI and local name,
  never by prefix, because a document may bind any prefix. Each element
  and attribute carries its resolved namespace (one shared copy per URI).
- **Strict where the standard is**: parts must be UTF-8. These are
  refused:
  - a document type declaration;
  - an XML declaration that isn't first, or isn't version 1.0;
  - an entity other than the five predefined ones;
  - an undeclared or empty prefix, a declaration Namespaces in XML
    forbids, and one attribute given twice under two prefixes;
  - text or references outside the root.
  Writing refuses (`OdfError::Unwritable`) what no reader would accept:
  bad names, characters XML forbids, `--` in comments, `?>` in
  instructions. Code that takes text from users drops forbidden
  characters first (`is_xml_char`).
  Password-protected packages are refused (`OdfError::Encrypted`):
  their parts can't be read.
- **Limits** (`Limits`, defaults):
  - 10,000 zip entries;
  - 64 MiB per entry and 256 MiB in all, unpacked (counted while
    reading, whatever the zip headers claim);
  - nesting 256 deep;
  - 4 million XML nodes per part, attributes included.
- **Writing**:
  - `mimetype` first, stored, with no extra field, as the standard
    requires;
  - everything else deflated, in its original order, with one fixed
    timestamp, so equal packages give equal bytes.
- **Dependencies** (the owner's yes, 2026-12-29):
  - **quick-xml 0.43** (MIT, maintained) is the XML reader. The standard
    library has none, and no existing dependency reads XML.
  - **zip**'s `deflate-flate2` feature, with **flate2** on its pure-Rust
    backend (miniz_oxide). Both were already in Cargo.lock through
    `image`, and both build for WASM.
- **Tests**:
  - unit tests for parsing, namespaces, refusals and limits, including a
    zip bomb;
  - a round trip of a text document and a spreadsheet made with
    LibreOffice (`tests/fixtures`, with how they were made).
  - Checked by hand once: LibreOffice converts Larder's rewritten files
    to the same text and CSV as the originals.

## D-073 OpenDocument: paragraphs as runs, styles resolved (2026-12-29)
The text model of Phase 14 sits over D-072's trees.
- **Paragraphs are the unit of change.** A paragraph or heading the
  editor hasn't touched keeps its XML exactly. An edited one is rebuilt
  from its runs (`read_runs`, `write_runs`); the paragraph element keeps
  its own attributes.
- **Runs**: text as plain characters (`'\t'` for a tab, `'\n'` for a line
  break), each with the chain of `text:span` and `text:a` elements around
  it, attributes and all (shared, `Arc`). Anything else inside a
  paragraph (pictures, notes, fields, bookmarks, comments) is an object
  run, kept whole, in its place; so is an empty span, or one holding only
  whitespace that collapsed (its whitespace dropped). A wrapper keeps the
  namespace declarations written on it: a run moved out of it in 14.2 may
  need them declared elsewhere.
- **Whitespace as LibreOffice reads it** (each case checked against
  LibreOffice's own text export, and kept as a test):
  - a run of spaces, tabs and newlines in the XML is one space, across
    span boundaries; at the start of a paragraph it is dropped;
  - `text:s` (with `text:c`), `text:tab` and `text:line-break` are literal,
    and a space just after them is kept;
  - marks (bookmarks, reference, change and index marks, empty spans,
    comments) don't end a run of whitespace; anything else does: fields,
    notes, frames, annotations, ruby, even `text:soft-page-break`.
  Writing spells runs back with the same rules: the first space of a run
  as a character where it can't collapse, the rest as one `text:s`.
  `write_runs` first normalizes its runs (`normalize`): a carriage return
  becomes a line break, characters XML forbids go, empty text goes, and
  neighbours with the same wrappers join. Reading back gives exactly the
  normalized runs.
- **A text budget** (`Limits::max_text`, 16 million by default; a
  `TextBudget` shared by a document's paragraphs): each character costs 1,
  each run 8 plus 1 per span around it. One `text:s` can stand for any
  number of spaces, and deep spans are copied into every run, so the XML
  limits alone don't bound what reading builds. `TextDocument::open` reads
  every paragraph once against it.
- **Styles** (`StyleSheet`): common styles from `styles.xml`, automatic
  styles from `content.xml`, default styles and font faces. A name is
  looked up among the automatic styles first, then the common ones;
  parents (`style:parent-style-name`) are always common, at most 32 deep,
  so loops end. Resolved: bold, italic, underline, strikethrough, font,
  size, colour, highlight, superscript and subscript; alignment, margins
  and indent. A percentage size over a length becomes points (`pt`, `pc`,
  `in`, `cm`, `mm`, `px`), over a percentage one percentage; one that
  isn't a positive finite number is ignored. The automatic styles of
  `styles.xml` belong to headers, footers and page layouts and are left
  out of the body's.
- **Text documents** (`TextDocument`): media types text, text-template,
  text-master, text-master-template and text-web (LibreOffice's documents
  from web pages); `content.xml` must be `office:document-content`. The
  body's paragraphs are found through lists, sections and tables only.
  Paragraphs in notes, frames and annotations belong to those objects;
  tracked deletions and generated indexes are not the body's text.
- **Tests**: whitespace cases beside LibreOffice's output, runs written
  and read back (normalized), the budget, style chains and sizes, and the
  LibreOffice fixture read paragraph by paragraph (through lists and
  tables), with its formatting resolved and every paragraph rewritten
  without change. Checked by hand once: LibreOffice reads an edited
  paragraph with leading, double and trailing spaces, a tab and a break
  exactly as written.

## D-074 OpenDocument: blocks, new styles and new documents (2026-12-29)
The last part of the text model (14.1) before the editor.
- **Blocks** (`read_blocks`, `write_blocks`, `TextDocument::blocks`):
  the body as paragraphs, containers and everything else.
  - Containers are lists, list items and headers, numbered paragraphs,
    sections, and tables with their row groups, rows and cells. A
    container is its element without children plus its blocks, so any
    attribute (a list's style, a cell's span) is kept.
  - Anything else (frames anchored to the page, indexes, tracked changes,
    column definitions, whitespace) is kept whole and written back as
    read.
  - A paragraph writes back its XML exactly until its runs change.
    Headings carry their level (1 to 10). A heading made a paragraph
    loses what only headings may have (`text:restart-numbering`,
    `text:start-value`, `text:is-list-header`, `text:number`).
- **New formatting is new automatic styles**, never a change to an
  existing one, since other paragraphs may share it.
  - `text_style`, `paragraph_style` and `list_style` find an automatic
    style in `content.xml` that says the same (the same attributes in
    any order), or add one.
  - New styles are named `T`, `P` or `L` plus the first number no style
    of any family has, in `content.xml` or `styles.xml` (common and
    automatic).
  - A paragraph style over an automatic one copies it (its common
    parent, text properties and list style included) and sets the new
    properties over it: an automatic style can't be a parent.
  - Bold, italic and size are written for Asian and complex scripts too.
  - A font is written as `fo:font-family` (no font-face declaration
    needed).
  - Superscript and subscript are written as `58%`, as LibreOffice
    writes them.
  - List styles describe all ten levels, indented a quarter inch each:
    bullets `•`, `◦` and `▪` in turn, or numbers `1.`, `a.` and `i.` in
    turn.
- **Prefixes**: new elements use the prefixes `content.xml`'s root binds.
  Where none is bound, or the body or automatic styles bind the same
  prefix to something else, one is declared on the root (`style`, then
  `style2`, and so on). New elements and attributes always take such a
  prefix, never the default namespace (an attribute without a prefix is
  in no namespace); a paragraph in the default namespace writes extra
  spaces as separate `<s/>` elements for the same reason. A document
  that rebinds a prefix deeper inside the body is not one any program
  writes; saving checks that `content.xml` reads back, and refuses
  (`Unwritable`) rather than write one that doesn't.
- **New documents** (`TextDocument::new`):
  - one empty paragraph;
  - A4 pages with 2 cm margins;
  - the common styles the toolbar offers: Standard, Text body, Heading
    and Headings 1 to 6, Title, Subtitle, Quotations, Preformatted Text,
    Table Contents, Internet link;
  - fonts: Liberation Serif, Sans and Mono;
  - meta.xml names only the generator, "Larder".
  The page size is a default the editor may later offer to change.
- **Checked with LibreOffice**: a document made by Larder (heading;
  bold, italic, underline, strikethrough, colour, highlight,
  superscript, font and size; centred paragraph; numbered and bulleted
  lists), converted to flat XML and text, keeps every style, and shows
  `1.`, `2.` and `•`.

## D-075 Editor saves name the version they opened (2026-12-30)
Phase 14's editor saves a document as a new version, but only over the
version it opened, so two people editing the same file can't silently
overwrite each other.
- **The check**: `SaveAs::IfCurrent { base }` commits only if the file's
  current version is `base`; otherwise `TreeError::Changed`, and nothing
  changes. It is made inside the commit transaction, after
  `begin_change` has locked the library row, so no other commit can
  land between the check and the save: of two saves over the same
  version, one wins and the other is refused. A file deleted or renamed
  away is refused too, unless something brings `base` back (a trash
  restore, a rename back, restoring that version): then what the editor
  opened is what is there, and the save goes in. A folder at the path is
  409, as for any commit. The service checks `base` once before the
  quota check and the body too, so a stale save fails fast and as a
  conflict, not as "quota exceeded".
- **Service**: `save_stream` (whole file, chunked on the server) and
  `save_file` (chunks uploaded first, as encrypted libraries do, D-041),
  beside `upload_stream` and `commit_file`, which still replace whatever
  is there.
- **API**: `PUT /libraries/{id}/upload?path=…&base=<version>` and
  `POST /libraries/{id}/files` with `"base": <version>`. A stale `base`
  is **412 Precondition Failed**, kept apart from 409, which already
  means a folder or missing chunks are in the way. Every library commit
  and upload response now also carries `"version"`, the new file
  version: the `base` of the next save (share-link uploads don't: their
  uploaders get no ids).
- The conflict UI (keep a copy or reload) comes with the editor in 14.2.
- **Tests**: the service (a save over the version opened, a stale one
  refused and changing nothing, chunk commits, a missing file) and the
  API (200 then 412).

## D-076 Documents show as one continuous page (2026-12-30)
The owner chose, for Phase 14's editor (2026-12-30), one continuous page
rather than separate sheets, and A4 for new documents.
- **Rendering** (`larder_odf::render_html`, pure, so the WASM editor and
  encrypted libraries can use it too):
  - one sheet at the document's page width, its margins as padding (the
    first master page's layout; A4 and 2 cm where it says nothing);
  - paragraphs (`data-p`, their index in reading order) and headings
    (`h1` to `h6`, deeper levels as `h6`);
  - formatting as `style` attributes, which D-070's policy allows;
  - bulleted and numbered lists by their list style, sections, and
    tables with their spans;
  - notes as a citation with the note's text as its title, fields as
    their last shown text, pictures as "[Picture]" for now;
  - anything else, read-only, by its text;
  - a paragraph that starts a page gets a dashed line above it.
- **Hostile input**: nothing from the document reaches the HTML
  unchecked. Text and attributes are escaped. CSS values are plain
  lengths, `#rrggbb` colours or font names of letters, digits, spaces,
  hyphens and underscores; anything else is left out. Links are
  `http`, `https` or `mailto` only, with `rel="noopener noreferrer
  nofollow"`. Lengths stay within 1000 of their unit, and only side
  margins and indents go below zero; `.odt-document` clips and isolates
  its contents, so a document can't cover the page around it (share
  pages included).
- **Bounded work** (a review found a 111 KB file taking 20 s and an
  80 KB one making 434 MB of HTML):
  - each list style's markers are worked out once per render, in one
    pass; an inherited list style name is shared, never copied per
    block;
  - the HTML stops at 8 MiB (`MAX_HTML`), counted after escaping;
    past it, no preview; a note's hover title shows its first 500
    characters;
  - a cell spans at most 1000 columns or rows, and no more columns than
    the covered cells really after it; spanning cells cover at most a
    million grid cells over the document (`MAX_SPAN_AREA`), and tables
    past that show without spans, so the browser's table layout stays
    small;
  - two documents render at once, server-wide; the permit stays with
    the render, so a viewer who leaves can't start another.
- **Valid nesting**: each block is written as what HTML allows where it
  stands (a stray paragraph in a list goes in an `li`, in a row in a
  `td`; rows directly in a table get a `tbody`; groups inside groups
  join them), so the browser never moves content and `data-p` stays in
  reading order. Covered cells show nothing but their paragraphs keep
  their numbers.
- Known gap: a list numbered only through its paragraph style
  (`style:list-style-name`) shows as bullets for now.
- **Server** (`larder_service::document_preview`): files of up to 32 MiB
  as stored, read whole, then opened and rendered on a blocking thread
  within `Limits`. A file too large, broken, password-protected or past
  the limits shows the usual "no preview" with its download. The result
  carries the file version shown, the `base` of the editor's first save
  (D-075).
- `.odt` and `.ott` are a new preview kind, `Document`. They are never
  served inline: shown rendered, or downloaded. Share links show them
  rendered too.
- Encrypted libraries render in the browser later, with the editor
  (`larder-odf` builds for WASM).
- **Tests**: renderer unit tests for the value checks, the LibreOffice
  fixture rendered (formatting, lists, table, links), a hostile document
  (script, `javascript:` link, CSS injection), headings and empty
  paragraphs, and a browser test opening an uploaded `.odt`.

## D-077 The editor's operations live in the model (2026-12-30)
`larder_odf::Editor` does every edit, so the browser code only maps
events and selections onto it. It is pure Rust, tested natively, and
built into the WASM bundle.
- **Positions:** a paragraph's index in reading order (`data-p`) and a
  UTF-16 offset, as browsers count selections. A tab or line break
  counts one; an object counts one if it shows and none if it doesn't
  (bookmarks). In the HTML, a `<br class="odt-fill">` keeps an empty
  line or a closing line break and counts as nothing. Objects carry
  `contenteditable="false"`.
- **Operations:**
  - inserting text, inheriting the formatting before it, or a format
    chosen at the caret;
  - deleting a range: Backspace and Delete take a whole character
    outside the BMP;
  - splitting (Enter): a new list item in lists; in an empty item it
    leaves the list; after a heading, body text follows;
  - formatting over a range: toggles (off only if all of it is on),
    clearing, and links;
  - paragraph styles (LibreOffice's names: Text body, Heading 1–6,
    Title, Subtitle, Quotations, Preformatted Text) and alignment;
  - bulleted and numbered lists: on, off, switching kind, indent and
    outdent.
- **Formatting:** a run's spans become one span whose automatic style
  sets what they did, with the change over it. Named character styles
  on edited text become their formatting.
- **Tables:** deleting text never deletes table structure. Across cells,
  paragraphs are emptied and the ends join only with no other cell
  between; a cell always keeps a paragraph. Non-paragraph blocks inside
  a deleted range stay for now.
- **Undo:** snapshots of the blocks, at most 100. A run of typing, or of
  deleting, is one step; the browser ends a run on a pause or when the
  caret moves.
- **Checked:** unit tests save and reopen after each operation.
  LibreOffice read a fixture edited with every operation, showing the
  text, lists, heading, alignment, link and bold.

## D-078 Editing in the browser through the model (2026-12-30)
The file page of an `.odt` file is an editor for anyone who may change
the library (`crates/larder-app/src/document_editor.rs`). Readers, share
links and encrypted libraries keep the read-only page for now.
- **Start:** the server's page shows at once (D-076). WASM then fetches
  exactly the version rendered (`FileShown.version`) and opens it in
  `larder_odf::Editor`. It redraws the page from the model, so offsets
  match, and makes it `contenteditable`. A document Larder can show but
  not edit stays read-only, with a message.
- **Input:** every `beforeinput` is cancelled and replayed as a model
  operation:
  - typing, Enter, Shift+Enter;
  - Backspace and Delete, using the browser's target range, so word and
    line deletions match the platform;
  - the format shortcuts and undo/redo the browser sends.

  The changed paragraph is drawn again, or the whole page after a
  change of structure, and the selection put back. JavaScript is not
  used: all of this is Rust through `web-sys`.
- **Input methods:** their composition is left to the browser, which
  can't be cancelled. When it ends, the paragraph is read back from the
  page, diffed against the model and replayed. Any other input that
  slips through is read back the same way. If objects changed, the
  model's page wins.
- **Toolbar** (Google Docs' order):
  - undo, redo;
  - paragraph style, font, size;
  - bold, italic, underline, strikethrough;
  - text colour, highlight;
  - link (http, https and mailto only);
  - alignment;
  - bulleted and numbered lists, indent and outdent;
  - clear formatting.

  Each has its Google Docs shortcut; Tab indents in lists. A format
  chosen at a caret applies to what is typed next.
- **Paste:** plain text for now, lines as paragraphs; formatted paste is
  its own step.
- **Saving:**
  - two seconds after the last edit (Ctrl+S at once), a `PUT` over the
    version opened (D-075);
  - edits made during a save are saved next;
  - a failed save retries after 15 s.
- **Conflicts:** a 412 stops saving and says so. The user saves a copy
  beside the file ("name (my copy date time).odt", which then opens), or
  reloads and drops their edits. A copy that fails to save leaves the
  choice open.
- **Leaving:** leaving the browser page with unsaved edits asks first.
  Leaving within the app saves them: at once, after a save on its way
  (over the version it makes), or, in a conflict, as a copy. Leaving a
  list carries the namespaces it declared to the document's root.
- **Robustness:**
  - a save that takes over a minute fails and is tried again;
  - finished saves and loads act only on the page that started them;
  - nothing runs inside another handler's turn (Ctrl+S waits for the
    timer);
  - input the browser won't let be cancelled, and changes it makes to
    several paragraphs, are read back or redrawn from the model;
  - commands wait while an input method composes;
  - dragging text within the page does nothing;
  - pastes over 1 MiB or 10,000 lines are refused (each line costs a
    pass over the document), and a paste is one undo step;
  - a save that fails after the page went is tried once more, or, in a
    conflict, kept as a copy.
- **Model fixes from review** (in D-077's editor):
  - marks at the ends of a deletion stay (a heading's table-of-contents
    bookmark survives joining);
  - list moves work on whole items, once per item, and keep reading
    order;
  - a list never directly holds a list, and split lists drop `xml:id`
    and continue numbering;
  - Enter and turning a list off move only that paragraph;
  - dropped spans move their namespace declarations to the root;
  - a split heading doesn't restart numbering twice;
  - numbered paragraphs split into two;
  - Backspace at a cell's start does nothing;
  - a new paragraph style keeps the paragraph's own settings;
  - undo keeps at most 200,000 paragraphs over all steps;
  - saving refuses a document that wouldn't open again;
  - typing at a caret beside a bookmark doesn't copy it;
  - leaving the outermost list takes only the paragraph; the item's
    other blocks stay, unnumbered, in a list header;
  - copied items and numbered paragraphs don't repeat a start number.
- **Known gaps:**
  - numbering a selection that ends past a numbered list starts a new
    list rather than continuing it;
  - if a save's reply is lost after the server saved it, the retry is
    refused as a conflict (a copy keeps the edits);
  - Enter in an empty numbered paragraph doesn't end the numbering;
  - after a join, a list item can start with a nested list;
  - turning a nested list off moves the item's other paragraphs out
    with it, a level up.

## D-079 New documents (2026-12-30)
"+ New Document" in a folder's toolbar asks for a name and makes an
empty text document there, then opens it in the editor (D-078).
- The name gets ".odt" if it lacks it; an empty name is "Untitled
  document". A taken name gives "name (n).odt", as upload links do: a
  new document never replaces a file.
- The server writes the document (`Editor::blank`: A4, 2 cm margins,
  one paragraph, the common styles) through the same chunked path as an
  upload, so chunks are durable before the row (D-005).
- Not in encrypted libraries yet: the server can't write their content
  (D-041). Their editing, new documents included, is a later part of
  14.2.

## D-080 Tables in the editor (2026-12-30)
The editor's Table menu inserts a table (2 × 2 to 5 × 5, or a size
asked for, up to 50 a side), and adds or deletes rows and columns, or
the whole table (`Editor::insert_table`, `Editor::change_table`).
- A new table goes after the caret's paragraph, or after the list that
  holds it, since lists can't hold tables. An empty paragraph follows it
  if nothing else does, so there is somewhere to type after it. It is
  named "TableN" with the first free N.
- New tables look like a word processor's: as wide as the text area
  (`table:align="margins"`), cells with a thin black border and a little
  padding. They are automatic styles, shared by later tables. Their
  paragraphs take "Table Contents" when the document has it.
- The page draws a table whose style fills the width between the
  margins (`table:align="margins"`, or a relative width of 100%) at full
  width, as LibreOffice does; other tables size to their content.
- A new row or column copies its neighbour's cell styles, with empty
  paragraphs in its first paragraph's style. A new column also takes its
  neighbour's column width (its `table:table-column` counts one more).
  Deleting the last row or column deletes the table.
- Only tables of plain cells change shape: no merged cells, no rows or
  cells written once for several, every row as wide, and the columns
  described directly in the table. Others refuse row and column changes
  (nothing changes, no undo step) but can still be deleted. Their text
  is edited as anywhere else.
- The menu is a button with a list of actions, not a `<select>`: a
  select's keyboard use changes its value, and so would act, as focus
  passes over each entry.
- Deleting a table leaves somewhere to type: an empty paragraph if no
  other is left; in a section the table was alone in, the section stays
  with an empty paragraph. A row group left without rows goes.
- Known limits: a paragraph in a covered cell counts as outside its
  table; new table names are unique in the body only, not in headers,
  footers or frames.
- Checked by saving, reopening and in LibreOffice (text export and a
  rendered page).

## D-081 Pictures in documents are served one by one, by version (2026-12-30)
- Context: documents showed every picture as "[Picture]". The page is
  HTML from the server, so the browser needs a URL for each picture in
  the package.
- Decision:
  - `GET /api/v1/libraries/{id}/picture?path=&version=&part=` sends one
    part of one version of a document, to a signed-in reader of it.
    Only that part (with `mimetype` and the manifest) is unpacked
    (`Package::read_entry`), within the usual limits. Four such reads
    run at once, server-wide, each permit taken before the file is
    read; document rendering (D-076) has its own two and never waits on
    pictures.
  - A version never changes, so the response is
    `Cache-Control: private, max-age=86400, immutable`. The page and the
    editor link the version they opened; a later save keeps the same
    parts, and the old version stays readable while history keeps it.
  - What loads: a relative part name of letters, digits, `.`, `_`, `-`
    and `/`, without `..`, ending in png, jpg, jpeg, gif, webp or bmp
    (`is_picture_part`), whose bytes are one of those types
    (`picture_type`, which sets the media type; the name never does).
    Sent with `nosniff`, the sandbox CSP of D-028 and same-origin CORP.
  - Everything else stays a placeholder: pictures linked from outside
    the package (they would tell another site who reads the document),
    SVG (it can carry script), WMF and EMF (browsers don't draw them).
  - A frame may hold the same picture in several formats (LibreOffice
    writes an SVG, then a PNG): the first that loads is shown. Pictures
    anchored to the page, outside any paragraph, show too.
  - The picture's width comes from `svg:width`, never past the page; its
    height follows its proportions.
  - `PictureLinks` also maps parts to local `blob:` URLs (nothing else),
    for pictures the editor adds before they are saved (next step).
- Consequences:
  - Each picture request reads the whole stored document (up to 32 MiB)
    to unpack one entry. A document with many pictures costs that many
    reads on its first view, and again for each new version. The
    browser keeps each result. A reader that fetches only the zip's
    directory and the one entry, through ranges of the stored file,
    would remove this; it is left for when it shows in measurements.
  - The editor links the version it opened, for the whole session. If
    the file is moved or renamed, or history drops that version, while
    it is open, a picture the browser no longer holds fails to load
    until the page is reloaded.
  - Share-link pages don't render documents, so they are unaffected.
- Checked: unit tests of the part and type rules, a database test of
  access, version pinning and a fake picture, an API test of the
  headers, and a browser
  test that the picture of a LibreOffice document loads at its width,
  and stays through an edit and a reload.

## D-082 Pictures added in the editor (2026-12-30)
- Context: 14.2's toolbar includes pictures. D-081 shows the pictures a
  document has; this adds new ones.
- Decision:
  - "Insert picture" opens the browser's file chooser (PNG, JPEG, GIF,
    WebP or BMP, up to 10 MiB, `MAX_PICTURE_BYTES`). The file is read
    in WASM and checked by its bytes. Its size in pixels comes from its
    header, read by Larder's own code (no image library in the browser
    bundle).
  - The model (`Editor::insert_picture`) puts it in the package as
    `Pictures/larder-N.ext` with a manifest entry, and puts a frame in
    the text at the caret:
    - anchored as a character, so it flows with the text and takes one
      place, like any object;
    - named `ImageN`, and titled with the file name without its
      extension (shown as the picture's alt text);
    - drawn at its pixel size at 96 to the inch, scaled down in
      proportion to fit the text area's width and height, in
      centimetres as LibreOffice writes them. A JPEG whose Exif
      orientation turns it a quarter (phone photos) has its sides
      swapped, as browsers show it.
  - A document is never saved larger than 32 MiB
    (`MAX_DOCUMENT_BYTES`), the most Larder shows (D-076): a picture that
    would take it past that is refused, and so is a save that would.
  - Pictures are stored in the zip as they are, not deflated again
    (PNG, JPEG, GIF, WebP), as LibreOffice stores them: each autosave
    then costs a copy, not a compression.
  - A manifest that names its namespace only as the default can't take
    a new entry as Larder writes them, so the picture is refused.
  - Until it is saved, the page shows it from a `blob:` URL of the
    chosen file (`Editor::show_local_picture`), given back when the
    editor closes. After a reload it comes from the server, as in D-081.
  - Undo takes the frame back; the part stays in the model, so redo
    brings it back. Saving leaves out the parts this editor added that
    nothing shows any more, with their manifest entries. Parts no undo
    or redo step can bring back are dropped from memory when the next
    picture goes in. Parts the document came with are never removed.
- Consequences: a picture is one undo step and one place in the text.
  Pictures can't yet be resized, moved or wrapped around: they sit in
  the line. Pasting or dropping a picture comes with formatted paste.
  New frame names are unique among the body's paragraphs only, as table
  names are (D-080): not in headers, footers, text boxes or notes.
- Checked: model tests (package, manifest, frame, fitting to the page,
  undo and redo, refusals), header tests for every format, LibreOffice
  (a saved document draws the picture inline), and a browser test that
  inserts one through the toolbar, sees it at once, and sees it from
  the server after a reload.

## D-083 Formatted paste (2026-12-30)
- Context: 14.2 pastes HTML from other programs, cleaned into the model.
  Until now the editor pasted plain text only.
- Decision:
  - The browser parses the clipboard's HTML with its own `DOMParser`
    (no script runs, nothing loads; no HTML parser in the bundle). The
    page copies the parsed body into plain `PasteNode`s (at most 200,000
    nodes and 256 levels, only the attributes the cleaner reads).
  - The cleaning is in `larder-odf` (`pasted_paragraphs`), pure and
    tested natively. It keeps only what the toolbar can make:
    - headings (`h1`-`h6`), quotations, preformatted text, alignment
      (`align`, `text-align`);
    - lists (`ul`, `ol`, nested; Word's `mso-list` paragraphs as
      bulleted lists, their written-out bullets dropped);
    - bold, italic, underline, strikethrough, superscript and subscript,
      from tags and from `style` (which wins: Google Docs wraps
      everything in a `<b>` its style makes normal);
    - colour and highlight as `#rrggbb` (hex, `rgb()`, a few names;
      see-through and white highlights dropped; a block's background is
      the page's, never a highlight), size in points (from `pt`, `px`,
      `em`; 1 to 400), the first font family if it is a font name the
      page shows;
    - links that pass `is_safe_link`.
  - White space collapses as HTML shows it, except in `pre` and where
    CSS `white-space` keeps it (Google Docs, code editors, Larder's own
    page). A line break that ends a paragraph shows nothing, as in a
    browser (`<p><br></p>` is an empty paragraph). Each block element
    is a paragraph; table cells too, one each. Script, style, head,
    pictures, media and form controls are left out with their content.
  - At most 10,000 paragraphs or lines and 1 MiB of text, the same
    limits as plain paste (shared constants). HTML over 4 MiB (pictures
    written into it, Word's style sheets) is left for the plain text.
    If its nodes pass 200,000, the start is pasted and the user told.
  - `Editor::insert_pasted` puts them in as one undo step. Text keeps
    its formatting over that at the caret. The first paragraph joins the
    one at the caret, keeping its kind, unless that one was empty; the
    others take their kind, alignment and list, and the last carries the
    text that followed the caret with it (pasting two paragraphs into
    the middle of a heading leaves its tail as body text).
  - Lists keep their levels and end where they ended. A pasted list
    never restyles the list it lands in: at the top level, items of the
    other kind start a list of their own. When nothing pasted is in a
    list, paragraphs pasted into a list stay in it, as plain text does.
  - Without HTML, plain text pastes as before. A clipboard holding only
    a picture (a screenshot, or an image copied from a page) inserts it
    as a picture (D-082).
- Consequences: pictures inside pasted HTML are not brought in (their
  addresses would load from other sites); copy them as files. Tables
  paste as their cells' paragraphs, not as tables. Copying within the
  editor goes through the same cleaner: titles, subtitles, quotations
  and code come back as body text with their formatting written out,
  and pictures are left out. A copy format of Larder's own would fix
  that later.
- Checked: cleaner tests (Google Docs, Word lists, white space, links,
  limits), an editor test of the single undo step, and a browser test
  that pastes HTML with a script and an `onerror` that never run, sees
  bold, a link and a heading, and keeps them after a reload, and one
  that pastes a picture file.
- Amended (14.2j): a split copied the alignment of the pasted paragraph
  before, so everything after a centred paragraph was centred. Now a
  pasted paragraph without an alignment of its own, holding exactly the
  one copied, goes back to the alignment where the paste went (for a
  paragraph of the same kind) or to its style's. A heading whose style
  centres it stays centred.

## D-084 Documents downloaded as Markdown or a web page (2026-12-30)
- Context: 14.2 offers a document as `.odt` (the file itself), `.docx`,
  `.html` or `.md`, each carrying what the model knows. This is the
  last two; `.docx` is its own step.
- Decision:
  - `Editor::to_markdown` writes CommonMark with GitHub's tables and
    strikethrough: headings (a title as `#`, a subtitle as `##`),
    paragraphs, quotations, code paragraphs as one fenced block, lists
    with their kinds (from the list style) and nesting, links that the
    page would follow, bold, italic and strikethrough.
    - Every item gets its marker, whatever it starts with (`- - a` for
      one that starts with a list); its content is indented by its
      marker's width, so `100.` items keep theirs.
    - Text Markdown reads as marks is escaped (`!` only before `[`, `&`
      only before what would make a character reference). Each line's
      start is made safe: leading spaces and tabs go (they would make
      code), and a line starting with `-`, `+`, `=` or a number and
      `.`/`)` is escaped.
    - Emphasis uses `**`, `*`, `~~` where CommonMark's flanking rules
      let them read, and `<strong>`, `<em>`, `<del>` otherwise (next to
      punctuation, across a line break, touching other marks).
    - A table whose cells hold one line each is a pipe table, its first
      row the header, at its list's indent; otherwise its cells are
      paragraphs. Objects show their text (a note's citation, a field's
      text, `[Picture]`). Lists past 48 columns of indent go no deeper.
    - At most `MAX_MARKDOWN` (8 MiB), else no export.
    - Checked against cmark-gfm by hand: each test's output reads as
      meant.
  - `Editor::to_web_page` is the page Larder shows, as one file: its
    own style sheet (the page's look, with a print layout), the
    pictures written in as `data:` URLs (only PNG, JPEG, GIF, WebP and
    BMP, by their bytes), and the file's name as its title. Within
    `MAX_HTML` before the pictures go in and `MAX_WEB_PAGE` (64 MiB)
    after: a picture shown many times is encoded once but counted each
    time, so a small file can't make a huge page. The pictures go in in
    one pass over the page.
  - `GET /api/v1/libraries/{id}/export?path=&format=md|html` converts
    on the server within the two server-wide render permits it shares
    with previews (taken before the read), and sends an attachment named after the document,
    with nosniff and the sandbox CSP. 404 for what Larder can't read.
  - The file page of a readable document shows "Markdown" and "Web
    page" beside Download. They convert what was last saved; the
    editor saves within moments of a change.
- Consequences: Markdown has no underline, colours, sizes, fonts,
  alignment or highlight, and these are left out; so are notes' bodies,
  comments and pictures. Encrypted libraries get no conversion (the
  server can't read them) until the browser does it (14.2, encrypted
  documents).
- Checked: model tests of both exports (structure, escapes and line
  starts, emphasis fallbacks, list markers and indents, tables in lists,
  the size limits, a picture shown many times, base64, a LibreOffice
  document with a picture), a database test of the
  endpoint (types, names, CSP, bad format, a broken file, signed in
  only), and a browser test that downloads both from the file page.

## D-085 Documents downloaded as Word files (2026-12-30)
- Context: the last of 14.2's downloads (D-084): `.docx`, written by
  Larder's own code; the `zip` crate it already uses for OpenDocument
  packages makes the package. No new dependency.
- Decision:
  - `Editor::to_docx` writes WordprocessingML: `document.xml`,
    `styles.xml`, `numbering.xml`, the relationships, the content types
    and the pictures under `word/media`, each picture once however
    often it is shown.
  - Each run carries its whole look as Word properties: font, size,
    bold, italic, underline, strikethrough, colour, highlight (as
    shading, which takes any colour), superscript and subscript. The
    look comes from the paragraph's style and the spans over it.
    Paragraphs carry their alignment, spacing and indents (a negative
    first line as a hanging indent), and a page break before. Headings, title, subtitle, quotation and code also
    name Word styles, so Word's outline and navigation see them.
  - Lists: one `abstractNum` per list style, its nine levels' kinds
    from the style; one `w:num` per list, sublists included, each
    starting again at 1 (`startOverride`). An item's first paragraph,
    wherever it is, gets the marker; its later ones are indented
    without one.
  - Tables span the text width with equal columns and a thin grid.
    Column spans become grid spans, row spans vertical merges, and
    header rows repeat. A table without rows is left out; a row without
    cells gets an empty one, as Word needs.
  - Links point to their targets (only those the page follows). Notes
    show their citation, raised. Fields show their text, and a picture
    Larder can't carry shows `[Picture]`.
  - The page size, orientation and margins (zero included) come from
    the page layout.
  - Every number written is a whole number within what Word takes (22
    inches on the page, its largest drawing, its font sizes), whatever
    the document says. Text and attributes leave out characters XML 1.0
    can't hold, and link targets are percent-encoded as for Markdown.
  - The XML parts together stop at `MAX_DOCX_XML` (64 MiB), counted as
    they are written (numbering and relationships by estimate), else no
    export. Each picture is stored once.
  - The download is `format=docx` on the export endpoint, "Word" on the
    file page.
- Consequences: notes' bodies, comments, frames that aren't in the line,
  table widths and cell colours, and styles beyond those above are not
  carried. WebP pictures go in as they are; Word versions before 2019
  may not show them.
- Checked:
  - tests that unzip the file, check every part is well-formed XML, and
    find the kinds, formatting, links, lists and sublists counting
    again, tables with spans, merges and header rows, the paragraph
    numbering past covered cells, a picture stored once and shown
    twice, escaped titles, clamped numbers and the size limit;
  - LibreOffice opens a file with all of them and draws them as Larder
    does;
  - a database test of the download and a browser test from the file
    page.

## D-086 Documents in encrypted libraries (2026-12-30)
- Context: 14.2 says the editor works in encrypted libraries. The
  server holds their files sealed (D-039, D-041), so it can neither
  render, edit nor convert them; the browser has the key.
- Decision:
  - In an encrypted folder, a text document (`.odt`, `.ott`, up to
    `MAX_DOCUMENT_BYTES`) opens over the folder, the whole window. Who
    may change the library gets the editor; others get the page drawn
    to read. Both decrypt the file in the browser
    (`sealed_files::open_bytes`, which also gives the version read).
  - The editor (`DocumentEditor` with `sealed`) draws the page itself
    and shows the pictures from `blob:` URLs of their decrypted bytes.
  - Saves go through `sealed_files::save_bytes`, which:
    - chunks the document as uploads do;
    - seals each chunk with the library key;
    - sends the chunks the server lacks;
    - commits with `POST /files` and `base`, so the version check and
      the conflict handling (D-075) are the same as for plain files.
    The body is written as JSON text, because the base is a number a
    JavaScript value can't hold exactly without a cast.
  - A copy kept after a conflict is named as for plain files, its name
    sealed and stored before the save. The folder then reloads to show
    it.
  - Markdown, web page and Word downloads are converted in the browser
    from the saved file (`download_sealed`), with the same code and
    limits as the server's (D-084, D-085). "Download" gives the file
    itself, decrypted, as before.
  - The editor of a sealed document turns off the browser's spelling
    check, which may send the text to an outside service.
  - Each save checks that the library is still unlocked in the browser:
    locking it, or logging out, in another tab stops this one saving.
  - A document opening waits for the saves under way, so closing and
    at once reopening a document opens what was just saved, not the
    version before (which would end in a false conflict).
  - Opening refuses a listing whose sealed chunks are longer than the
    chunker makes them, so a damaged or hostile listing can't make the
    browser buffer without bound.
  - larder-app now uses larder-chunk, an in-repo crate already in the
    browser bundle through larder-wasm: no outside code is added.
- Consequences: nothing about the document reaches the server in the
  clear. Sealing is deterministic within a library (D-039), so a save
  sends only the chunks that changed; a document under the smallest
  chunk (1 MiB) goes up whole each time. A chunk upload may take a
  minute plus a second per 16 KiB. In the browser a document of 32 MiB
  can take three or four times that in memory while it is opened or
  saved.
- Checked: a browser test that makes an encrypted library, uploads a
  LibreOffice document with a picture, edits it in the browser, sees
  the picture from a `blob:` URL, saves, closes and reopens it with the
  edit, and downloads it as Markdown and Word converted in the browser. Not
  tested: the copy after a conflict in an encrypted library, and the
  read-only page; both were only reviewed.

## D-087 Plain text and Markdown editing (2026-12-30)
- Context: 14.3 asks for a plain editor of text, Markdown, CSV and code
  files up to 1 MiB, saved with the version check of D-075, and a
  Markdown preview beside it.
- Decision:
  - The file page keeps its viewer. Those who may change the library
    get an "Edit" button on text and Markdown files of up to 1 MiB that
    are valid UTF-8 and whose lines all end the same way. The page says
    so to writers when a text file doesn't qualify. "Edit" opens the
    same page with `&edit=1`; "Done" saves the last edits, then goes
    back, so the read view shows them. Back leaves the editor too, and
    both ways read the file afresh. Rename and Delete are hidden while
    editing, so the last edits can't be saved where the file was.
  - Only with `edit` does `file_preview` send the whole text and its
    version, and only to writers, without the rendered Markdown, which
    the editor draws itself; the read view sends what it did.
  - The editor is a text area. Saves go two seconds after the last
    edit (Ctrl+S at once) as a PUT over the version read, with the
    document editor's save code: on a conflict the edits stay, and "Save
    my copy" puts them beside the file as "name (my copy <time>).ext";
    if that fails, the buttons stay to try again.
  - Edits left when the page goes are saved then, after any save on its
    way: tried twice, and put in a copy if the file changed meanwhile
    or the text grew past 1 MiB. Nobody can be told after that.
  - A text area gives back "\n" line ends. A file written with "\r\n"
    is saved with "\r\n" again. Files mixing them, or with a lone "\r",
    are not edited, as an edit would change every line end. The text is
    set from the script; the page's HTML holds one more first line end,
    which the HTML parser drops.
  - Markdown is drawn beside the text by the viewer's renderer (D-028),
    which now also builds for the browser: pulldown-cmark, already a
    dependency of larder-app, goes into the WASM bundle (pure Rust,
    nothing new in Cargo.lock). Nothing in the text becomes active, as
    in the viewer.
  - Saves past 1 MiB are refused with a message, so a file stays one
    the editor can open again.
  - Encrypted libraries are not covered: their text files keep the
    preview (D-041); editing them is later work.
- Consequences: CSV keeps its table view, and is edited as text.
- Checked: a browser test that opens a Markdown file with "\r\n" line
  ends for editing, edits it, sees the preview, finds it saved with
  "\r\n", edits and at once presses "Done" and sees the edit, then
  meets a save made elsewhere and keeps its edits as a copy; a file
  with mixed line ends has no "Edit". A unit test pins which line ends
  are taken. Not tested: leaving the page mid-save or after a failed
  save; reviewed only.

## D-088 Word files shown, and opened as documents (2026-12-30)
- Context: 14.4 asks for `.docx` previews rendered on the server, and an
  "Open in editor" that makes an `.odt` copy beside the Word file with
  basic formatting kept, the original untouched, reading hostile input
  within the limits of 14.1.
- Decision:
  - One importer serves both: `Editor::from_docx` (larder-odf) reads the
    Word file into a new text document. The preview renders that
    document as any other; "Open in editor" saves it beside the Word
    file as "name.odt", or "name (n).odt" if taken.
  - The importer reads the zip within the `Limits` (the same reader as
    OpenDocument, without asking for its `mimetype`), and every XML part
    with the same depth and node caps. Past any limit the file is
    refused, never cut short:
    - all text counts against `max_text`, and so does a share for each
      paragraph, run, picture and table cell (covered and padding cells
      included), so a small file can't make millions of them;
    - tables are at most 64 grid columns (Word's own limit is 63);
    - at most 2,000 kinds of formatting; each is made once, and runs
      that show nothing make none;
    - pictures together stay within `MAX_DOCUMENT_BYTES`.
  - Kept:
    - kinds of paragraph from style names ("heading N", "Title",
      "Subtitle", "Quote", "Intense Quote", "HTML Preformatted") or
      outline levels (0 to 8 headings, past the sixth shown as the
      sixth; 9 body text), following `basedOn` at most 16 deep;
    - alignment;
    - lists: bulleted or numbered per level from `numbering.xml`,
      through list styles (`numStyleLink`) and a list's own overrides;
      the list and level each from the paragraph, else its style;
      nested levels inside the item before, a nested level of another
      list id included, as Word and Larder's own Word files write them;
      the same list after a paragraph or table goes on counting
      (`text:continue-numbering`). The preview, like the editor's own
      split lists, still counts each list from 1: a follow-up;
    - bold, italic, underline, strikethrough, superscript and subscript,
      from styles and from the text;
    - fonts, sizes, colours and highlights only where set on the text:
      styles' fonts would bury it;
    - external links that pass `is_safe_link`; links within the
      document (`w:anchor`) keep their text only;
    - tables with column spans, joined cells and header rows. A cell
      joined to nothing as wide above it, or across the header's edge,
      is a cell of its own, its content kept;
    - raster pictures at the size the Word file shows them, with their
      description.
  - Dropped: hidden text (by the run or its styles) and deleted text,
    field codes (their results stay), symbols (`w:sym`, private font
    characters), other drawings (shapes, charts, EMF and WMF), comments,
    notes, headers and footers, page setup.
  - Both ISO 29500 namespaces (transitional and Strict) are read.
  - A picture is stored as `Pictures/` and its path in the Word file
    (targets' `%XX` escapes undone), or, where that path can't be a
    part name (a space, other letters), `Pictures/larder-word-` and the
    path in hexadecimal. `word_picture_source` turns either back, so
    the preview's picture endpoint reads it straight from the `.docx`,
    one zip entry, without converting the file again.
  - The file page shows a `.docx` as a document, with "Open in editor"
    for writers. A Word file is neither edited in place nor offered as
    Markdown, web page or Word downloads.
  - Not in encrypted libraries: the server can't read their files
    (D-041). Their Word files keep the download only.
- Consequences: Word files show at once, and edit as OpenDocument.
  Formatting the editor has no control for is lost in the copy.
- Checked:
  - tests on Word files that LibreOffice made (headings, emphasis,
    colour, link, nested and numbered lists, centring, table, picture at
    its shown size);
  - a round trip through Larder's own Word files;
  - hand-made files: spans and joined cells, header rows, hidden,
    deleted and unsafe content, style loops, Strict namespaces, damaged
    and oversized files, pictures out of reach, pictures with spaces
    and other letters in their names, wide and huge tables, thousands
    of formats and pictures, fields, page breaks, alternate content,
    styles that hide text, outline levels, list styles, overrides and
    lists that go on counting, cells joined to nothing;
  - LibreOffice opens the `.odt` made and shows it as the Word file;
  - a browser test of the preview with its picture and of "Open in
    editor".

## D-089 Spreadsheets shown as tables (2026-12-30)
- Context: 14.4 asks for `.xlsx` previews as tables, one per sheet, and
  the same for `.ods`, rendered on the server and reading hostile input
  within the limits of 14.1. Spreadsheet editing, with its full model,
  is Phase 16; this is a preview only.
- Decision:
  - `larder_odf::spreadsheet_html` reads `.ods` and `.ots` (OpenDocument)
    and `.xlsx` (Excel) into a small grid of shown text and writes HTML:
    links to the sheets, then each sheet as a table with its column
    letters and row numbers. Every value is escaped. No script: the
    sheet links are anchors.
  - What a cell shows:
    - OpenDocument keeps the text the program that saved it showed, so
      that is shown (its paragraphs, spaces, tabs and line breaks; notes
      and comments left out), else its value.
    - Excel keeps values only: shared, inline and rich strings, booleans
      as TRUE and FALSE, errors and formula strings as written, and
      numbers in their cell's number format, each format read once:
      decimals (at most 30, rounded as Excel does: to 15 significant
      digits, then half away from zero), thousands, a trailing comma
      for thousands, percentages, scientific notation, literal text
      and currency symbols, sections for positive, negative and zero
      values (an empty one shows nothing), and dates and times (both
      1900, with Excel's 29 February 1900, and 1904 systems; elapsed
      `[h]` time doesn't wrap). Dates and times are written as ISO 8601
      (`2024-03-01 14:30`), whatever the format's order and names:
      locales are left out. Fractions, text between digits (`000-0000`)
      and codes longer than Excel's 255 characters show as General.
    - Numbers, dates and times are aligned right.
  - Merged cells are kept (OpenDocument spans, Excel `mergeCells`),
    clipped to what is shown and to cells already covered. Formatting,
    charts, pictures and comments aren't shown, nor hidden sheets,
    rows and columns, in either format (a hidden column shows empty).
  - Hostile input: the zip and every part are read within the `Limits`.
    Repeated rows and columns are counted, not made, and nothing is
    read or copied past what is shown or what the budget allows; an
    Excel sheet's part is read once, however many sheets name it.
    Merges cost the shown grid at most. Shown: at most 1,000 rows and
    100 columns a sheet, 256 sheets, 200,000 cells and `max_text` of
    text in all, and `MAX_HTML` of HTML (checked after each cell). Past
    any of them a note says what is left out and offers the download.
    A cell's text stops at 2,000 characters, an ellipsis saying so.
  - Shared with the Word import (D-088): `ooxml.rs`, the package's
    relationships and main part.
  - The page shows spreadsheets with the new `Spreadsheet` viewer, for
    shared links too. Encrypted libraries keep the download only (the
    server can't read their files, D-041).
- Consequences: spreadsheets show at once, in the look of a grid.
  Excel number formats are approximated; OpenDocument cells show as
  saved.
- Checked:
  - LibreOffice's `.ods` and `.xlsx` of one workbook show the same:
    formats, a merged cell, a formula's value, two sheets, other
    letters and line breaks;
  - a hand-made workbook with every kind of Excel cell, a 1904 date, a
    hidden sheet and a merge;
  - escaping in both formats; a million repeated rows of 16,384 cells;
    the cell limit; long text repeated over 256 sheets; a cell of
    200 million spaces; a sheet named 300 times; staircase merges over
    256 sheets; more than 256 sheets; hidden sheets, rows and columns;
    rows spanned; Excel rows out of order and far away; empty sheets;
    files of the wrong kind;
  - number formats, including rounding, sections, elapsed time and
    scaling (unit tests);
  - a browser test of both files and their sheet links.

## D-090 Presentations shown as slides (2026-12-30)
- Context: 14.4 asks for `.pptx` previews as slides with text and
  pictures, and the same for `.odp`, rendered on the server within the
  limits of 14.1. Presentation editing is not planned (the owner,
  2026-12-29).
- Decision:
  - `larder_odf::slides_html` reads `.odp` and `.otp` (OpenDocument)
    and `.pptx` (PowerPoint) into slides of placed shapes and writes
    HTML: each slide a box of the deck's aspect ratio, each shape placed
    by shares of it (`left`, `top`, `width`, `height` in percent), text
    sized in `cqw`, shares of the slide's width, so a slide scales as a
    whole. The box's `aspect-ratio` is width over height, so slides
    wider than 1,000 points (A3, PowerPoint's largest) keep their shape. Every value is escaped; numbers are written by Larder, finite
    and bounded.
  - Shown: text with its paragraphs, bullets and levels, alignment,
    bold, italic, underline and size, and where it sits in its shape
    (top, middle, bottom); raster pictures, loaded from the file through
    the document picture endpoint (D-081), others marked as a picture;
    tables with their spans. PowerPoint placeholders without a place of
    their own take their layout's, else their master's, by index and
    type (a layout's placeholder without a place defers to the
    master's); groups map their children's coordinates; `normAutofit`
    scales text; a bullet in a symbol font (Wingdings, Symbol, Webdings,
    or a private-use character) shows as "•"; `mc:AlternateContent`
    shows its first choice, as Word import does. Slides with `show` "0"
    or "false" are hidden. OpenDocument text takes its look from
    automatic and common styles (paragraph, text, graphic and
    presentation families, through their parents), collapses white
    space as the standard says (`text:s` keeps it), and gives empty
    lines and list headers no bullet. A shape with only a
    `draw:transform` is placed by its move; turns aren't shown.
  - Not shown: fills, lines and shapes without text, themes and
    backgrounds, masters' own shapes, animations, notes, charts and
    other drawings, empty placeholders, hidden slides. Sizes a file
    doesn't set are a placeholder's usual (titles 40 pt, bodies 24 to
    28 pt, other text 18 pt). OpenDocument lists all show "•".
  - PowerPoint pictures are named as Word's are (D-088):
    `Pictures/` and their path in the file, or that path in
    hexadecimal; `office_picture_source` turns either back. The naming
    moved to `ooxml.rs`, shared by both.
  - Hostile input: the zip and every part are read within the `Limits`;
    a slide part, layout, master or relationships part is read once,
    however often named, and entries are found through an index.
    Shown: at most 300 slides, 20,000 shapes in all, 20,000 bytes of
    text a shape, `max_text` of text in all (each paragraph, run and
    cell counted as 16 bytes more, for its markup), 100 by 100 cells a
    table, groups and lists 16 deep. Once the text is spent no more
    shapes are read. The HTML stops after the paragraph, cell or shape
    that takes it past `MAX_HTML`, still well formed. Past any limit a
    note says what is left out.
  - The page shows presentations with the `Slides` viewer, for shared
    links too. Pictures load through the signed-in picture endpoint
    (D-081), so a visitor to a shared link who isn't signed in sees
    them broken, as in documents: a follow-up in PLAN.md. Encrypted
    libraries keep the download only (D-041).
- Consequences: presentations show at once, as slides of their shape.
  Their look is approximate: no theme colours or backgrounds.
- Checked:
  - LibreOffice's `.odp` and `.pptx` of one deck show the same: a title
    slide, bullets with a nested level, bold, other letters, a picture
    at its place and a table;
  - hand-made PowerPoint files: placeholders placed by their layout,
    by type and index, and by the master when the layout's has no
    place; sizes, `normAutofit`, levels, bullets, `buNone` and symbol
    fonts; groups; `AlternateContent`; pictures that can't be shown;
    table spans; hidden (`0`, `false`) and repeated slides; escaping;
    300 and more slides; 25,000 shapes; a flood of placeholders; 300
    slides on a layout with long relationships; one slide past
    `MAX_HTML`; deep groups, noted; long text; files of the wrong kind;
  - OpenDocument files: hidden slides, nested lists, list headers and
    empty lines, empty placeholders, text in shapes, A3 slides, tables
    with covered cells, `text:s` and white space, a moved shape;
  - lengths, group transforms with child offsets, moves, white space,
    symbol fonts and bounded numbers (unit tests);
  - a browser test of both files, their slides and pictures.

## D-091 Content search: index and plain text (2026-12-30)
- Context: Phase 15 adds the words inside files to search (the owner,
  2026-12-29): one language per server, set by an administrator, the
  first 1 MiB of text per file, PostgreSQL's own full-text search. 15.1
  covers the index and plain text.
- Decision:
  - **Storage** (migration 0022): `content_text` holds the text indexed
    for each content hash, so copies are indexed once: the text (at
    most 1 MiB, kept for snippets and for reindexing in another
    language), its language, its `tsvector` (GIN index) and when it was
    indexed (an index, for newest-first reading). `search_settings` holds
    the language, `simple` ("any language") until 15.4 adds the
    setting. Only current files are covered: old versions and the trash
    aren't searched.
  - **Queue**: `search_queue` lists file versions to index, each with a
    number from a sequence. Statement triggers on `entries` (insert and
    update, with transition tables) add the versions a statement wrote
    in libraries that aren't encrypted, once per statement over all its
    rows (D-015); a version already queued gets a new number. The
    indexer takes off only the rows it read with the numbers it read, so
    a rename or restore while a batch runs is not lost. No foreign key
    (its check runs per row): maintenance deletes rows whose version is
    gone. The migration queues every live file, so files there before
    it are indexed after it.
  - **Indexer**: a task of `larder serve` takes the 32 versions queued
    last, newest first, so new files are searchable within seconds of
    their commit even while older ones wait, and looks at the queue
    every 2 seconds once it is empty. Versions already indexed, no
    longer a live file, in an encrypted or deleted library, or with no
    name of a text format among their copies are taken off the queue
    unread. The rest are read (the first 1 MiB, 4 MiB for markup), their
    text extracted on a blocking thread, and indexed with the queue rows
    taken off in one transaction, a savepoint per file, oldest first so
    the newest is indexed last. A text with more words than one
    `tsvector` holds (1 MB) is halved, up to four times. A file that
    can't be read, still has too many words, or that the database
    refuses is logged and not tried again; the rest of the batch goes
    on.
  - **Formats**: the formats shown as text, and Markdown
    (`larder_core::indexed_text`): text, CSV, JSON, code read as they
    are; HTML, XML, SVG and Vue without their tags, comments, scripts
    and styles, with CDATA kept as text, inline tags (`<b>`, `<span>`…)
    not splitting words, and the common character references read
    (other named ones stay as written). One pass:
    a hostile file costs no more than its length. Invalid UTF-8 is
    replaced, and control characters but tabs and line ends are left
    out. Equal bytes are one content: a file of another type with the
    same bytes as a text file is found too.
  - **Removal**: hourly maintenance deletes texts no live file of a
    library that isn't encrypted or deleted has, holding off new queue
    rows meanwhile; a batch keeps queued any version it skipped as
    indexed whose text maintenance deleted, so a file restored while
    maintenance runs is indexed again. Search only finds live files, so
    a deleted file stops matching at once. Larder can't undelete a
    library; if that is added, it must queue the library's files again.
  - **Search**: the search page shows content matches below name
    matches, at most 50, newest contents first, each with a snippet
    (`ts_headline` over the first 20,000 characters, the words marked
    with control characters indexed text never holds, shown as
    `<mark>`; a match further in shows the text's start, unmarked).
    Queries use web search syntax (`websearch_to_tsquery`): words,
    "phrases", `or`, `-word`. A query with no word to look up (only
    `-word`s) finds nothing, as does one over 1,000 characters: either
    would read every text. Access is name search's (D-058, D-067):
    libraries opened whole, and below folders shared with the user.
    The scopes are found first and passed to the content query as
    values, with the language, in one repeatable-read transaction so a
    share taken back between the two isn't used; the query is planned
    for its own
    values (`plan_cache_mode = force_custom_plan`, for that transaction
    only): how common the words are and how many files the user's
    libraries hold decide whether the newest contents, the word index
    or the user's files are read first. The word statistics keep 1,000
    entries (`SET STATISTICS 1000`), so a rare word is known as rare.
  - Encrypted libraries are never indexed: the server can't read them.
    The empty result says so.
- Benchmark (`bench_content_search` in larder-service, ignored; release
  build, dev PostgreSQL in its container on the shared SATA SSD array):

  | What | Result |
  |---|---|
  | indexing 1,000 files of 4 KiB through the queue | 1.3 s, 790 files/s |
  | rare word, owner of 100,000 indexed files | 21 ms |
  | common word (in about 90 % of files) | 6 ms |
  | two words | 17 ms |
  | phrase of common words | 7 ms |
  | a word in no file | 2 ms |
  | common word, a user who can open no library | 0.5 ms |
  | common word, a user with 200 of the oldest files | 12 ms |
  | rare word, the same user | 12 ms |
  | snippets of 50 texts of 1 MiB, the word 15,000 characters in | 50 ms |
  | copying a folder of 20,000 files, queued | 414 ms |
  | the same copy without the queue's trigger | 348 ms |

  Every query is under the 100 ms target. Snippets over the first
  50,000 characters took 138 ms for the 50 large texts, so the window
  is 20,000. Before the scopes were passed
  as values, the last case took 658 ms; before the statistics target, a
  word in no file took 186 ms; before indexing a batch in one
  transaction, indexing ran at 57 files/s.
- Consequences: text files are searchable by their words seconds after
  they are written. Office files follow in 15.2, PDFs in 15.3, the
  language setting and the index's administration in 15.4. Results are
  newest first, not ranked by relevance: ranking would read every
  match.
- Checked: database tests for finding contents through whole libraries
  and folder shares and never another user's, tags and scripts left
  out, the query syntax, snippets, copies indexed once, new versions,
  removal after deletion and by maintenance, texts too long for the
  index shortened, renames not read again, folder shares through
  groups, libraries shared with everyone, deleted libraries, encrypted
  libraries never queued, a rename and a deleted text while a batch
  runs, any copy's text name enough, queries with no word; unit tests for markup,
  hostile markup, clean bodies, snippets and the text formats; a
  browser test of a content search, its marks and the link to the file.

## D-092 Content search: office files (2026-12-30)
- Context: 15.2 adds the words of office files to content search
  (D-091): the formats Larder previews (D-088, D-089, D-090).
- Decision:
  - **Formats** (`larder_core::indexed_text`): `.odt`, `.ott`, `.ods`,
    `.ots`, `.odp`, `.otp`, `.docx`, `.xlsx` and `.pptx`, files up to
    32 MiB as stored, as previews take (D-082). Bigger ones are logged
    and not indexed. Of the names a content's copies have, an office
    one decides how its bytes are read.
  - **What is read** (`larder_odf::office_text`): only the parts that
    hold words, from a zip opened once, each part unpacked once and
    read once however many sheets or slides name it:
    - OpenDocument: `content.xml` (after the `mimetype` and manifest
      checks every OpenDocument read makes), the text of paragraphs
      and headings wherever they are (tables, frames, notes, comments),
      each paragraph apart, spaces, tabs and line breaks kept. Left
      out: text deleted under tracked changes, comments' authors and
      dates, note numbers, shapes' titles and descriptions. Sheet names
      aren't words here.
    - Word: the main part, then headers, footers, footnotes, endnotes
      and comments; the text of runs, with their tabs and breaks, each
      paragraph apart (text boxes too). Deleted text, field codes, tab
      stops and the fallback copy of `mc:AlternateContent` are left out.
    - Excel: each sheet's name, then its cells row by row, shared
      strings put in their cells (so strings no cell uses aren't
      words; at most 1,048,576 kept, in one string), inline strings,
      and values: numbers as stored (a date is its serial number),
      formula results, not formulas. Phonetic readings are left out.
    - PowerPoint: the slides in the presentation's order, each followed
      by its notes; DrawingML text, each paragraph apart, without slide
      numbers and dates filled in by fields.
    - Hidden sheets and slides are read, unlike in previews: their words
      are in the file anyone who can open it gets.
  - **Limits**: 32 MiB unpacked a part, 64 MiB all parts together, at
    most 4,096 parts (relationships and notes count). Only the first
    32 MiB of a larger part is unpacked and read (a small file that
    unpacks to gigabytes costs 32 MiB), and once the total or the count is
    reached the words read so far are the file's; a file that reaches
    it before any words is refused. Parts holding words are read as a
    stream of XML events, not built into trees; relationship parts,
    small, are. Reading stops once 1 MiB of text is gathered. A part
    that turns out malformed partway gives the words before the fault;
    unreadable relationships leave out what they lead to.
  - A file that isn't a zip, has no main part (a zip of another kind),
    isn't OpenDocument where it should be, or is protected with a
    password is logged and not tried again (D-091).
- Benchmark (`bench_office_text` in larder-odf, ignored; release): a Word
  file of 30 MiB of XML, 105 KiB zipped, gives its first 1 MiB of text
  in 23 ms, and all 18 MB of its text in 117 ms. A presentation naming
  one 6 MiB slide 4,096 times reads it once (a test).
- Consequences: office files are found by their words like text files,
  with snippets of their text. Excel dates are found by their serial
  numbers, not as shown; showing them as formatted would need the
  number formats the preview reads (D-089), left for later. Word and
  slide reading here is separate from the previews' readers, which
  build trees of whole parts for layout; they share the relationship
  readers.
- Checked: tests of the words of each fixture format; the text limit
  (never inside a character, nothing after a cut); a part far past the
  entry limit read only that far; the total keeping the words before
  it; files that aren't zips and zips of another kind refused; tracked
  changes, Word fallbacks, tab stops and field codes left out;
  paragraphs inside paragraphs (comments, notes, frames, Word text
  boxes) kept apart, comment authors, note numbers and titles left out;
  a slide named 4,096 times read once, its notes read and their filled
  in fields left out; Strict names, inline strings, phonetic readings,
  hidden sheets, a sheet named twice, an attribute of another namespace
  called `id`; malformed parts; a database test that finds each fixture
  by its words, a copy named as text read as Word, and a broken `.docx`
  logged; the format list in larder-core.

## D-093 Content search: administration (2026-12-30)
- Context: 15.4 of the plan: administrators see the index, set its
  language, rebuild it and can turn content search off (the owner,
  2026-12-29: one language per server, set by an administrator).
- Decision:
  - **Admin, Storage** gains a Content search section: the index's size
    on disk (texts and word index, `pg_total_relation_size`), the
    contents indexed in the current language since the last rebuild,
    the files waiting, and the files whose words couldn't be read, the
    latest 100 listed with their library, reason and time.
  - **No file names** in that list: administrators see metadata, not
    content (D-047, D-049), and no admin page shows a file's name. The
    library and the reason say where to look. The owner kept names
    hidden (2026-12-30).
  - **Failures** (migration 0023, `search_failures`) are recorded per
    file version when a file can't be read or the database refuses its
    text, in the batch's transaction, instead of only logged. A version
    taken off the queue again loses its old failure (read again, or no
    longer a format whose words are read); maintenance deletes failures
    no live file has.
  - **Off switch** (`search_settings.enabled`): off, the indexer reads
    nothing and searches find nothing by contents; the search page says
    only names are searched. The queue keeps filling, so turning search
    on again indexes what changed meanwhile, newest first.
  - **Language**: any built-in PostgreSQL text search configuration
    (`pg_ts_config` in `pg_catalog`), compared by name; `simple`, shown
    as "Any language (words as written)", stays the default. A language
    stems words (“plans” finds “plan”). The switch and a new language
    are saved in one transaction, and a new language rebuilds the
    index. Words are looked up in the new language, so until a file is
    read again its contents aren't found; the form says so.
  - **Rebuild**: every live file of a library that isn't encrypted or
    deleted is queued in version order (newer versions read first, rows
    locked in one order), failures are forgotten, and
    `search_settings.rebuilt_at` is set. A text read before it counts as
    not indexed, so it is read again, but is searched until then.
    `content_text.read_at` says when a text was last read;
    `indexed_at`, which orders results, stays when it was first
    indexed, so a rebuild doesn't reorder them.
- Consequences: an administrator can see whether the index keeps up and
  where files fail, and change how words are read without a command
  line. Rebuilding a large server reads every file again in the
  background, new files first; the queueing statement runs in one
  transaction, which for a very large server holds the queue's rows for
  its duration.
- Checked: a database test of members refused, the figures and the
  failure list, off finding nothing and indexing nothing until on,
  rebuild queueing everything, keeping results and their order and
  first indexed times, failures retried, an unknown language refused,
  English stemming after the change, a failure going when its file is
  renamed to another format, when its words are read after all, and
  with its file; a browser test of the section, the failure list
  without file names, saving the switch and language, the search
  page's note when off, and the rebuild.

## D-094 Content search: PDF text (2026-12-30)
- Context: 15.3 of the plan: PDFs found by their words, each read on its
  own with a time limit and a memory cap, a failure skipped and logged.
  The owner approved hayro-syntax and hayro-cmap (2026-12-30) after a
  comparison read from the crates' sources: pdf_oxide, even without its
  default features, brings 115 crates and about 7,900 uses of `unsafe`;
  hayro-interpret 48 crates and about 2,800, as it turns on image
  decoders and hayro-syntax's `unsafe` feature. hayro-syntax without its
  default features, with hayro-cmap without embedded CMaps, adds three
  crates (hayro-syntax, hayro-cmap, hayro-postscript; ~31,000 lines); the
  rest (miniz_oxide, adler2, rustc-hash, smallvec) Larder already had.
- Decision:
  - **larder-pdf** (new crate, pure, server-only) reads a file's text.
    hayro-syntax parses the file; larder-pdf reads each page's content
    streams and the forms they draw for the text operators (`Tj`, `TJ`,
    `'`, `"`, with `Tf`, `Td`, `TD`, `Tm`, `T*`, `Tc`, `Tw`, `Tz`, `TL`,
    `q`/`Q`, `cm`, forms' `/Matrix`), and turns codes into text through the font's `ToUnicode`
    map, else a simple font's encoding (Standard, WinAnsi, MacRoman and
    `Differences`, glyph names read by the Adobe Glyph List's rules for
    `uniXXXX`, `uXXXX`, ligatures and suffixes). Composite fonts split
    codes by their CMap's code ranges (Identity-H/V two bytes). Symbol
    fonts without a map give no text; a composite font without
    `ToUnicode` gives none (its CIDs aren't letters).
  - **Gaps by position**: the pen is followed with the fonts' widths
    (`Widths`, `W`/`DW`, `MissingWidth`; 500 when none), and a space is
    left where it jumps forward by more than 0.15 of the font size or
    back, a line end where it moves across the line, a blank line
    between pages, measured on the page (the text matrix through the
    current transformation matrix) along the text's own direction, so
    text placed by `cm` and rotated text read the same. Invisible text (render mode 3, the text layer
    of scans read by OCR) is read like any other.
  - **Limits in the reader** (`PdfLimits`): 1 MiB of text, 256 MiB of
    content streams, font maps and forms decoded in total (FlateDecode
    inflated by Larder up to what is left; other filters, rare in
    content, through hayro), 20 million operators and characters, forms
    16 deep, a form never inside itself, 256 levels of `q`, 64 code
    ranges a CMap. Past a limit the text read so far is kept. A file
    that isn't a PDF, needs a password or is encrypted in a way hayro
    doesn't support fails, each with its own reason.
  - **A process of its own**: hayro decodes the streams it needs to open
    a file (object and cross-reference streams) without a size limit,
    so a limit in Larder's code can't cover it. The indexer runs
    `larder read-pdf-text` (hidden from `--help`) as a child of the same
    executable (`/proc/self/exe`, which still works after an upgrade
    replaced the file), with an empty environment, in `/`. `main`
    handles that command before it starts the tokio runtime, so the
    child is one thread. It lowers its own limits before reading
    anything: 1 GiB of data (`RLIMIT_DATA`: writable memory mapped,
    which counts what is used, not the address space glibc's arenas and
    mimalloc reserve in large pieces; `RLIMIT_AS` would make the limit
    depend on the allocator and the number of cores), 20 s of CPU, no
    files written (so run by hand, its output must go to a pipe), no
    core dumps; a hard limit already lower stays, and if setting one
    fails it reads nothing. It
    reads at most `MAX_PDF_BYTES` (64 MiB; larger PDFs fail) from
    standard input and writes the text to standard output; exit 1 with
    the reason on standard error for a file it can't read, 2 for
    anything else. The indexer kills it after 20 s of wall time (it
    reads one file at a time, so a slow file holds up the rest). A
    crash, a limit reached or a kill fails that file only, recorded as
    a failure (D-093) and not tried again. A reader that can't run
    (the child not starting, its pipes failing, exit 2) is not the
    file's fault: the version stays queued (`IndexReport::deferred`)
    and the indexer waits a minute before its next batch.
  - `index_queued` takes the reader as a `ReadPdf` (none: PDFs aren't
    text). Of a version's names, an office one comes first, then a PDF,
    then markup and text.
- Consequences: a user can still slow indexing down with PDFs that
  each take the full 20 s, about ten minutes a batch of 32; the
  failures list shows them. PDFs with text are found, with snippets; scans without
  a text layer are not. Text order is the order a file draws it, which
  is reading order for most writers but not all (columns drawn across,
  for one). One child process per PDF costs a few milliseconds each.
  hayro gives a dictionary inside another object that object's number,
  so fonts are told apart by their dictionaries' bytes, not by
  `obj_id`.
- Checked: unit tests of the encodings, glyph names, bounded inflating
  and text matrices; tests on PDFs written by hand of lines and pages,
  gaps from kerning, placed letters and words, rotated text, invisible
  text, compressed content, encodings with `Differences`, symbol fonts,
  composite fonts through `ToUnicode` with widths, `ToUnicode` before
  the encoding, forms drawing themselves, each limit, a 16 MiB content
  bomb stopped at 1 MiB, damaged content, files not PDFs and a file
  locked with a password, text placed by `cm`, widths at the last CID;
  tests running the built `larder` as the child: text, a reason, a
  2 GiB decompression bomb stopped by the standard limit, a 56 MiB file
  with a page of 100 MiB inflated read within it, the time limit, a
  reader that can't start deferred, not failed; a database test of PDFs found,
  a broken one recorded as failed, a PDF left queued when the reader
  can't run, and PDFs left alone without a reader; the browser test of content search finding a PDF through the
  release binary.

## D-095 Spreadsheets: the sheet model (2026-12-30)
- Context: 16.1 of the plan, the model the spreadsheet editor works on:
  sheets, rows and columns with their repeated runs as ODF stores them,
  cell values, formulas and merges, everything else kept, safe against
  billions of repeated rows. Done in two parts: this one (16.1a) is
  cells and sheets; formatting (cell styles, number formats, widths,
  heights, frozen panes) is 16.1b.
- Decision:
  - **`Spreadsheet`** opens `.ods` and `.ots` (the media type is
    checked), keeps the package and every part but `content.xml` as
    read, and holds the children of `office:spreadsheet` as sheets
    and, kept whole in their places, everything else (calculation
    settings, named ranges, database ranges). It adds, removes (never
    the last), moves and renames sheets, at most 10,000, and writes the
    file back, refusing a `content.xml` that wouldn't read back. A
    file without a sheet isn't opened. `Spreadsheet::new` is one empty
    sheet, "Sheet1".
  - **A sheet is its `table:table` element**, not a grid built from it.
    Rows and columns stay runs (`number-rows-repeated`,
    `number-columns-repeated`) in their groups (row and column groups,
    header rows and columns); reading a cell walks the runs. A count
    from the file is read as at most 2^32 - 1 and sums saturate, so a
    hostile count can't wrap and shift the cells after it. Changing a cell splits the row run and the cell run it
    is in into at most three each, the copies identical but for their
    counts, and nothing else changes. A sheet ending before the cell
    gets one filler run and the new row, cell or column declaration.
    So a sheet of a billion repeated rows is one element, and setting
    a cell in it adds a few. Places past 1,048,576 rows or 16,384
    columns (LibreOffice's largest sheet) are kept as written but not
    read or changed.
  - **Cells**: values by `office:value-type` (number, percentage,
    currency with its code, date and time as written, boolean, text)
    and LibreOffice's `calcext:value-type="error"` as an error; text
    from the paragraphs (spaces, tabs, line breaks; notes left out), at
    most 1 MiB a cell; a value that doesn't parse reads as its text.
    The formula is kept as written (`of:=…`); evaluating is 16.2.
    Setting a cell replaces its value attributes, formula,
    LibreOffice's stale `calcext:value-type` and paragraphs, and keeps
    its style, note and everything else. The text shown is written
    plainly (the program opening the file formats it again; 16.1b
    formats it), its spaces and tabs as `text:s` and `text:tab` so
    they don't collapse. An error is written as its text: the program
    opening the file computes it again. Numbers must be finite; text,
    formulas, style and sheet names with characters XML can't hold
    are refused.
  - **Merges**: a spanning cell and covered cells, as ODF has them.
    Merging and unmerging change whole runs (cut at the range's edges),
    never cell by cell, so merging a whole column costs a few elements.
    Merging refuses one cell, a range past the sheet and one over
    another merge; covered cells keep their contents as LibreOffice
    keeps them. Unmerging turns them back into cells. A repeated
    spanning cell is a merge each time it repeats; the list of merges
    stops at 65,536, so a few bytes can't ask for billions.
  - New elements and attributes are written with the prefixes the root
    binds to their namespaces, unless declared again from `office:body`
    down; else a prefix is declared on the root. A table attribute
    added to an element takes the prefix of its other table attributes,
    never the element's own, which a default namespace leaves empty. The logic is shared with
    text documents (`bind_prefix`).
- Consequences: what the editor doesn't touch is written back as it
  was: an unchanged file's `content.xml` reads back as the same tree
  and every other part byte for byte. Edits make the file a few
  elements bigger at most. LibreOffice opens Larder's changes,
  recalculating the formulas (checked by converting with LibreOffice
  26.8 headless).
- Checked: tests of a new spreadsheet, a LibreOffice file's cells and
  formula, an unchanged file written back, every value type, a sheet of
  a billion rows of two billion cells changed in one place (under
  4 KiB, the runs split as described), cells added past the end,
  a cell's style and note kept and the stale type removed, rows in
  nested groups and header rows, merges and refusals, bad places and
  numbers refused, sheets added, moved, renamed and removed in their
  place, row groups 200 deep and another prefix for the table
  namespace; and, from the review: counts of 2^64 - 1, a whole-column
  merge and a sheet-sized merge from a file undone in milliseconds,
  2^34 repeated merges listed within the limit, a covered cell without
  its merge starting one, a default namespace and a prefix bound again
  on `office:body`, sheet moves at their edges, white space and
  errors written to last, and NaN in a file.

## D-096 Spreadsheets: cell formats, widths, heights, frozen panes (2026-12-30)
- Context: 16.1b, the formatting part of the sheet model (D-095): cell
  styles (font, colours, borders, alignment, wrap), column widths, row
  heights and frozen panes. Number formats need their own reader and
  formatter, so they are 16.1c; here a cell's number format is only
  kept, by the name of its data style.
- Decision:
  - **Reading**: a cell's style is its own (`table:style-name`), else
    its row's `table:default-cell-style-name`, else its column's.
    LibreOffice leans on the column's: a cell without a style takes its
    column's number format, and a header names `Default` to have none.
    The style sheet of text documents (D-073) resolves the chain over
    the `table-cell` default and gains `CellFormat`: text properties,
    horizontal alignment (none where `style:text-align-source` is
    `value-type`, LibreOffice's "by the value"), background, the four
    borders (`fo:border` and its sides), vertical alignment, wrapping
    and the data style. Column widths and row heights (with whether the
    row fits its contents) are read from their styles as written.
  - **Writing**: `format_cells` sets the `Some` parts of a format over
    every cell of a range, the rest of each cell's format kept. For
    each style the cells have, one automatic style is made: a copy of
    an automatic style with the new properties set over it (an
    automatic style can't be a parent), else a new style over the
    common one (or `Default`). Equal styles are shared, as for text
    (the find-or-add code is now shared between the two). Four equal
    borders are written as one `fo:border`, one changed side splits it.
    Alignment is written with `style:text-align-source="fix"`.
  - **Runs, not cells**: formatting changes cell runs, cut at the
    range's edges and where the columns' default styles change, so the
    style each part keeps from its column is known (columns past the
    declared ones have none); a column of a million rows is a few
    elements. Before anything changes, one pass over the rows in the
    range counts the runs the change touches (those there and those
    cuts make) and the bytes cutting copies (a run cut is copied whole,
    its text too); past 2^20 runs or 64 MiB the change is refused, so
    a hostile file can't make one edit explode. A row's cells are cut
    in one pass, and the styles there are indexed once per change (by
    name, and by what they say for sharing), so a range of thousands of
    distinct styles takes milliseconds.
  - A new style's parent is a common style of its family (or
    `Default`); a dangling name or a style of another family is never
    named. A base naming a font face (`style:font-name`, as LibreOffice
    writes) loses it when a font family is set. "By value" alignment
    resets what a parent sets. Prefixes are declared only once a
    change is accepted.
  - **Widths and heights**: `set_column_width` and `set_row_height`
    restyle runs of columns or rows the same way (`co`, `ro` styles,
    copies of the automatic style they had). A height of `None` fits
    the row to its contents. Lengths are a number and a unit (cm, mm,
    in, pt, pc, px), at most 10,000; colours `#rrggbb`; borders `none`
    or a width, a line style and a colour; anything else is refused.
  - **Frozen panes** live where LibreOffice keeps them: in
    `settings.xml`, the first view's `Tables` entry for the sheet's
    name, split mode 2 with the position in rows or columns. Freezing
    adds what is missing (and `settings.xml` itself, listed in the
    manifest then, or refused if the manifest can't list it);
    everything else there is kept. Renaming a sheet renames its entry,
    drops a stale one of the new name and moves `ActiveTable`. Settings that don't read
    are left alone unless panes are frozen, which replaces them.
  - **Sheet names**, which formulas and settings refer to, are checked:
    not empty, at most 255 characters, none of `[]*?:/\`, no
    apostrophe first or last, no control characters, and no other
    sheet's name ignoring case, as LibreOffice requires. Renaming goes
    through `Spreadsheet::rename_sheet`, which renames the sheet's view
    settings too. `add_sheet` now returns why it refused. Formulas
    naming a renamed sheet aren't changed yet: that is formulas' work
    (16.2).
- Also fixed (D-095): a merge reaching past the end of a shorter row
  left the missing cells uncovered; rows are now padded first, and
  unmerging a file's span past the sheet stops at the sheet's edge.
- Consequences: LibreOffice 26.8 reads it all: converting a file
  formatted through the model to `.xlsx` gave the cell's font, colour,
  fill, border, alignment and its kept number format, the column width
  and row height, and a frozen pane of one row and one column. Parts
  that don't change (`styles.xml`, `settings.xml`) are written back
  byte for byte.
- Checked: tests of LibreOffice's formats read through columns,
  formatting a range keeping each cell's number format (one style for
  each base), a whole column formatted in milliseconds and a few
  bytes, equal formats shared, every property written and read back,
  one border side changed, alignment by value type, row before column
  defaults, refused formats and places changing nothing, too many runs
  refused unchanged and quickly, widths and heights set (past the end
  too, copies keeping the rest), frozen panes kept through a rename and
  undone, unchanged parts kept, sheet names, and merges over short rows;
  and, from the review: columns past the declared ones, a megabyte cell
  cut a thousand times refused, 16,384 distinct styles formatted in
  well under a second, a named font face replaced, "by value" over a
  centred parent, a refused change declaring nothing, a span of four
  billion columns unmerged within the sheet, no dangling parents, a
  common column style copied, the active sheet renamed and a stale
  view dropped, and a manifest that can't list settings.

## D-097 Spreadsheets: number formats (2026-12-30)
- Context: 16.1c, the last part of the sheet model: the number formats
  a cell's style names (`style:data-style-name`, D-096), read, used to
  show values, and written, so the editor shows what LibreOffice shows
  and what it writes shows the same there.
- Decision:
  - **Model**: `NumberFormat` holds a data style (`number:number-style`,
    percentage, currency, date, time, boolean and text styles): its
    parts in order (text, a fixed number with its decimals, minimum
    decimals and integer digits, grouping and display factor,
    scientific notation, fractions with fixed or bounded denominators,
    a currency symbol, the parts of dates and times, AM/PM, the boolean,
    the text), its colour, its language and its conditions
    (`style:map`, `value()>=0` and the like, sending a value to another
    format: how negatives show in red or in brackets). `DataStyles`
    reads them all from `styles.xml` and `content.xml`, automatic ones
    winning.
  - **Showing**: a value is shown by its cell's format. Conditions are
    followed in a loop, four deep at most, so formats naming each other
    end. A format of sections shows a value without its sign, which a
    section writes if it wants one: LibreOffice does so for any
    condition (-5 under `[>1000]` shows as 5). Fractions take the
    nearest with the denominators allowed (digits, a fixed one, or
    `max-denominator-value`), by continued fractions. Numbers round as the preview's Excel
    formats do (the code is now shared, `numbers.rs`); percentages are
    times 100; a date or time format shows a number as a serial date
    from the file's `table:null-date` (else 1899-12-30, as LibreOffice
    does), or as a duration of days; durations wrap at 24 hours unless
    `truncate-on-overflow` is false; a time rounded up to midnight is
    the next day's. Weeks count as ISO 8601 does for European languages
    and Britain, else as the United States do (week 1 holds 1 January,
    Sunday first), LibreOffice's default.
    Decimal and thousands marks follow the format's language (comma
    and point for German and others, a narrow space for French, a
    space for Russian, Polish and others), seconds' decimals too;
    month and day names are English, and engineering notation (a
    scientific format's minimum integer digits) isn't, known limits. Digits are capped at 30, shown text at
    1 KiB, parts at 64 and conditions at 8 a format, so a hostile file
    can't make showing slow or large.
  - **Writing**: `add_number_format` writes a format as an automatic
    data style (`N` and a number), shared with an equal one, refusing
    digits past their bounds, text XML can't hold, a colour or
    language that isn't one, and conditions naming formats the file
    hasn't. Formats holding text (`%`, a currency, a date's dashes)
    are shared too: style keys now compare text. `set_number_format`
    gives it to a range of cells (D-096's restyling), and changes
    nothing if it is refused. `Spreadsheet::set_cell` writes the text
    the cell's format shows, as LibreOffice would; text and errors are
    written as they are, since their text is their value. Constructors make the usual formats: fixed,
    percentage, currency, scientific, ISO date, time.
- Consequences: the shown text of a fixture of 41 values under 32
  hand-written formats, which LibreOffice 26.8 rendered, is matched
  cell for cell; so is the budget fixture's. LibreOffice shows the
  formats Larder writes as Larder does (checked by its CSV export "as
  shown": grouping, percentage, currency, scientific, date, time and a
  bracketed negative).
- Checked: tests of the LibreOffice fixtures, a value set in a
  formatted column, new formats written, shared and read back equal,
  conditions choosing a section, a condition naming nothing refused
  unchanged, bad formats and places refused unchanged, and formats
  mapping to each other with absurd digit counts staying bounded; and,
  from the review: conditions that stop holding (which recursed
  without end), text under a text format kept whole, formats with text
  shared, a 1904 null date, and midnight rounding; the fixture gained
  two-digit and capped fractions, a non-zero condition on a negative,
  German seconds, weeks and quarters, all checked against LibreOffice.

## D-098 Spreadsheets: formulas (2026-12-30)
- Context: 16.2. A spreadsheet's formulas (OpenFormula, ISO 26300
  part 2, as `table:formula="of:=…"`) must be worked out in Larder, in
  the browser as well as on the server, so the editor (16.3) shows what
  LibreOffice would.
- Decision:
  - **Reading** (`Formula::parse`): numbers, text, error literals,
    references in brackets (`[.A1]`, `[Sheet2.A1]`,
    `[$'My sheet'.$A$1]`, ranges, whole columns `[.A:.A]` and rows
    `[.1:.3]`, `[.#REF!]`), the operators with OpenFormula's
    precedence (signs above `^`, so `-2^2` is 4; `^` from the left, so
    `2^3^2` is 64), `%`, calls with `;` and arguments left out. Another
    namespace (`msoxl:`), another file, unions and intersections are
    refused; so is a formula past 64 KiB, with brackets, calls and
    signs nested past 64, or a tree deeper than 256 (each link of a
    chain like `1+1+…` counting one), so working it out fits a 1 MiB
    stack, about WebAssembly's.
  - **Working out** (`evaluate`, against a `CellSource`): the plan's
    functions, and IFERROR, IFNA, PRODUCT, INT, SQRT, MOD, POWER, PI,
    NA, ROUNDUP, ROUNDDOWN and the IS functions. Each was checked
    against LibreOffice 26.8, which settled: booleans are the numbers
    1 and 0 everywhere (they count in ranges, `TRUE()>1` is false,
    `TRUE()&""` is `1`); text given straight to SUM is `#VALUE!`, while
    COUNT reads it; a reference, even to one cell, is a range whose
    text SUM skips; `0^0` is 1; a lookup column past its table is
    `Err:502`; two-digit years run from 1930 to 2029; a range where one
    value is wanted is the cell in the formula's row or column; a
    result past what a number holds is `#NUM!` at once, so no infinity
    or NaN goes on; ROUND and its kin take the number to 15 significant
    digits first (`ROUNDDOWN(0.9999999999;0)` is 0); numbers joined to
    text have 15 digits, written `1E-015` or `9.99999E+015` below
    10^-14 and from 10^15 on (10^15 itself written out). Ranges are
    read only as far as their sheet is used, 4 Mi cells at most; text
    results stop at 1 MiB (`#VALUE!`).
  - **Text comparison** follows the file's `table:calculation-settings`
    with OpenDocument's defaults, as LibreOffice does: `=` tells
    capitals apart unless `table:case-sensitive="false"`, and `<` then
    orders text ignoring case first, lower case first on a tie
    (`"apple"<"Banana"`, `"a"<"A"`); criteria
    (SUMIF, COUNTIF) and exact lookups never do, and read their text
    as wildcards (`*`, `?`, `~`), regular expressions or plain text,
    whole cells or any part. A regular expression that isn't plain
    text isn't worked out: the formula keeps its saved result. New
    spreadsheets ask for LibreOffice's own settings (wildcards, case
    ignored).
  - **Recalculation** (`Spreadsheet::recalculate(now)`): every formula
    once, each after the formula cells its references name (Kahn's
    algorithm), SUMIF's sum range stretched to its tested range's
    size. Formulas on a cycle (Tarjan's algorithm) give
    `Err:522`; those using them are worked out and read the error, so
    `IF(1;2;A1)` is still 2, as in LibreOffice. A formula Larder
    doesn't read, or whose function it doesn't know, keeps the result
    the file saved, and formulas using it take that. Results are
    written in their cells' formats: a number in a date cell is a date,
    and so on for times, percentages and currencies; the text shown is
    the format's. Only changed cells are written, sorted and in one
    pass, each found from the last through row groups and along the
    row, so 20,000 chained formulas, or 60,000 in a group, take a
    second or two. Past 256 Ki formula cells, 16 Mi references between
    them (each column a range is looked through counted), or 128 Mi
    steps of work by the formulas together (cells read, bytes of text
    copied, steps matching patterns: repeated cells make a small file's
    ranges huge), nothing is recalculated or changed
    (`SheetError::TooLarge`). `now` is passed in: the crate reads no
    clock.
  - Errors stay written as their text (D-095); reading one back as text
    is taken as the same error, so a recalculation doesn't rewrite it.
- Consequences: a fixture of 134 formulas over a data sheet, which
  LibreOffice 26.8 worked out, is matched cell for cell after Larder
  wipes and recalculates them, the cycle, its user and an unknown
  function (BESSELJ, kept) among them. Tests also cover files without
  calculation settings, new spreadsheets, a 20,000-cell chain, whole
  columns and rows over a million-row sheet, cycles, the formula
  limit, hostile formulas (deep nesting, long sums, megabytes of text,
  a pattern of 400 stars), references as written, column letters,
  NOW and TODAY, and results written through row groups and repeated
  rows; and, from the review: 21 edge cases LibreOffice answered
  (case order, rounding, infinities, numbers as text), SUMIF waiting
  for its whole sum range, repeated cells and long patterns stopped
  by the work budget, 30,000-link chains refused and the deepest
  allowed formulas worked out on a 1 MiB stack, and 76,000 results
  written in a row group and along one row. Not done yet: array formulas, named ranges, the many other
  functions (each keeps its saved result until added).

## D-099 Spreadsheets: the editor's grid, typing and saving (2026-12-30)
- Context: 16.3a. Writers need to change `.ods` files in the browser;
  the sheet model (D-095 to D-097) and formulas (D-098) already build
  for WASM.
- Decision:
  - **Where it runs.** The page shows the server's preview (D-089)
    first; the browser then fetches the version shown, opens it with
    `larder-odf` and draws its own grid in its place. Editing, the
    recalculation and writing the file happen in the browser; the
    server only stores what it is sent, as for documents (D-078).
    `.xlsx`, `.csv` and encrypted libraries are not edited yet (16.3e).
  - **A window at a time.** `Spreadsheet::grid_html` draws at most
    500 rows by 100 columns (the editor draws 200 by 40) as a table
    with column letters, row numbers, `data-r`/`data-c` places, widths,
    heights, hidden rows and columns, merges clipped to the window, and
    each cell's shown text in its format: every style value checked by
    the document renderer's helpers, all text escaped, 1,000 characters
    shown per cell. `Sheet::window` reads it in one walk down to the
    window's last row, so a window far down a million-row sheet is as
    quick as the first. Scrolling near an edge moves the window by half
    and keeps what is on screen where it was.
  - **Typing** (`read_input`), as LibreOffice reads it in an English
    locale: `=…` a formula; `'…` text as typed; numbers with commas
    between groups of three and exponents; `12.5%`; TRUE and FALSE;
    `2024-03-01` (with a time), and `14:30` or `36:15:05` as times;
    anything else text. A number typed into a cell formatted as a date,
    time, percentage or currency becomes one. `cell_input` is what the
    formula bar shows, and reads back the same (text that would read as
    something else gets a `'`).
  - **Formulas as typed** (`formula_from_input`, `formula_input`): the
    file's bracketed references (`[.A1:.B2]`, `[$'My sheet'.A1]`) are
    shown as `A1:B2` and `$'My sheet'.A1`; typed, `,` or `;` separate
    arguments, a sheet is `Sheet2.A1`, `'My sheet'.A1` or `Sheet2!A1`,
    whole columns `A:A` and rows `1:3` work, function names go to
    capitals, and the result must pass `Formula::parse`; a formula that
    doesn't is refused in the formula bar (`SheetError::BadFormula`),
    which keeps it to be put right. Text in quotes is never rewritten.
  - **Entering** (`Spreadsheet::enter`) sets the cell and recalculates;
    on any error the spreadsheet is as it was. A new formula whose
    function Larder doesn't know shows `#NAME?` until LibreOffice works
    it out.
  - **Keys**: arrows, Tab and Enter (Shift back) move; a character
    types over the cell; F2 or a double click edits it; Delete empties
    it; Enter or Tab in the formula bar writes it and moves on, Escape
    puts it back; Ctrl+S saves now.
  - **Saving** as the other editors (D-075, D-087): a few seconds after
    the last change, over the version read; a newer version stops the
    saves and offers a copy; leaving the page saves what is left, a
    copy included. A cell is written only if the formula bar was typed
    in, so passing through a cell changes nothing; the bar is a text
    area, so line breaks are kept (Alt+Enter adds one). During a
    conflict a change typed in the bar isn't written, and the bar says
    so.
  - **Bounds.** A window keeps 300 characters of each cell's shown text
    and none of a text value (the formula bar reads the cell itself),
    so a long text repeated over a whole sheet costs no more than a
    short one. A formula of another namespace (`msoxl:=…`) is shown as
    stored and can't be edited into text.
- Consequences: unit tests cover formulas typed and shown (12 forms and
  8 refused), all 134 formulas of the LibreOffice fixture shown and read
  back to the same formula, 21 kinds of typed values, the formula bar
  round trip, entering and recalculating, a number typed into a date
  cell, the grid's escaping, styles, merges (clipped, and cells a span covers
  that the file doesn't mark), hidden columns and limits, 500,000
  characters repeated over a million rows, and a window at
  the far corner of a 1,048,570-row by 16,384-column sheet. An e2e test
  edits LibreOffice's budget: a value and what uses it, a formula, a
  refused formula, a reload, the other sheet, scrolling the window on,
  a multi-line cell passed through unchanged, and a conflict saved as a
  copy. Known gaps: a long run of hidden rows can leave a window too
  short to scroll (keys still move it); the save logic is a near copy
  of the text editor's, to be shared in its own change. Not done yet: ranges, fill, copy and
  paste, undo, inserting rows and columns, sheet operations, sorting,
  the formatting toolbar.

## D-100 Spreadsheets: ranges, copy and paste, fill, undo (2026-12-30)
- Context: 16.3b, on the editor of D-099.
- Decision:
  - **Moving references** (`moved_formula`), as LibreOffice does when a
    formula is copied: references without `$` move by the rows and
    columns the formula moved, anchored parts stay, sheet names and
    text in quotes are kept, and a reference moved off the sheet
    becomes `#REF!` (the formula then shows `#REF!`).
  - **Range changes** (`copy_range`, `paste`, `paste_text`, `fill`,
    `clear_range`): at most 20,000 cells each (`MAX_RANGE_EDIT_CELLS`),
    each one change that recalculates once and, on any error, leaves
    the spreadsheet as it was. A copy holds whole cells, each with its
    style (its own, else its row's or column's), at most 32 MiB of text
    (`MAX_CLIP_TEXT`, `SheetError::TooMuchText`), each cell counted with
    every place it is repeated into before it is copied. Pasting a copy writes values, moved formulas and
    styles; pasting text from another program reads each cell as typed
    (D-099), keeps the cells' styles, and keeps a formula Larder can't
    read as text. Fill copies the first row (or column) on, as
    LibreOffice's Fill Down does (no series). Clearing keeps styles.
    Cells past the sheet's edge are left out. Merges aren't copied. A
    change reports how many cells it wrote; one writing none (an empty
    paste, a fill of one cell) is no change, and the editor neither
    keeps it for undo nor saves. Tab-separated text and pasted HTML are
    read only one cell past the limit, and HTML over 16 MiB isn't read
    as a table.
  - **One pass.** Range changes and the recalculation write through the
    same batched writer: it first makes the sheet reach the last row
    and column written, pads a row once, and types each value in its
    cell's style as it gets there (a number pasted into a date cell is a
    date), so 20,000 cells in a new sheet take a fraction of a second
    (they took over a minute cell by cell). The recalculation doesn't
    make the sheet reach further: it writes only cells that are there,
    and the file's layout is kept.
  - **Clipboard.** Copy writes tab-separated text (fields with tabs,
    line breaks or quotes quoted, as LibreOffice writes them) and an
    HTML table; Larder keeps the copy, and a paste whose text is the
    same pastes it whole. Otherwise an HTML table on the clipboard is
    read by the browser's DOMParser (an inert document: nothing in it
    runs or loads): the first table's own rows and cells, `<br>` and
    paragraphs as line breaks, the HTML's spacing as one space, scripts
    and styles left out. Else the text is read as tab-separated; an
    empty clipboard pastes nothing. Cut copies,
    then empties.
  - **Undo** keeps the spreadsheet before each change, the last 50, or
    fewer for a large file: 384 MiB of copies, each guessed at 20 times
    the file's zipped size (at least one step); a
    change in the formula bar not yet written is dropped by undo.
    Undoing is a change like any other, and is saved.
  - **Keys and mouse**: Shift with arrows or a click extends the range,
    dragging selects; Ctrl+C, Ctrl+X, Ctrl+V; Ctrl+D and Ctrl+R fill (a
    one-row range fills from the cell above); Delete empties the range;
    Ctrl+Z, Ctrl+Y and Ctrl+Shift+Z. A toolbar has Undo, Redo, Fill
    down and Fill right.
- Consequences: unit tests cover moved references (10 cases), tab-
  separated text, copies as text and HTML, pasting with moved formulas
  and `#REF!` (and quoted sheet names holding `.`, `!`, `]` and `''`,
  ranges across sheets, rows alone, `#REF!` kept), text pasted as typed and cut at the sheet's edge, fills
  both ways, clearing, the limits leaving the spreadsheet unchanged,
  long text over rows and across 16,384 columns refused by the clip
  budget before it is copied, changes writing nothing, tab-separated
  text stopped past the limit, a recalculation keeping the sheet's
  layout, and a 20,000-cell paste. A file pasted and filled by Larder reads the same in
  LibreOffice 26.8. An e2e test selects, copies, pastes within Larder
  and from HTML (with a script-bearing image in it, and a line break),
  pastes an empty clipboard, fills with Ctrl+D,
  undoes and redoes, deletes and cuts a range, and reloads. Not done
  yet: series fills, pasting merges, paste special.

## D-101 Pages change without loading again (2026-12-30)
- Context: the owner asked that buttons not reset the whole page when
  only part of it needs to change. An audit of every button, link and
  form found the common actions already in place (server functions,
  actions and resources that refetch; sign-in and sign-out redirects
  go through the router). The full page loads were in the editors and
  the security-key sign-in: "Done" after editing a text file, "Save my
  copy" in the three editors, and going home after signing in with a
  key.
- Decision:
  - Buttons and forms change only what they need: a server function
    with an action and a resource that refetches, or a signal; moving
    to another page goes through the router. A full page load is kept
    only where it is the point: downloads, and "Reload" after a
    conflict, which drops the edits by request and starts the editor
    afresh (and, in an encrypted library, the folder after "Save my
    copy").
  - Once "Save my copy" has saved, the editor left behind takes no more
    changes while the copy's page loads: they would go to the file
    left behind.
  - Code outside components (the editors' browser sides) moves with
    `navigation::go`: a `KeepNavigator` inside the router keeps its
    navigate in the browser only (a server thread serves many
    requests); without one, `go` loads the page.
- Consequences: e2e tests mark the page before "Done", each "Save my
  copy" and the key sign-in, and fail if it was loaded again. New pages
  and buttons are checked the same way.

## D-102 Rows, columns and sheets change; sorting (2026-12-30)
- Context: step 16.3c of the spreadsheet editor. Inserting or deleting
  rows and columns, and renaming or deleting sheets, must keep every
  formula pointing at the same cells, as LibreOffice does.
- Decision:
  - The table tree changes in place (`sheet/layout.rs`): runs are cut
    where the change starts and ends, so repeated rows and cells stay
    repeated, and one run of the new rows or columns is inserted. New
    rows take the height and default cell style of the row above, new
    columns the width and cell style of the column to the left; their
    cells are empty. Rows and columns pushed past the sheet's end
    (1,048,576 by 16,384) are dropped; if a cell holding something
    would be, the insertion is refused (`SheetError::NoRoom`). A table
    keeps at least one row, one column and a cell in each row.
  - Merges: one the insertion goes through grows (its new cells
    covered); one the deletion goes through shrinks; one whose first
    cell is deleted starts at its first cell left, keeping its style.
    At most `MAX_MERGES_CHANGED` (4,096) merges change in one go, as
    each is a walk through the sheet's runs (`TooLarge` otherwise).
  - References (`reference_edit.rs`) change on the stored text, in
    every sheet: cells' formulas, named ranges and expressions (their
    own references are on their base cell's sheet), database ranges,
    print ranges, and validations' base cells with their conditions.
    `$` doesn't stop a reference moving. A deleted cell's reference
    becomes `#REF!`; a range through deleted bands shrinks, one wholly
    deleted is `#REF!`; a range grows when bands are inserted inside it.
    Print ranges deleted are left out. Renaming a sheet names it again
    in references (quoted as needed); deleting one makes references to
    it `#REF!`.
  - Each change is one step: on any error the spreadsheet is as it
    was. `Spreadsheet::delete_sheet` deletes and recalculates in one.
  - Sorting (`sort_range`) moves whole rows of the range, stable, by
    one column: numbers (dates and times as numbers) before text
    (ignoring case) before errors, empty cells last either way.
    Formulas move with their rows as when pasted. A merge inside or
    across the range refuses it (`SheetError::Merged`). With one cell
    selected, the editor sorts the sheet's used rows from the first,
    leaving a first row of headings (text only, over a row with
    something else in some column) where it is.
  - The editor: a toolbar (Insert rows, Delete rows, Insert columns,
    Delete columns, Sort A–Z, Sort Z–A) acts on the selection; the
    sheet tabs have "+" to add a sheet (named SheetN as LibreOffice
    does), double-click to rename in place, and a "Sheet" menu to
    rename, move left or right and delete (undo brings it back). All
    of it changes the page in place (D-101).
- Gaps, recorded: conditional formats (`calcext:` addresses and
  conditions), chart and shape ranges (`table:end-cell-address`, charts'
  own ranges), filters' source ranges and tracked changes are not
  changed. A 3-D reference across sheets (`[Sheet1.A1:Sheet3.B2]`)
  isn't moved, and removing either end sheet makes it `#REF!`, where
  LibreOffice shrinks it. A formula of another namespace than `of:` is
  kept as it is. A named or database range wholly deleted, or on a
  sheet deleted, is left as it was (LibreOffice makes it `#REF!`).
  After undoing a sheet's move or deletion, the editor shows the sheet
  at the index it was showing. The Sheet menu closes when an item is
  chosen, not on a click elsewhere.
- Consequences: tests cover references moved, shrunk and ended,
  renamed and removed sheets, addresses, merges grown, shrunk and
  started again, runs kept and the sheet's size kept, no room, named,
  print and validation ranges, too many merges, sorting both ways and
  its refusals. A file changed this way reads the same in LibreOffice
  26.8 (checked by converting to CSV). The e2e test inserts and deletes
  a row and a column, checks the total's formula, sorts both ways,
  adds, renames, moves, deletes and undoes a sheet, without a page
  load, and reloads to find it saved.

## D-103 The spreadsheet formatting toolbar (2026-12-31)
- Context: step 16.3d. The sheet model already wrote cell styles
  (16.1b, D-096) and number formats (16.1c, D-097); the editor needed
  a way to use them.
- Decision:
  - A second toolbar row, acting on the selection: bold, italic,
    underline and strikethrough (each on or off by the selected cell,
    shown pressed; Ctrl+B, Ctrl+I, Ctrl+U), font size, text and
    background colour, left, centre and right alignment, vertical
    alignment, wrapping, merge (or split the merge the selected cell is
    in, its first cell or one it covers), borders (all, outline, none:
    a 0.75pt black line), and number formats (General, 1234.50,
    1,234.50, percent, scientific, ISO date, time). Each change is one
    undo step, rolled back whole on error, and changes the page in
    place (D-101).
  - `Spreadsheet::format_range` is `format_cells` made whole on error.
    `number_format_range` sets the format and writes again the text
    its cells holding values show (text and errors show as they are),
    at most `MAX_RANGE_EDIT_CELLS` of them (`TooLarge` past that, and
    nothing changes). A date or time given a number, percentage or
    currency format becomes the number it stands for, as LibreOffice
    shows it. `NumberFormat::general()` is General: as many decimals as
    a number needs.
  - Merge splits the merge the selection is in when one cell of it, or
    exactly it, is selected; a larger selection is merged (refused if
    it overlaps a merge only partly). Toggles such as bold follow the
    selected cell for the whole range, as in other spreadsheets.
  - The grid draws borders and vertical alignment. A border goes into
    CSS only if it is a width, a style and a colour (letters, digits,
    `.`, `#`, `-` and spaces, at most 64 bytes, its width at most 100):
    one from a file can't carry other CSS or draw a wall.
- Gaps: Ctrl+B, Ctrl+I and Ctrl+U work in the grid, not in the formula
  bar; a font size the list doesn't have shows the list blank; no font
  family list, no colour palette beyond the browser's
  picker, no per-side borders other than the outline, no clearing of
  formats back to the default, no column widths or row heights by
  dragging; merging keeps the hidden cells' contents, as OpenDocument
  allows, where LibreOffice offers to move them into the first cell.
- Consequences: tests cover number formats shown again (formulas
  kept), the limit, a refused format changing nothing, borders and
  vertical alignment drawn, a border carrying other CSS or too wide
  not drawn, and a date given a number format.
  The e2e test makes a cell bold and not, italic, two cells
  percentages, borders and a background, merges four cells and splits
  them, without a page load, and reloads to find it saved.

## D-104 New spreadsheets (2026-12-31)
- Context: step 16.3e. Folders make new documents (D-079); spreadsheets
  should be made the same way.
- Decision: "+ New Spreadsheet" in a folder's toolbar makes a
  spreadsheet of one empty sheet, "Sheet1", and opens it in the editor.
  The service's `create_document` takes an `OfficeKind` (text or
  spreadsheet) and keeps D-079's rules: ".ods" added if missing,
  "Untitled spreadsheet" for an empty name, "name (n).ods" if taken,
  written through the upload path, refused in encrypted libraries
  (16.3h brings those). The server function takes `kind` (`text` or
  `spreadsheet`, refusing others) from a hidden field, text if absent, and the dialog opens the new file only while
  it is still open. 16.3e as first planned is split: downloads 16.3f,
  `.xlsx` copies 16.3g, encrypted libraries 16.3h.
- Consequences: a database test makes two spreadsheets of a name and
  reads the first back; a unit test covers the names; the e2e test
  makes one, types, saves and reloads, without a page load, and makes
  an unnamed one.

## D-105 Spreadsheets as Excel workbooks and CSV (2026-12-31)
- Context: step 16.3f. Spreadsheets edited in Larder should leave it in
  the formats other programs take: Excel's, and CSV. The `.ods` itself
  is the plain Download.
- Decision: `larder-odf` writes SpreadsheetML itself (`xlsx_export.rs`),
  zipped as Word files are (D-085):
  - values with their kinds, and shared strings, since LibreOffice
    reads an empty inline string as an empty cell;
  - formulas in Excel's syntax with their last results; `fullCalcOnLoad`
    asks for them to be worked out again. Sheet names are always quoted,
    and `COM.MICROSOFT.` functions are written as `_xlfn.`;
  - cell styles: fonts, fills, borders, alignment, wrapping and number
    formats, with conditions as Excel's sections;
  - merges, within Excel's 1,048,576 rows, and never overlapping when
    repeated; column widths, row heights, hidden rows and columns, and
    frozen panes;
  - sheet names cut to Excel's 31 characters, with none used twice.

  A formula Excel can't hold as written keeps only its value. That
  covers another namespace, a range across sheets, another file, a
  sheet the workbook lacks, unions (`~`) and intersections (`!`) of
  references, array constants, and other programs' functions
  (`ORG.OPENOFFICE.`).

  Dates and times whose format Excel can't write (eras, quarters, weeks)
  are shown as ISO dates. CSV (RFC 4180, CRLF, UTF-8 without a byte
  order mark) holds one sheet, each cell as shown, up to the last row and
  column that hold something. The cells are written as they are, with
  nothing escaped against spreadsheet formula injection, as other
  programs do.

  The sizes are capped: a workbook's XML is at most `MAX_XLSX_XML`
  (128 MiB) in all and a sheet's CSV at most `MAX_CSV` (64 MiB). Both
  are checked while each repeated cell is written, so a long text
  repeated across a sheet stops at the cap. Past either, the export
  answers 404.

  `/api/v1/libraries/{id}/export` takes `format=xlsx`, or `format=csv`
  with `&sheet=` (from 0). A CSV of one sheet among several is named
  "name - sheet.csv". The export reads what was last saved, under the
  rendering permit, in a blocking task. The file page of an `.ods`
  offers "Excel" and "CSV" (the first sheet), and the editor's sheet
  menu has "Download as CSV" for the sheet shown. That link is offered
  only while no edits wait to be saved, so the sheet's place is the
  saved one.
- Gaps:
  - Locale-specific separators (a German decimal comma) aren't
    written, since there are no `[$-407]` codes.
  - At most two conditions of a format are written.
  - Not exported: charts, pictures, comments, validations, conditional
    formatting, named ranges and print settings.
  - LibreOffice 26.8 reads some things in an `.xlsx` differently from
    an `.ods`, and its own export does the same: `NOT` of an empty
    string, and a lone `#REF!` read as `#NAME?`.
- Consequences: unit tests cover formulas, number formats, borders, CSV
  quoting and the limits. Integration tests check:
  - the budget fixture reads back through Larder's own Excel reader
    with the same shown values;
  - kinds, styles, merges and panes are kept;
  - sheet names are made Excel's;
  - CSV matches what is shown.

  An API test fetches both formats, and the e2e test downloads them from
  the page. LibreOffice reading the fixtures' workbooks gives the same
  values as reading the `.ods` files, apart from the gaps above.

## D-106 Excel workbooks opened as spreadsheet copies (2026-12-31)
- Context: step 16.3g. Larder shows `.xlsx` files (D-089) but edits only
  OpenDocument spreadsheets (D-099). Word files are opened as `.odt`
  copies (D-088), and workbooks should be opened the same way.
- Decision: "Open in editor" on an `.xlsx` file page, for writers, makes
  a spreadsheet beside it: the same name ending in `.ods`, or
  "name (n).ods" if that is taken. The new copy opens in the editor
  without a page load. The workbook is not changed. Encrypted libraries
  are refused, as for Word files. The service shares one path with the
  Word import, `import_copy`.

  `Spreadsheet::from_xlsx` (`xlsx_import.rs`) generates the
  `content.xml` skeleton from the blank spreadsheet. The skeleton holds
  automatic cell styles (through `style_writer`), data styles (through
  `data_style_element`), and the columns and rows with widths, heights,
  visibility and default styles. The spreadsheet is then opened, and each
  sheet's cells are written in one pass (`write_cells_typed`), with merges
  and frozen panes set through the model.

  What is kept:
  - values with their kinds; a number is a date, time or percentage by
    its format;
  - the shown text, from the data styles;
  - shared strings, cut at a cell's 1 MiB;
  - formulas in OpenFormula. Shared formulas are spread to their cells,
    their relative references moved. `_xlfn.` becomes `COM.MICROSOFT.`,
    except for functions OpenFormula has by name (`IFNA`, `XOR`, `DAYS`
    and the like), and `TRUE`/`FALSE` become functions;
  - the last results;
  - fonts (where they differ from the workbook's first), solid fills,
    borders, alignment and wrapping;
  - merges, column widths (Excel's characters times 5.25pt, the
    inverse of D-105), row heights, hidden rows and columns, and frozen
    panes.

  Excel's format codes are read by `excel_format.rs` into Larder's
  number formats, the reverse of D-105. It reads the first section,
  colours, currencies (`[$€-407]` or a quoted symbol), elapsed time,
  fractions, scientific notation, dates and times, and booleans
  (`"TRUE";"TRUE";"FALSE"`, in any language). A code with conditions
  shows as General.

  Formulas that keep only their values: structured and external
  references, references across sheets, dynamic arrays (`@`,
  `_xlws.`, `_xlfn.SINGLE`, `_xlfn.ANCHORARRAY`), `LAMBDA` and `LET`
  with their `_xlpm.` parameters, arrays over many cells, data tables,
  and references moved off the sheet.

  Limits:
  - at most 1,000,000 cells (`MAX_IMPORT_CELLS`);
  - at most 256 MiB of text and formulas in all (`MAX_IMPORT_TEXT`). A
    shared string or formula counts for each cell holding it, so a
    small file can't ask for a huge one;
  - 256 sheets, formulas of 8,192 characters (longer shared masters are
    not spread), and 4,096 merges a sheet;
  - within the caller's `Limits`.

  A cell whose reference doesn't read is left out, and a `t="d"` value
  that isn't an ISO date is kept as text. The file read is at most the preview's size
  (`DOCUMENT_PREVIEW_BYTES`).
- Gaps:
  - Formats lose their other sections, such as `(42)` for negative
    numbers.
  - Theme and indexed colours are not read.
  - Hidden sheets are shown.
  - Not imported: charts, pictures, comments, validations, conditional
    formatting and named ranges.
  - Single-cell array formulas become plain formulas.
  - Larder's calculator may not know the `COM.MICROSOFT.` functions:
    they show their saved results until worked out again.
  - Locale-specific separators are not kept.
- Consequences: unit tests cover formats, formulas, shared formulas,
  durations and sheet names. Integration tests check the LibreOffice
  fixture, a round trip of formats, merges, sizes and panes through
  D-105, shared formulas, and refusals. A database test makes two
  copies and leaves the workbook as it was. The e2e test opens a copy
  without a page load. LibreOffice 26.8 opens the copies and shows the
  same values.

## D-107 Spreadsheets in encrypted libraries (2026-12-31)
- Context: step 16.3h. PLAN 16.3 says spreadsheets save "as in Phase
  14 … and encrypted libraries". The server holds an encrypted
  library's files sealed (D-039), so, as for text documents (D-086), the
  browser has to do the reading, editing and converting.
- Decision:
  - In an encrypted folder, an `.ods` file (up to `MAX_DOCUMENT_BYTES`)
    opens over the folder like a text document. Who may change the
    library gets the spreadsheet editor (`SpreadsheetEditor` with
    `sealed`); the others get its sheets drawn as tables, as the server
    draws them for plain libraries (`spreadsheet_html`, D-089).
  - The editor opens the file with `sealed_files::open_bytes`, after any
    save under way. It saves through the same `put` and `copy_path` as
    the document editor. That gives the same chunking, sealing, version
    check, locked-library check and sealed names for conflict copies.
    A saved copy reloads the folder to list it.
  - The last save of a closed editor now names where it goes (`Target`:
    over a version, a new file, or a copy), so the copy's sealed name is
    made when it is saved.
  - "Excel" in the toolbar and "Download as CSV" in the sheet menu
    convert the saved file in the browser (`download_sealed`), with the
    same code, limits and file names as the server (D-105).
- Gaps:
  - "Open in editor" on an `.xlsx` (D-106) is not offered in encrypted
    libraries. Excel files there are only downloaded.
  - The read-only tables were reviewed, not tested in a browser.
- Consequences: nothing of a sealed spreadsheet reaches the server in
  the clear. A browser test makes an encrypted library, uploads the
  LibreOffice budget, edits a cell, sees the total follow, saves, closes,
  reopens with the edit, and downloads the sheet as CSV and the
  spreadsheet as Excel, both converted in the browser.

## D-108 Editing together: spreadsheet operations (2027-01-01)
- Context: Phase 17, step 17.1a. The owner chose WebSockets for the live
  connection. Axum's `ws` feature is already compiled in through
  leptos_axum and server_fn, so no crate is added, and `standards.toml`
  lists only direct dependencies (`axum` is approved). The owner also
  chose no live editing in encrypted libraries for now. Several people
  editing one spreadsheet need a merge scheme that every copy agrees on.
- Decision: **the server's copy is the authority.**
  - A change is a list of operations (`SheetOp`, at most 64), made on a
    revision. The operations are the editor's own: typing, pastes,
    fill, clear, sort, formats, number formats, merges, rows and
    columns, sheets.
  - The server (`SheetAuthority`) does three things with a change:
    - It moves the change's places through the changes since its
      revision (`SheetOp::after`). Rows, columns and sheets that were
      inserted, deleted or moved are followed.
    - It makes the change on its copy, all of it or none, with its own
      time for `NOW()`.
    - It sends the change as made (`Confirmed`) to every copy, in
      order.
    It keeps the last 1024 changes. A change made on an older revision
    is refused (`Refusal::Behind`), and that browser loads the
    spreadsheet again.
  - A browser (`SheetReplica`) keeps the confirmed copy and its own
    unconfirmed changes:
    - It sends one change at a time. Edits made meanwhile wait, and go
      as one change when the last is confirmed. So the server moves a
      change only through others' changes, never through the sender's
      own.
    - Others' changes are made on the confirmed copy. The unconfirmed
      changes, and the undo and redo steps, are moved through them, and
      the view is the confirmed copy with the unconfirmed changes made
      again.
    - A refused change is dropped.
  - **Convergence doesn't depend on the transform.** Every copy runs the
    same Rust on the same operations in the same order. Moving places
    only keeps intent, such as typing following its row when rows are
    inserted above.
  - **Formats travel by value.** Automatic style names (`ce12`) depend
    on the order styles were made in, which differs between a browser's
    view and the confirmed copy. So a pasted clip (`SharedClip`) carries
    each cell's format as what it sets over a new style's base, and
    number formats as values, their conditions resolved. A cell is
    always given a named style (`Default` when it sets nothing), so a
    row's or column's style doesn't show through.
  - **Undo covers your own changes only.** Making an operation returns
    the operations undoing it:
    - a paste of what its range held, values or formats as it changed
      them;
    - deletes for inserts;
    - for deleted rows or columns: inserting them again, their sizes
      and default cell formats by value (`BandStyles`), their cells,
      the formulas elsewhere they turned into `#REF!`, and the merges
      through them;
    - the old name, place or merge for sheets and merges;
    - for a deleted sheet (amended by D-111 at the owner's decision —
      as recorded here, a deleted sheet could not be undone): the
      sheet at its index with its name, cells, band sizes and
      formats, merges and number formats by value, and the formulas
      elsewhere it turned into `#REF!`.
    A change past 20,000 cells can't be undone, nor can deleting a
    sheet too big to carry back (D-111). Undo steps move through
    others' changes like unconfirmed ones.
  - **Every operation is checked before anything is done with it**
    (`SheetOp::check`): places on the sheet, ranges not empty, sizes
    under the limits (20,000 cells, cell text, 8 conditions a number
    format, 4096 band runs, 256 number formats). This happens on the
    server before moving or making a change, and in the browser before
    an edit. Moving consumes the operations and never clones a clip,
    and its arithmetic is checked: places pushed past the sheet's edge
    drop the operation. A change that splits past 64 operations is
    refused. A browser keeps at most 1024 operations waiting.
  - In a browser, edits made after the change it sent are moved
    through another person's change as that change is after the sent
    one, so they keep their places.
  - Operations are serialised with serde. The live protocol will send
    them as CBOR with `ciborium`, which is already approved; there is
    no direct serde_json. larder-odf now depends on `serde`, a
    workspace crate the WASM build already has.
- Gaps:
  - A change of several operations is moved through another one
    operation at a time: an approximation that can lose intent, never
    agreement.
  - A formula typed while rows are inserted elsewhere keeps the
    references it was typed with.
  - A sort moves cells that a concurrent edit then writes at their old
    places.
  - Deleted rows come back unhidden. An undone delete gives back the
    sizes the rows or columns had of their own, but doesn't take away a
    size they didn't have.
  - Undoing a format change gives every cell of the range a named
    style, so a cell that had its row's or column's style keeps the
    same look but no longer follows that style.
- Consequences: tests cover:
  - each operation and its undo on the LibreOffice budget;
  - a change made whole or not at all;
  - places through rows, columns and sheets;
  - a CBOR round trip;
  - a paste between copies whose styles were made in another order;
  - the server moving a late change and refusing lost ones;
  - a randomised run, 12 seeds of three browsers and 300 steps, with
    changes, undo, redo and messages crossing in any order. At the end
    every copy's file is byte-for-byte the server's.

## D-109 Editing together: text document operations (2027-01-01)
- Context: Phase 17, step 17.1b. Text documents need what spreadsheets
  got in D-108: edits as operations, a merge every copy agrees on, and
  undo of one's own changes only. The editor's places are paragraphs in
  reading order (table cells included) and UTF-16 offsets. Its undo
  keeps the whole document before each change, which is no use once
  others change it too.
- Decision: **the same server-authoritative scheme as D-108**, in
  `larder-odf`'s `text_ops.rs`:
  - `TextOp` is one editor call with its selection: typing, deleting,
    Enter, plain and formatted pastes, formats, links, paragraph kinds,
    alignment, lists and indents, tables. Formats and pasted paragraphs
    travel by value (`TextProperties`, `PastedParagraph`), never as
    automatic style names.
  - `Editor::apply` makes a change all or nothing.
  - **Places move by what changed in the text.** After each operation
    the paragraphs' texts are compared before and after (same
    paragraphs at each end, then same units), giving one `Region`:
    what lay from `start` to `removed` now lies from `start` to `made`.
    The region always takes in the operation's own selection, because
    the same letter can lie on both sides of a deletion and only the
    operation knows where it was. Places before a region stay, places
    after it shift, and places in what was removed go to its start.
    A selection's ends stay inside what others typed at them, and a
    caret stays before it. This works for every operation, tables and
    lists included, without a mapping rule for each. Formatting
    changes give no region.
  - **Operations of one change move one after another.** Each is made
    on the text the ones before it left, so a browser sends each
    operation with its own region (`PlacedOp`). Moving a change through
    another's regions moves each operation through them, and then
    moves those regions past the operation's own (`Region::after`). At
    the same place, the change being moved goes first. Without this,
    three keys typed in one change while someone typed between them
    landed apart. The regions a browser sends move only its own
    operations, so a false one harms no one else.
  - `TextAuthority` (the server) keeps the last 1024 changes, holding at
    most 64 MiB, with their regions, and moves a late change through
    them. It works out no undo (`Undo::Skip`). `TextReplica` (a browser)
    works as `SheetReplica` does, keeping 100 undo steps; an undo step's
    regions are its change's, reversed. Edits made after the change it
    sent move through another person's change as that change is after
    the sent one, with the same moving of regions.
  - **Undo puts back by value.** Before an operation runs, what its
    selection covers is copied out (`Editor::copy_out`): paragraphs
    with their kind, alignment and list, and runs with all their
    formatting and links. For paragraph operations (kind, alignment,
    lists) it is the whole paragraphs. The undo is a `Restore` of that
    over the place the operation's text now takes, which puts it back
    with no inherited formatting. Others' edits outside that place are
    kept.
  - Every operation is checked first: text and pastes up to 1 MiB,
    10,000 paragraphs a paste, format values up to 256 bytes, links up
    to 8 KiB and safe (`javascript:` refused, and not put back by undo),
    headings 1 to 6, tables up to 50 × 50. A whole change makes at most
    10,000 paragraphs and holds at most 4 MiB, and puts at most 2,000
    paragraphs in or out of lists, because the editor rebuilds its
    paragraph paths for each. After a change the document must stay
    within the editor's text limit. Regions never end inside a
    surrogate pair. The live editors
    keep no snapshot history (`Editor::forget_history`).
- Fixed on the way: `Editor::clamp` put a place past the last paragraph
  at that paragraph's offset, so two such places could swap order, and
  formatting them panicked on a subtraction. Any writer could have
  stopped the server that way. Such a place now clamps to the end of
  the document. All callers go through `clamp`.
- Gaps:
  - A table inserted or changed can't be undone; it clears the undo
    steps before it.
  - A change over pictures or other objects that show, or across table
    cells, can't be undone either. Bookmarks and other marks in an
    undone range don't come back.
  - Undone paragraphs without an alignment of their own are aligned to
    the start, the same as before. A paragraph's named style comes back
    as its kind.
  - Each operation compares every paragraph's text, so one keystroke
    costs time linear in the document's size. That is fine for the
    sizes the editor opens; a long document may want something
    cheaper.
  - Two people editing one place see the server's order, not a merge
    of their intents. Undo steps move through others' changes but not
    through this copy's own changes waiting.
  - Automatic styles made by distinct formats (a font name each) are
    not limited by count, only by the document's size when saved. Rate
    limits come with the live sessions (17.1c, 17.3).
- Tests (`tests/text_ops.rs`):
  - regions found and followed: typing, Enter, joins, wide characters;
  - each operation undone by what it gives back, pastes included;
  - all or nothing;
  - a CBOR round trip;
  - the server moving and refusing changes;
  - a browser's later edits;
  - one's own undo leaving others' edits;
  - places through several regions;
  - places past the end;
  - keys typed in one change staying together;
  - unsafe links, endless lines and long list changes refused;
  - a bounded server log;
  - regions between characters;
  - 100 undo steps;
  - 12 seeds × 3 browsers × 300 steps, every copy ending byte for byte
    the server's.

## D-110 Live editing sessions on the server (2027-01-01)
- Context: Phase 17, step 17.1c. D-108 and D-109 give operations and
  a server-authoritative merge. The server now has to hold a document
  while people edit it together, check who may do what, send changes
  to everyone in order, and save versions. The owner chose WebSockets.
  Axum's `ws` feature and tokio's `sync` were already compiled in;
  naming `sync` in the workspace changes nothing in the build. The
  server crate now depends on `larder-odf`, and `larder-odf` on
  `ciborium`, which was already approved and used by the service.
- Decision:
  - **One session per file**, keyed by its library and node, so people
    reaching it through a folder share join the same one.
    `GET /api/v1/libraries/{library}/live?path=…` upgrades to a
    WebSocket. Only `.ods` and `.odt` files of libraries that aren't
    encrypted are edited live (encrypted ones: the owner's "not now").
  - **The origin must be Larder's own**, and `Origin` must be sent.
    Browsers send cookies with WebSockets from any site, and a `GET`
    passes the CSRF check (D-014), so the handler checks it itself.
  - Messages are CBOR (`larder_odf::ToServer`, `ToClient`), at most
    the document size plus 1 MiB. Documents go as byte strings.
  - **The welcome is the document as it stands**, at the session's
    revision, written by the server. The randomised tests of D-108 and
    D-109 now have a browser join halfway from the saved bytes, and all
    copies still end the same. So joining and reconnecting need no log
    replay: a browser that drops loads again.
  - Each change is checked, made by the authority under the session's
    lock, and sent to everyone with its author. Refusals go only to
    the sender. People who may only read the file watch: their changes
    are refused. A spreadsheet change carries the browser's `now`
    (its time zone), kept within 14 hours of the server's clock.
  - **Saving.** Every 30 seconds while changed, and when the last
    person leaves, the session saves a new version as the person who
    made the last change, over the version it opened or last saved
    (`SaveAs::IfCurrent`). A save from elsewhere wins: the session's
    next save, or the next person joining, ends it with `Replaced`, and
    browsers load again.
  - Every 30 seconds each person's sign-in (their session cookie's
    token) and access are checked again. Anyone who lost either is let
    go at once: their changes still on the way are not made.
  - Limits:
    - 50 connections a session, and 4 per person, so one reader can't
      fill it;
    - messages from a browser up to 8 MiB, and a watcher's aren't
      decoded at all;
    - a browser has 20 seconds to take each message;
    - one more than 64 messages behind is let go with `Behind`, which
      bounds what a stalled reader holds.
  - A save is made as the last editor. If they may no longer write the
    file, it is made as anyone in the session who may. If nobody may,
    the session ends with `Gone`.
  - A session that fails to start, for example a file that doesn't
    open, is forgotten at once. Its saver starts only with its first
    person.
  - Confirmations are sent before replies, so a refusal never overtakes
    the confirmation of a change made before it.
  - Writing documents, the welcome and decoding run away from the async
    threads.
  - The hub's map and each session use tokio mutexes, which can't be
    poisoned.
- Gaps:
  - Changes made in the 30 seconds before the server stops are lost;
    the browser still has them, but nothing sends them again yet.
  - A file renamed or moved during a session ends it at the next save.
  - Per-person rate limits come in 17.3.
  - Writing the welcome, and each save, happen under the session's
    lock, so large documents pause changes briefly.
  - A save from the single-person editor, which still saves with its
    own base, wins over a session's unsaved changes, up to 30 seconds
    of them. That editor moves to live sessions in 17.2, which ends
    this.
- Tests:
  - the protocol (`larder-odf/tests/live.rs`): round trips, byte
    strings, unreadable, oversized and deeply nested messages;
  - the server (`larder-server/tests/live.rs`, a real server on a local
    port and a small WebSocket client): two browsers edit, a late
    change is moved, a wrong-kind change is refused, the last to leave
    saves; a cross-site upgrade is refused; a save from elsewhere ends
    the session; a person who may only read watches, and a stranger
    gets no session; a file that doesn't open has no session;
  - the clamped `now`.

## D-111 The spreadsheet editor edits live (2027-01-01)
- Context: Phase 17, step 17.2a. D-110 gave each file a live session
  on the server. The spreadsheet editor still edited its own copy and
  saved whole files over a base version, so two people editing one
  spreadsheet ended in a conflict.
- Decision:
  - **The editor edits through a `SheetReplica`** (D-108). Each
    change, from typing a cell to deleting a sheet, is one or more
    `SheetOp`s. The spreadsheet shown is the replica's view.
  - **A file of a library that isn't encrypted is edited in its live
    session.** The page opens the WebSocket and starts from the
    welcome's document, not the version the page was drawn from, so
    the `version` property of `SpreadsheetEditor` is gone. Its changes
    go out one at a time and the others' changes are made as they
    come. The server saves (D-110), so the page never saves itself.
  - **A file of an encrypted library is edited alone**, as before
    (D-107), through the same replica: each change is confirmed on the
    page at once, then saved from the browser as before.
  - **Undo covers one's own changes only**: the replica's undo, moved
    through others' changes. A step that can no longer be made, for
    example because its cells were deleted, is refused and the page
    says so. Undo keeps the last 100 steps (`MAX_LIVE_UNDO`), not the
    spreadsheet copies of before.
  - **Deleting a sheet can be undone**, amending D-108 (the owner's
    decision): `DeleteSheet`'s undo is a `RestoreSheet` carrying the
    sheet's cells, band sizes and formats, number formats and merges
    by value, plus pastes for the formulas it turned into `#REF!`.
    Every major spreadsheet undoes a sheet delete, and deleting is
    one unconfirmed click; the operations already carry content by
    value. A sheet too big to carry — past 20,000 cells, or past the
    band-run, number-format or merge limits — has no undo: its
    delete leaves the undo stack empty, as D-108 recorded.
  - **Who is here and where**: `ToServer::Cursor` and
    `ToClient::Cursor` carry a selection (`LiveCursor`). The server
    passes it to everyone else, and only from someone still in the
    session. A watcher's message is decoded only if it is at most 1 KiB,
    the size of a cursor. The page lists the others ("Also here"), each
    in one of six colours. It outlines the cells they have selected and
    shows their name on the first cell. Others' selections, and one's
    own, move with rows, columns and sheets inserted or deleted, by
    moving a probe `Clear` operation through the change.
  - **Someone else's change doesn't move the window or drop what the
    formula bar holds.**
  - **Saving is shown from the session**: `Unsaved` while one's own
    changes are on their way, and the new `Kept` ("Saving…") once the
    server has them, so leaving the page warns of nothing. `Saved`
    comes when the server saves the revision the page is at.
  - **A page that goes with changes still on their way** keeps its
    connection for up to 20 seconds, until they are confirmed.
  - The session now saves 2 seconds after its last change, as the
    editors did, and at least every 30 seconds while changes go on. A
    failed save is tried again 15 seconds later.
  - **A save from elsewhere** ends the session with `Replaced`, and the
    page shows the conflict box it showed before, which saves a copy.
    A session that is gone, or a page fallen behind, says to reload.
  - A connection's handlers never drop their own connection: the drop
    waits for a timeout of 0.
- Gaps:
  - A dropped connection isn't reconnected: the page says to reload,
    and its changes not yet confirmed are lost.
  - The document editor is still single-person (17.2b), so its saves
    can still beat a session's unsaved changes (D-110).
  - Rate limits on changes and cursors come in 17.3.
- Tests:
  - the replica's undo keeps the last 100 changes;
  - a cursor goes to the others and not back to its sender (database);
  - e2e: two tabs on one spreadsheet see each other's changes, cursors
    and names; undo takes back one's own change only; when one tab
    goes the other is alone again and the session saves;
  - the existing spreadsheet e2e tests pass through the live session,
    the conflict and its copy included.

## D-112 The document editor edits live (2027-01-01)
- Context: Phase 17, step 17.2b. D-110 gave each file a live session on
  the server and D-111 made the spreadsheet editor use it. The document
  editor still edited its own copy and saved whole files over a base
  version, so two people editing one document ended in a conflict. Its
  changes also had to become operations (D-109), and D-109's operations
  had none for pictures, which the editor inserts.
- Decision:
  - **The editor edits through a `TextReplica`** (D-109). Each change,
    from typing to a table or a picture, is one or more `TextOp`s. The
    document shown is the replica's view.
  - **A file of a library that isn't encrypted is edited in its live
    session.** The page opens the WebSocket and starts from the welcome's
    document, not the version the page was drawn from, so the `version`
    property of `DocumentEditor` is gone. Its changes go out one at a
    time and the others' changes are made as they come. The server saves
    (D-110), so the page never saves itself.
  - **A file of an encrypted library is edited alone**, as before
    (D-086), through the same replica: each change is confirmed on the
    page at once, then saved from the browser as before.
  - **Undo covers one's own changes only**: the replica's undo, moved
    through others' changes. A step that can no longer be made is
    refused and the page says so. Undo keeps the last 100 steps
    (`MAX_LIVE_UNDO`).
  - **Who is here and where**: `ToServer::Cursor` and `ToClient::Cursor`
    carry a `LiveCursor::Text` selection. The page lists the others
    ("Also here"), each in one of six colours, and marks the paragraphs
    they have selected with a bar in their colour, their name on the
    first one.
  - **A picture's bytes travel with its change** (the owner's, the
    option it chose, 2027-01-01): `TextOp::Picture` puts the picture of
    its bytes in place of the selection, the bytes and the title by
    value. Like a table it is not undone: the undo steps before it go
    (D-109's gaps already record that picture changes are not undone).
    Each copy shows a picture from a `blob:` URL of its own bytes until
    the session saves, then from the saved version's picture links
    (D-081).
  - **A picture's part follows what the text shows.** A `Pictures/larder-`
    part the text no longer shows leaves a copy's memory when a picture
    next goes in, and leaves a save unless the text shows it. The file
    a save writes therefore depends only on what the text shows, on
    every copy, and copies edited together stay byte-identical; the
    list of the parts an editor added (D-082's memory) is gone.
  - A picture past the change limit (4 MiB) is refused while editing
    together although it saves alone (up to 10 MiB): the page says it
    is too large.
- Gaps:
  - Two pictures going in at the same place in two copies can take the
    same part name: the server's order decides whose bytes stay.
  - Rate limits on changes and cursors come in 17.3. This closes
    D-111's gap of the document editor still being single-person.
- Tests:
  - a picture goes in place, as the object replacement character, and
    clears the undo steps;
  - pictures that are not pictures or too big are refused;
  - the randomised convergence test makes pictures among its
    operations;
  - e2e: two tabs on one document see each other's changes, cursors and
    names; undo takes back one's own change only; when one tab goes the
    other is alone again and the session saves;
  - the existing document e2e tests pass through the live session, the
    conflict and its copy included.
