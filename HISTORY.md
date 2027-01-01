# History

One "as built" entry per finished step. Search it; don't read it in full.

## 0.1 Planning docs (2026-12-19)
Wrote AGENTS.md, CLAUDE.md, STYLE.md (owner-provided), PLAN.md, PROGRESS.md,
docs/ARCHITECTURE.md, docs/DECISIONS.md and docs/inventory/seafile-features.md.
Chose GPL-3.0-only, Leptos SSR on Axum, Postgres 19, the live tree and its history
as two Postgres tables (folder delete moves the subtree to history), encrypted names
with a keyed-hash lookup column, content as large FastCDC/BLAKE3 chunks on disk,
and end-to-end encrypted libraries in WASM. Read seafile-server, seafile and seahub (shallow clones in the git-ignored
`scratch/ref/`) to find Seafile's bottlenecks (D-002). Nothing installed. Done in a
local session acting under the cloud-session primer.

## 1.1 Workspace skeleton and single binary (2026-12-19)
Cargo workspace with seven crates (core, chunk, store, db as stubs; app, wasm,
server working), workspace lints and clippy.toml for STYLE.md's [lint] rules.
`larder serve` renders a Seafile-style frame with Leptos 0.8.23 SSR and hydrates it;
config from `larder.toml` plus `LARDER_LISTEN`/`LARDER_DATA_DIR`; graceful
shutdown on Ctrl-C/SIGTERM. Site assets embedded with rust-embed, with brotli/gzip
variants, ETag revalidation and `..` rejection. Verified: the release binary alone
in an empty directory serves the page, WASM, CSS and favicon. Installed:
cargo-leptos 0.3.13 (`~/.cargo/bin`); the owner installed Arch `rust-wasm` and
updated `rust` to the same release. Gotchas in D-011. Local session.

## 1.1b Browser end-to-end test (2026-12-19)
New `larder-e2e` crate (feature `e2e`, chromiumoxide 0.9.1): starts the release
binary in an empty temp dir, loads `/` in headless Chromium, waits for the
`data-hydrated` body marker set by `larder-wasm`, clicks the counter and asserts
no console errors, exceptions or failed requests. Added after the owner pointed
out the manual hydration check could be automated. Local session.

## 1.2 Database plumbing (2026-12-19)
`scripts/dev-db.sh` runs PostgreSQL 19.0 in podman (127.0.0.1:55432, password in
the untracked `.env`). New `larder-db` crate: `Database` pool wrapper (connect,
lazy connect, migrate, ping), embedded `MIGRATOR` (no migrations yet), and
`DatabaseUrl` that hides its password. `larder serve` now needs
`database_url`/`LARDER_DATABASE_URL`, migrates at startup and serves `/healthz`.
sqlx 0.9.1 with the `.sqlx/` offline cache; `db-tests` features with
`#[sqlx::test]`; the e2e test now creates and drops a throwaway database.
`larder.example.toml` documents the config. Installed sqlx-cli 0.9.1
(`~/.cargo/bin`). Local session.

## 1.3 Chunk store and benchmarks (2026-12-19)
`larder-chunk`: push-based `Chunker` over fastcdc 5.0 `cut` (same boundaries
however the input is split, verified against fastcdc's own chunker), BLAKE3
`ChunkId`, `ChunkParams` (default 1/4/16 MiB); builds for wasm32. `larder-store`:
one-level layout, `ChunkBatch` staging in `tmp/` with commit by syncfs → rename →
syncfs (or per-file fsync mode), reads, range reads, listing, removal. Criterion
benchmark and `store_bench` example; results and choices in D-013 (two-level
layout and per-chunk flushing rejected). Benchmarks ran on the owner's NVMe root
(in `~/.cache/larder-bench`, removed afterwards) and on `/mnt` (bcachefs SATA).
Local session.

## 2.1 Users and sessions (2026-12-19)
Migration `0001_users.sql` (`users`, `sessions`). `larder-core`: `Username`,
`UserId`, `Role`. `larder-db`: user and session queries. New `larder-service`
crate: Argon2id hashing, `SessionToken` (random, stored as its BLAKE3 hash),
cookie helpers, `log_in`/`log_out`/`session_user`/`create_user`. `larder-server`:
session middleware (redirect to `/login`), Origin check, `public_url` setting,
`larder admin create-user` (password from the terminal or stdin). `larder-app`:
login page, frame with user name and Log out, `log_in`/`log_out`/`current_user`
server functions; the hydration counter is gone. The e2e test became the login
flow and now waits for Chromium to exit before removing its folder (earlier runs
had left `/tmp/larder-e2e-*` folders behind; removed). Parameters in D-014.
Local session.

## 2.2 App shell (2026-12-19)
User menu in the top bar as a `<details>` dropdown (works without JavaScript;
closes when Settings is chosen); side nav links mark the current page with
`aria-current`. Settings page with password change: `change_password` checks
the current password, then stores the new hash and ends the user's other
sessions in one transaction. The e2e flow now changes the password through the
menu and logs in with the new one, and can save screenshots
(`LARDER_E2E_SCREENSHOTS`); checked them for the login, home-with-menu and
settings pages. The details panel moved to step 3.2, and side nav entries are
added when their pages exist (no dead links). Local session.

## 3.1 Library schema and core operations (2026-12-19)
Migration `0002_libraries.sql`: `libraries` (UUID ids, unique live names per
owner, `head_seq`, soft delete), `library_changes`, `entries`, `entry_history`,
`node_ids` sequence. `larder-core`: `EntryName`, `EntryPath`, `LibraryId`,
`NodeId`. `larder-db`: library CRUD and purge; tree queries (resolve path in one
recursive query, list folder, create folder, delete subtree), each change taking
the next number from the locked library row. `larder-service`: owner-only
access checks (`FilesError`). Measured the subtree delete on 1,000,000 rows: the
first version was cancelled after 13 minutes; walking only folders and dropping
two per-row foreign keys brought it to 38 s (4.7 s for 200,000 rows) on the busy
dev machine (D-015). The owner switched the machine's disks to the bfq I/O
scheduler during this step, because other projects share the disks. File tables
moved to step 4.1. Local session.

## 3.2 Browsing UI (2026-12-19)
Server functions over the 3.1 service (`files_api.rs`). My Libraries page (table,
New Library, rename and delete dialogs, empty state, details panel) and library
view (breadcrumbs, folders-first table sortable by name or modified, New Folder,
delete confirmation, details panel). The folder path goes in the `p` query
parameter, because leptos_router decodes path parameters differently on the
server and in the browser (D-016). Relative times use the server's clock from
the listing. Tests: format unit tests, a server-render test for an escaped folder
path, a timed 10,000-entry listing (43 ms; target 50 ms), and a second e2e test
covering libraries and folders end to end (the e2e file is now `browser.rs` with
a shared harness). Screenshots led to two layout fixes: the name column is no
longer crushed, and the details panel overlays narrow windows and carries its
own actions. Added `scripts/clean-builds.sh` after the owner noted that build
output piles up: `target/` had reached 43 GB of stale per-edit build directories
and went down to 11 GB. Local session.

## 4.1 Chunked upload API and plain streaming upload (2026-12-20)
Migration 0003 adds `chunks`, `library_chunks`, `file_versions` and
`file_version_chunks`. Queries record chunks, check which a library already
holds, and commit a file version, computing sizes and offsets in SQL. A new
version keeps the node and moves the old row to history. `ChunkWriter` is a
group-commit writer thread. The service has `needed_chunks`, `upload_chunk`
(hash verified), `commit_file` (only chunks uploaded to that library) and
`upload_stream` (8 chunks in flight). The server opens the store at startup,
has a `chunk_sync` setting, and serves the `/api/v1` routes with a `SignedIn`
extractor and JSON errors. Listings show file sizes. Tests: chunk writer unit
test, service DB tests (round trip, new versions, dedup, cross-library rules),
HTTP tests (status codes, streaming) and a router test (401). Measured 1 GiB
uploads: overlapping chunking with writes doubled tmpfs throughput to
865 MiB/s; the NVMe reached 67 % of a plain copy on a busy machine (D-017).
The step was interrupted by a failing SATA SSD in the bcachefs volume (ATA
write timeouts and link resets that froze the dev database). The owner fixed
the disk and rebooted; the database came back intact.

## 4.2 Browser uploader (2026-12-20)
The upload worker (`public/upload-worker.js`) loads the page's WASM bundle
and uses its new `UploadChunker` export. It asks which chunks are needed in
batches of 16, PUTs the needed ones (4 in flight, sent straight from
`File.slice`), retries network failures and 5xx, and commits each file. The
`Uploads` queue lives in the frame and has an upload panel with overall and
per-file progress, cancel, retry and close. The folder toolbar has an Upload
menu (files, or a folder via `webkitdirectory`). Drag and drop walks dropped
folder trees. A new `/api/v1/.../folders` endpoint creates missing folders
(`mkdir -p`). The e2e test uploads a small and a 40 MiB file and checks that
the chunk ids in the database match native chunking of the same bytes. It
also checks that a dropped copy sends 0 bytes and that a folder upload
recreates the tree. Bugs found on the way:
- `StoredValue::new_local` panicked during server rendering (thread-bound
  drop). Browser state moved to a `thread_local`.
- A `beforeunload` listener outlived the frame.
- The worker had a name clash and a use-after-free.
Measured WASM chunk+hash speed in Chromium: 701 MiB/s.

## 4.3 Download (2026-12-20)
`FileDownload` streams a file's chunks in 4 MiB pieces read one ahead. A
range is mapped onto the chunk list by binary search, so only the needed
pieces are read. `ZipDownload` walks a subtree (one recursive query) and
writes a stored, streaming zip on a blocking thread, through a bounded
channel. The server has `/download` (Range, If-None-Match, If-Range, ETag,
RFC 8187 file names) and `/zip?path=&names=`. In the UI, file names
download, and rows and the details panel have Download actions (zip for
folders). Tests:
- unit tests for range parsing, conditions, dispositions, piece mapping and
  zip times;
- an HTTP test covering full, partial, suffix, 416, multi-range, If-Range,
  304, HEAD and errors, with zips read back with the zip crate;
- e2e: clicking a name downloads the file in Chromium without navigating,
  the big file's bytes come back intact, and a folder gives `Trip.zip`.

The e2e harness now also cleans up after a failed test, so no work folder
or database is left behind. My failed runs had left 8 of each, now removed.
Measured with a hot cache: downloads at 2.1 GiB/s and zips at 2.4 GiB/s,
against 3.2 GiB/s for a plain read (D-019).

## 5.1 Rename, move and copy (2026-12-20)
`Database::move_entry` renames or moves in one row update, with history.
`Database::copy_entry` copies a subtree in one statement: a materialized CTE
draws new node ids, and the copies share the file versions.
`EntryName::numbered` gives conflict names ("report (1).pdf"). There are
guards against moving into itself, non-folder targets and the root. The
service has `rename_path`, `move_path` and `copy_path`; the app has the
`rename_entry` and `transfer_entry` server functions, a row "More" menu,
details-panel actions, and Move/Copy dialogs with a lazily loading folder
tree. `ActionError` is now generic over the action's result.

Tests:
- a unit test for numbered names;
- DB tests: a rename keeps the node and puts the old name in history, a
  folder moves with its contents, moves into itself are refused, copies
  are independent and share their versions, and taken names are numbered;
- a timed copy and move of 10,101 entries (106 ms and 59 ms);
- e2e: rename, move and copy through the UI.

The step's commit (94d87c4) went out without these doc updates: the
script that writes them failed, and the commit ran anyway. They came in a
follow-up commit. Lesson: chain doc scripts and the commit with `&&`, or
run them as separate steps and check the result first.

## 5.2 Multi-select and batch actions (2026-12-20)
`move_entries`, `copy_entries` and `delete_entries` (larder-db) run a batch
in one transaction and one change; `move_entry`, `copy_entry` and
`delete_entry` share their code. The service has `move_paths`, `copy_paths`,
`delete_paths` and `create_file`; the app has the `transfer_entries`,
`delete_entries` and `create_file` server functions. The folder view has
checkboxes with select-all, a selection toolbar (count and size, Download as
one zip, Move, Copy, Delete) and New File. The Move/Copy dialog now takes a
list of names.

Tests:
- DB: a batch is one change and all or nothing, copies number their names,
  New File refuses a taken name;
- a timed delete of 100,101 entries: 2.9 s, so deletes stay synchronous
  until phase 6's job runner (D-021);
- e2e: New File, checking two files, their zip, moving both, select-all and
  deleting.

## 6.1 Trash (2026-12-20)
`Database::list_trash` and `restore_from_trash` (new `trash.rs`), and
`path_of`. The service has `list_trash` and `restore_from_trash`; the app
has the `list_trash` and `restore_trash_item` server functions and a Trash
page at `/library/:id/trash`, linked from the folder toolbar. The phase 6
plan was split into steps 6.1-6.5, and the retention rules were decided
with the user (D-022).

Tests:
- DB: trash items are the top of each delete with their original folder;
  restore brings back contents, numbers a taken name, falls back to the
  root, and can't run twice; another user can't see the trash;
- the 100,101-entry test lists the trash and restores the folder;
- e2e: delete a file and its folder, restore both from the Trash page.

## 6.2 File history (2026-12-20)
`Database::file_history`, `had_version` and `restore_version` (new
`history.rs`). The service has `file_history` and `restore_file_version`,
and `file_download` takes an optional earlier version, served by
`download?version=`. The app has the `file_history` and
`restore_file_version` server functions and a History page, linked from the
More menu and the details panel. The folder table's rows are now `AnyView`:
the extra menu link pushed the view type past the compiler's depth limit in
the WASM build.

Tests:
- DB: versions newest first with renames folded in, an earlier version
  downloads, another file's version is refused, restore makes a version
  current and is itself a version, restoring the current one does nothing;
- e2e: upload a file twice, download the old version from its History page,
  restore it and download it as the current version.

The e2e cleanup guard is now armed right after the test database is made.
A run with no server build had failed inside `Harness::start`, before the
guard existed, and left 7 folders and 7 databases; they were removed, and a
forced failed start (`LARDER_BIN` set to a missing file) now leaves none.

## 6.3 Library snapshots (2026-12-20)
New `snapshots.rs` in larder-db: `list_changes`, `change`,
`resolve_path_at`, `list_folder_at`, `subtree_at`, `restore_from_snapshot`
and `restore_library`. The service has the matching functions, and
`file_download` and `zip_download` take an optional change (`at=` on the
download and zip endpoints). The app has a library History page with the
changes, and a Snapshot page to browse a snapshot, download from it and
restore an entry or the whole library; the folder toolbar links to History.

The first library restore moved every row whose `valid_from` was after the
snapshot, so a second restore churned all rows again. It now moves only rows
that differ from the node's row at the snapshot.

Tests:
- DB: changes list in pages; a snapshot lists and downloads as it was; a
  live file is restored in place (twice is no change), a deleted folder comes
  back and then as "docs (1)"; the library restore brings back the old tree,
  puts new files in the trash, makes no change when repeated, and is undone
  by restoring to the change before it;
- the 100,101-entry test lists a snapshot folder (6 ms) and restores the
  whole library after deleting the folder (0.68 s);
- e2e: three uploads, view the snapshot after the first, download from it,
  restore the file and then the library, and check the folder.

## 6.4 Chunk compression (2026-12-20)
`larder-store` gained `EncodedChunk` (zstd level 3, kept when it saves at
least 4 KiB and 1/16) and `.zst` chunk files; `read`, `read_range`,
`contains`, `ids` and `remove` handle both kinds, and `ChunkBatch::add`
takes an encoded chunk. `ChunkWriter::write` encodes on a blocking thread
before queueing. New `compress_bench` example; `store_bench` stores raw
chunks so it still measures the disk alone. Codec benchmarks and results in
D-026: text takes 19 % of its size and writes 2.3 times faster; noise is
unchanged.

A first benchmark run was misleading: `xargs` split the sample file list
into several runs, and the scratch folder was tmpfs, so writes never hit a
disk. The numbers in D-026 come from one 256 MiB sample on the data disk.

Tests:
- store: compressible chunks stored as `.zst` and read whole and in ranges,
  noise and small chunks stored raw, listing and removal of both kinds; an
  uploaded zstd file (incompressible, with the magic number) stays raw and
  reads back as it is;
- writer: a compressible chunk written through the queue is compressed.

## 6.5a Retention and the job loop (2026-12-20)
Migration 0004 (`libraries.history_days`, `chunks.stored_size`, an index on
`entry_history (library_id, valid_to)`). New `retention.rs` in larder-db:
`apply_retention`, `oldest_snapshot`, `set_history_days`,
`libraries_with_retention`. The service has `run_maintenance` and
`set_history_days`; snapshot listing, downloads and restores refuse changes
older than the history period, and the change list hides them. `larder
serve` runs maintenance hourly (`jobs.rs`).

Tests:
- DB: a library with old history keeps the current and previous versions
  and only the recent trash item, one aged 40 days keeps all versions but
  loses the old trash item, an unlimited one keeps everything; the oldest
  kept snapshot lists whole and older ones are refused; a second run prunes
  nothing; history under 30 days is refused;
- the 100,101-entry test purges the deleted folder after 40 days (300,303
  rows in 0.5 s).

## 6.5b The GC sweep (2026-12-20)
Migration 0005 (index on `entries.file_version_id`). New `gc.rs` in
larder-db: `delete_unreferenced_versions`, `begin_chunk_deletion` (returns
a `ChunkDeletion` that holds the transaction while the files go),
`chunks_without_rows`, `libraries_deleted_before`. `run_maintenance` now
takes the store and a grace period and runs the sweep after retention;
`ChunkStore::modified` gives a file's mtime. `ChunkWriter::write` returns
what it stored, `record_chunk` records `stored_size` and refreshes
`created_at`, and an upload that did not write a chunk's file checks it
after recording and writes it again if needed. The server sweeps hourly
with a 24-hour grace period.

Tests:
- DB: within the grace period only the deleted library and unused versions
  go; then the unused chunks (a deleted file's, the purged library's, an
  uncommitted upload's) lose row and file, a chunk shared with a live file
  stays, an orphan file goes, the stored size of a text chunk is its
  compressed size; swept content uploads again; a chunk whose file vanished
  under its row is written back when uploaded again;
- the 100,101-entry purge now also runs the sweep (0.9 s).

## 6.5c History settings in the UI (2026-12-20)
`LibraryRecord` and the app's `LibraryInfo` carry `history_days`.
`Database::library_space` and the service's `library_space` measure the
chunk files a library's current files and its history use. The app has the
`library_settings` and `set_library_history` server functions and a History
Settings dialog on the libraries page (details panel and row action). The
trash note shows even when the trash is empty, and the trash, file history
and library history pages follow the setting. Phase 6 is done; deletes
stayed synchronous (measured fast enough).

Tests:
- DB: the GC test checks the space split (a shared chunk counted once in
  current files, a deleted file's chunk in history);
- e2e: the dialog opens with one year chosen and the space measured,
  switching to keep everything sticks, and the trash says so.

## 7.1 File viewer (2026-12-20)
`larder_core::preview` (`preview_kind`, `inline_type`); the server's `view`
endpoint shares the download code (`send_file`) and adds the inline type,
`inline` disposition, the sandboxing CSP and CORP. The app has a `markdown`
module (pulldown-cmark, server only), the `file_preview` server function,
the file page with previous/next, and file names in the folder table link
to it. e2e `wait_until` now retries when a page load replaces the context.

Tests:
- core: kinds and types by extension; HTML, SVG and XML only as text;
- app: Markdown renders, raw HTML is text, unsafe link schemes become `#`,
  images become links;
- DB (server): the view endpoint serves PNG as an image and HTML as text,
  inline and sandboxed, and refuses a zip with 415; the download stays an
  octet-stream attachment;
- e2e: Markdown with a script and a `javascript:` link renders inert, the
  next file is the image (loaded from the view endpoint), and back twice is
  the text file. The upload and snapshot tests download through the row's
  Download link, since a name now opens the file page.

## 7.2 PDF (2026-12-20)
Chromium's PDF viewer does not load under any CSP, so the owner chose to
serve PDFs inline without one (D-029); the file page shows them in an
iframe. Tests: the server test checks a PDF's view is `application/pdf`,
inline, `nosniff` and has no CSP; the e2e preview test goes on from the
image to a PDF and checks its frame's source and headers.

## 7.3a Thumbnails (2026-12-20)
`larder_service::thumbnails` (cache, semaphore, `render` with the `image`
crate, `sweep_thumbnails`), `Services.thumbnails`, the `thumbnail`
endpoint, migration 0006 and `content_hashes_without_versions`; the job
loop sweeps after maintenance. The folder listing marks entries that have
thumbnails; the table shows 64 px ones over the file icon and the details
panel a 256 px one.

Tests:
- core: which names get thumbnails;
- service: fitting the box, PNG for transparency and JPEG otherwise, no
  enlarging, junk and a claimed 100000 px image give none, the blank is one
  clear pixel; DB: a copy shares the thumbnail, the sweep deletes one whose
  content no version has and keeps the used one;
- server (DB): JPEG 64 x 32 from a 600 x 300 PNG, cached once, 304 on the
  ETag, 256 size, 400 for other sizes, 404 for text and missing files, the
  blank for a broken PNG made once;
- e2e: a canvas JPEG's thumbnail loads at 64 x 43, a broken PNG gets the
  1 px blank, a text file has no image, the details panel shows 256 px.

## 7.3b Grid view (2026-12-20); phase 7 done
`ItemTable` (the table, moved out of `FolderView`) and `ItemGrid`, chosen
by a `grid` signal from `view_mode::grid_chosen()` (the `larder_view`
cookie, on the server from the request and in the browser from
`document.cookie`); `ViewToggle` in the toolbar. The sorted entries are a
`Memo` shared by both. Thumbnails no longer sit on the file icon: the
blank for an undecodable image is a grey square of the asked size. The
toolbar wraps whole buttons when narrow instead of breaking their labels.

Tests: the service checks the blank is a grey square of each size; the
server test expects a 64 px blank for a broken PNG; the e2e thumbnail test
goes on to the grid (3 tiles, 256 px thumbnail), reloads and finds the
grid rendered and the toggle pressed, checks a tile's checkbox (selection
toolbar "1 selected · 5 B"), opens the photo from its name (the file page
shows it at 480 px), goes back and returns to the table.

## 8.1 Access rules and library shares (2026-12-20)
`larder_core::Access`/`Permission`; migration 0007 (`library_shares`);
`larder_db::shares` (`library_access`, share/unshare, lists, `find_users`)
and `user_by_username`; the service's `library_with` and `writable`/`owned`
at every call site, `sharing.rs`, 403 for `ReadOnly`/`OwnerOnly`. The app:
`LibraryInfo.access`/`owner`, `sharing_api.rs`, the Share dialog, the
"Shared with me" page and sidebar link, and write actions hidden for
read-only users on the folder, trash, history and snapshot pages.

Tests:
- core: access levels include lower ones; names round-trip;
- service (DB): unshared is not found; user search; sharing with yourself
  or nobody refused; read-only can list, see history, the trash and
  changes but every write is `ReadOnly`; read-write can write and restore
  a version but owner actions are `OwnerOnly`; listing shares; unsharing;
  deleted libraries leave "Shared with me";
- server (DB): a read-only user downloads (200) but uploading is 403;
- e2e: Alice shares through the dialog, picking Bob from the suggestions;
  Bob sees it under "Shared with me" (Alice, Read-only), finds no write
  actions in it and downloads the file. The grid test's reload wait now
  can't pass on the old document.

## 8.2 Groups (2026-12-20)
`larder_core::GroupRole`; migration 0008 (`groups`, `group_members`,
`group_library_shares`); `larder_db::groups`; the access query counts
group shares; `larder_service::groups` (`GroupError`) and group sharing in
`sharing.rs`. The app: `groups_api.rs`, `groups_page.rs` (list, new group,
group page with libraries, members, add, make admin, remove, rename,
delete, leave), `GroupIcon`, a "Groups" sidebar link, and a group row in
the Share dialog; `UserSuggestions` is shared by both name fields.

Tests:
- core: what each role may do; role names round-trip;
- service: group names trimmed and checked; (DB) names unique in any
  case, non-members see nothing, owners and admins add, admins remove only
  plain members, only the owner makes admins or renames, the owner can't
  leave; a group share gives members read access, a better direct share
  wins, sharing with a group you're not in is refused, leaving and
  deleting end access;
- e2e: Alice makes a group, adds Bob, makes him admin and shares a library
  with the group read-write; Bob sees it on the group page (and only Leave
  in the toolbar), can upload to it, leaves and has no groups left.

## 8.3 Folder shares (2026-12-20)
Migration 0009 (`folder_shares`); `larder_db::folder_shares`;
`EntryPath::concat`/`strip_prefix`; the service's access check returns a
`Scope` and every operation joins paths below its root
(`FilesError::WholeLibraryOnly` for trash, history, snapshots and space);
`share_folder`, `unshare_folder`, `folder_shares`,
`folders_shared_with_me`, `group_folders`. The app: share server
functions take a `path`; the Share dialog shares folders; "Share" in a
folder's menu for owners; shared folders on "Shared with me" and group
pages; no History or Trash inside a shared folder.

Tests:
- core: paths joined below and taken apart from a folder;
- service (DB): only the owner shares, only folders, not the root, not
  with themselves; one share per recipient; the recipient sees the folder
  as its root and nothing outside; downloads and zips work and are named
  after the folder; read-only refuses writes; trash, changes and old
  snapshots refused; read-write writes land inside; the root can't be
  deleted or renamed; the share follows a move and ends with a delete;
  group shares need the owner in the group and reach members; unsharing
  ends access;
- e2e: Alice shares a folder with Bob read-write from its menu; Bob finds
  it in "Shared with me", sees no History or Trash, adds a folder; Alice
  sees it in her library.

## 8.4 Shared with all and Share Admin (2026-12-20)
Migration 0010 (`library_public_shares`); `larder_db::public_shares`
(`share_with_all`, `public_share`, `libraries_shared_with_all`,
`outgoing_shares`); the access query counts the share with everyone;
`larder_service::{share_with_all, public_share, shared_with_all,
my_shares}`. The app: an "Everyone on this server" select in the Share
dialog; "Shared with all" (sharing its table with "Shared with me") and
"Share Admin" pages and sidebar links; `unshare_folder` by share id.

Tests:
- service (DB): only the owner shares with all; everyone else can read,
  the owner doesn't see their own; a better direct share wins; Share
  Admin lists library shares then folder shares, keeps a deleted folder's
  share without a path; stopping leaves direct shares;
- e2e: Alice shares a library with everyone, changes it to read-write in
  Share Admin; Bob finds it under "Shared with all" and can upload; Alice
  removes it from Share Admin.

Phase 8 is done.

## 9.1 Download links for files (2026-12-20)
Migration 0011 (`share_links`); `larder_db::links` (and `user_by_id`);
`larder_service::links` (`create_download_link`, `download_link_of`,
`delete_link`, `open_link`, `is_unlocked`, `unlock`, counters,
`LinkError`); `Scope::inside`. The server: `send_file` takes a typed
query and serves `/api/v1/links/{token}/download` and `/view` without a
session; `/d/` is public. The app: `links_api.rs`, `link_page.rs` (the
public page), `link_dialog.rs` ("Share link" in a file's menu, with Copy
through the Clipboard API: web-sys features `Clipboard` and `Navigator`);
`server::preview` and `preview_body` shared with the file page.

Tests:
- service: tokens are 32 hex digits and differ;
- service (DB): read-only users can't make links; passwords and expiry are
  checked; one link per item; the link opens as its maker and follows a
  rename; no cookie, a wrong password, the right one, and a cookie for
  another link; unknown and expired links; a link made through a folder
  share opens inside it and stops with the share; a deleted item's link
  stops; only the maker deletes;
- server (DB): downloads without a session, counted except continued
  ranges; nothing below a file link; views are sandboxed; a password
  link refuses without its cookie and works with it; 410 when expired,
  404 when unknown;
- e2e: Alice makes a link with a password and expiry; signed out, a wrong
  password is refused, the right one shows the Markdown preview and the
  download works; an unknown link says so.

## 9.2 Download links for folders (2026-12-20)
`open_link` takes a path inside the link and answers a folder listing or
a file; `link_page.rs` browses folders (`?p=`) with breadcrumbs, per-row
downloads and "Download all"; `crumbs` (breadcrumbs with any href),
`link_page_href`, `link_file_href`, `link_zip_href`; `send_zip` shared by
the signed-in and link zips; "Share link" on folders.

Tests:
- server (DB): a file inside a folder link downloads; `..` in any spelling
  is refused; paths start at the folder; the zip holds the folder and is
  named after it; a zip of named entries of a subfolder;
- e2e: Alice links a folder; signed out, the folder lists its contents,
  "Download all" works, a subfolder and a Markdown file inside open, the
  breadcrumbs lead back, and `..` lists nothing.

## 9.3 Upload links (2026-12-20)
`larder_db::SaveAs` (`commit_file` numbers a taken name inside its
transaction) and `CommittedFile::name`; `create_upload_link`,
`upload_link_of`, `upload_through_link`, `upload_stream_as`; the server's
`PUT /api/v1/links/{token}/upload` and kind checks; `/u/` public. The
app: link kinds in `links_api`, the dialog with a download and an upload
section for folders, `LinkUploader` on the link page (streamed `fetch`
PUTs; web-sys `RequestInit` and `Response`), `link_upload_href`.

Tests:
- server (DB): no session needed; taken names get numbers and the
  existing file is untouched; names only (`..`, `/`, empty refused); an
  upload link shows and serves nothing; a download link takes no uploads;
  upload links are for folders only;
- e2e: Alice makes an upload link to a folder (the download link stays
  separate); signed out, two files go in, a repeated name is "Uploaded as
  two (1).txt"; Alice sees all three. The folder-link test now picks the
  dialog's download section (it raced with the new upload section).

## 9.4 Link management and attempt limits (2026-12-20)
`larder_service::Attempts` (in-memory counters per target and address,
and per address), `ClientAddress`, `TooManyAttempts`; `log_in_limited`;
`unlock` takes the counters; `AuthError` and `LinkError` gain
`TooManyAttempts` (429 in the API). The server serves with
`ConnectInfo`, records the client address in the session middleware, and
has `trust_proxy` (`LARDER_TRUST_PROXY`). `Database::links_of_maker`,
`my_links` (`MadeLink`, `LinkPlace`), the `my_links` server fn, and a
Links section in Share Admin. Phase 9 is done.

Tests:
- unit: limits per target and address, per address over all targets, the
  window passing, success clearing a target; the client address from the
  peer or a trusted proxy's last `X-Forwarded-For` entry;
- service (DB): links listed per maker as they reach them (library or
  folder share), placeless once the item is deleted or the share is gone;
  link passwords cut off after ten wrong tries from one address, not from
  others;
- server (DB): ten wrong logins hold back even the right password;
- e2e: the upload-link test goes on to Share Admin, finds the link,
  deletes it, and the link then shows as removed.

## 10.1 Crypto core and locked libraries (2026-12-20)
New crate `larder-crypto` (argon2, blake3, chacha20poly1305 0.11, all
without default features): `password_key`, `wrap_key`/`unwrap_key`,
`key_check`, `LibraryKeys` (deterministic `seal_chunk`/`open_chunk`,
padded `seal_name`/`open_name`, `name_hash`). Migration 0012
(`libraries.encrypted`, `library_keys`); `LibraryKeyRecord`,
`create_library_with`, `library_key`, `set_library_key` (checks the
fingerprint); `library_record!` replaces the eight-argument function. The
service's `create_encrypted_library`, `library_key`,
`change_library_password`, `FilesError::{Encrypted, BadLibraryKey}`, and
`Scope::real` refusing encrypted libraries. The app: `encryption.rs`
(server fns, key making and storage), `encrypted_library.rs` (unlock form,
New Library with "Encrypt", Change password), `LockIcon`, logout forgets
keys; web-sys `Crypto` and `Storage`.

Tests:
- crypto: password unwraps, wrong or damaged fails, bad costs refused;
  known answers; deterministic chunks per library; padded names and
  keyed hashes;
- app: hex round trips;
- service (DB): only wrapped keys kept; bad key data, plaintext
  operations and strangers refused; a password change must keep the key;
- e2e: make an encrypted library (short password refused), lock, wrong
  then right password with "Remember this device", change the password
  (wrong current refused), logging out forgets the key, the new password
  opens it. The thumbnail test's waits now return `false` rather than
  `null` before the image exists (they failed once under load).

## 10.2 Encrypted names and the tree (2026-12-20)
`EntryName::is_name_hash`; migration 0013 (`sealed_names`);
`Database::add_sealed_names`/`sealed_names`; `free_name` refuses to number
in encrypted libraries. The service: `Scope::real` takes hash-only paths
in encrypted libraries, `Scope::plain` guards contents (downloads, zips,
thumbnails, links, uploads until 10.3), `create_folder`, `rename_path` and
upload commits check the new name, `add_sealed_names`/`sealed_names`. The
app: `sealed_folder`, `create_sealed_folder`, `rename_sealed` server fns;
`seal_new_name`, `open_names` (checks each name against its hash);
`EncryptedFolder` with decrypted breadcrumbs, New Folder, Rename, Delete;
`LibraryPage` no longer reloads its listing on folder changes inside an
encrypted library.

Tests:
- core: name hashes are 64 lowercase hex digits;
- service (DB): hash-named folders and sealed names (unknown hashes left
  out, the first sealing stays), moves on hashes, a taken name refused
  rather than numbered, plaintext renames, bad sealed names, plain
  libraries and links refused; the 10.1 test now expects plaintext paths
  refused and the root to list;
- e2e: the encrypted-library test makes, renames, opens and deletes
  folders (only hashes in the URL, names decrypted in the breadcrumbs),
  and waits for dialog fields before typing.

## 10.3 Encrypted upload (2026-12-20)
`SealingChunker` in larder-wasm (larder-crypto added there); the upload
worker takes a `key` and sends sealed chunks; `Uploads::add_sealed` (names
hashed and stored first, jobs on hash paths) and `add_sealed_failed`,
`enqueue` shared with `add`; the `keep_sealed_names` server fn;
`UploadMenu` (now `pub(crate)`, prop `sealed`) in the encrypted folder
view, whose listing follows `uploads.landed`. The service refuses streamed
uploads to encrypted libraries and lets sealed commits through.

Tests:
- server (DB): a sealed chunk goes in by the hash of its sealed bytes and
  commits to a hash path; plaintext names, the streamed upload and plain
  downloads answer 409;
- e2e: the encrypted-library test uploads a file and finds its name
  decrypted in the listing.

## 10.4 Encrypted download and preview (2026-12-20)
Routes `GET .../sealed/chunks` and `GET .../sealed` (service
`sealed_download`, `send_file` split into `respond_file`);
`plain_sizes` and DB `chunk_counts`, so encrypted listings show plaintext
sizes; app module `sealed_files` (stream, cut, open; save through the file
picker or a `Blob`; `preview_kind`); a Download row action and the
`SealedPreview` dialog in the encrypted folder view; the Modified column
hides on narrow screens there. Folder zips moved to step 10.4b.

Tests:
- server (DB): the sealed-upload test also reads the chunk list and the
  sealed bytes back, opens them, checks the plaintext size and that plain
  libraries answer 404;
- e2e: the encrypted-library test checks the size, previews the text file
  and catches its download.

## 10.4b Encrypted folder downloads (2026-12-20)
larder-app `zip_stream` (streaming zip writer, crc32fast added as a
workspace dependency; it was in the lockfile through `zip`); service
`sealed_subtree`, `plain_sizes` now takes (version, stored size) pairs;
server fn `sealed_tree` (names asked for in batches of 10000);
`sealed_files` reworked around `open_each`, `sink_for`, `finish` and
`hand_over`, plus `save_zip` and `zip_path`; folder rows of encrypted
libraries get a Download action.

Tests:
- larder-app: a zip with folders, empty and UTF-8 names reads back with
  the `zip` crate; 70001 entries take the zip64 records; DOS times;
- service (DB): the encrypted-tree test checks `sealed_subtree` (paths,
  root refused, plain libraries refused);
- e2e (`zip` added to its dev-dependencies): the encrypted-library test
  uploads a folder, catches its zip and reads it back; its rename step
  picks "Rename" by text, as folder rows now start with "Download".

## 10.5a Encrypted sharing (2026-12-20)
Share row action for folders in the encrypted folder view (owners, not in
folder shares); `ShareDialog` takes an optional `name`; `SealedText`
component and the `sealed_names_of` server fn, used on Shared with me,
Share Admin (`MadeShareInfo.encrypted`) and the encrypted view's title and
root crumb (`sealed_folder` also returns the share root's sealed name);
`is_name_hash` in the app. PLAN 10.5 split into 10.5a-c.

Tests:
- e2e `share_an_encrypted_folder`: Alice shares an encrypted folder with
  Bob; Share Admin shows its name; Bob sees "Encrypted folder", unlocks it
  with the password, sees its name and adds a folder Alice then finds;
- e2e `rename_move_and_copy`: waits for B's own listing before opening
  its "A" (the root lists an "A" too, so it could open the wrong one).

## 10.5b Encrypted move and copy (2026-12-20)
`TransferDialog` (now `pub(crate)`) takes `shown` names and `sealed`;
`FolderPicker`/`FolderNode` load levels through `child_folders`, which
opens and sorts sealed names; the encrypted view gets the transfer action,
`FolderDialog::Move`/`Copy` and a `SealedRowMenu` (Share, Move, Copy,
Rename, Delete) beside Download.

Tests:
- e2e: the encrypted-library test moves a folder into another with the
  tree, copies it back to the root and checks the copy's contents; its
  rename, delete and share steps use the row menu.

## 10.5c Encrypted trash, history and snapshots (2026-12-20)
`SealedText` rewritten around `NameBook` (shared, batched name cache;
`name_hashes_in`, `for_each_token`), `shown_text` helper,
`library_crumbs`/`crumbs_shown`; trash, file history (decrypted
downloads of old versions; `sealed_files::save` takes a version),
library history and snapshot pages open names for encrypted libraries;
plaintext sizes in file history and snapshots, none in the trash; History
and Trash links in the encrypted view, History in file rows' menus.
Phase 10 done.

Tests:
- larder-app: hashes found in text, and every piece of text passed on
  (a trailing quote was being dropped);
- e2e: the encrypted-library test reads the library history, downloads a
  file from its history, and deletes and restores a folder from the trash,
  all with opened names.

## 11.1 Admin: users (2026-12-20)
Migration `0014_quotas.sql` (`users.quota_bytes`); larder-db `admin.rs`
(`all_users`, `usage_by_owner`, `set_quota`, `set_admin`,
`libraries_of_owner`, `delete_user_giving_libraries`, `delete_user`,
`free_library_name`); service `admin.rs` (`AdminError`, `AdminUser`,
`admin_users`, `admin_create_user`, `admin_reset_password`,
`admin_set_role`, `admin_set_quota`, `admin_delete_user`) and
`auth::set_password`; app `admin_api.rs` and `admin_page.rs`
(`/admin/users`), "Admin" in the user menu for admins, `parse_size`.

Tests:
- larder-db: taken library names get " (from user)", numbered and
  shortened;
- larder-app: sizes parse in binary units;
- service (DB) `admins_manage_users`: members refused, usage (old versions
  not counted), quotas, the last admin, password reset ending sessions,
  deletion with an heir (renamed clash, share with the heir gone) and
  with libraries, no self-deletion;
- e2e `administer_users` (helper `create_user_with` for admins): no admin
  area for members; add a user, a refused and a set quota, a role, a
  password reset, and deleting users both ways.

## 11.2 Quotas (2026-12-20)
larder-db `quota_of`, `usage_of`, `chunks_size`; service `quota.rs`
(`listed_size`, `ensure_room`, `ensure_not_full`, `subtree_size`,
`my_space`); checks in `commit_file_as` (so uploads, link uploads and
sealed commits), `copy_path`, `copy_paths` and the four restores;
`FilesError::QuotaExceeded` (413); `UserInfo.space` and "X of Y used" in
the user menu. The e2e `open_user_menu` now finds and clicks in one step
(the header can remount between the two).

Tests: service (DB) `quotas_limit_what_owners_store` (no quota, refused
upload, new version counting the difference, refused copy, a member's
upload counting against the owner, restores refused when full and
allowed below); e2e `administer_users` extended (quota in the menu, a
refused upload).

## 11.3 Admin: libraries and storage (2026-12-20)
larder-db `all_libraries` (`AdminLibraryRecord`), `transfer_library`,
`storage_stats` (`StorageStats`); service `admin_libraries`,
`admin_transfer_library`, `admin_delete_library`, `admin_storage`
(`AdminError::NoLibrary`); app server fns of the same names, pages
`AdminLibrariesPage` (Transfer and Delete dialogs) and `AdminStoragePage`,
the side nav's Admin section, CSS for tags and storage figures.

Tests: service (DB) `admins_manage_libraries` (members refused, listing,
storage counts with a shared chunk, transfer with rename, share and link
removal, delete); e2e `administer_libraries_and_storage` (no admin nav for
members, storage figures, libraries table, transfer, delete).

## 11.4 Favorites (2026-12-20); phase 11 done
Migration `0015_favorites.sql`; larder-db `favorites.rs` (`add_favorite`,
`remove_favorite`, `favorites_of`, `favorite_nodes`, `starred_scopes`);
service `favorites.rs` (`set_favorite`, `favorites`, `favorite_nodes`,
`starred_libraries`); app `favorites.rs` (server fns `set_favorite`,
`list_favorites`, the `Star` button, `FavoritesPage` at `/favorites`),
`starred` on `EntryInfo`, `SealedEntry` and `LibraryInfo` (with
`mark_starred` for library lists), stars in folder, encrypted folder,
library and shared rows, "Favorites" in the side nav.

Tests: service (DB) `favorites_follow_their_items` (library and folder
stars, twice is once, missing and foreign items refused, rename and move
followed, trash hides, folder-share stars and unsharing); e2e
`star_favorites` (stars kept over a reload, the Favorites page, unstarring
there).

## 12.1 Benchmarks (2026-12-20)
larder-e2e `tests/bench.rs` (ignored): the release binary over loopback
HTTP, a 1 GiB upload and download, 10,000 small files, listing, rename and
move, against a plain file baseline; the shared server and database helpers
moved to `tests/support/mod.rs`; reqwest (already in the lockfile) as a
dev-dependency. Results and causes in D-051.

## 12.1b Group commit (2026-12-21)
larder-db `commit_queue.rs` (queues by library and author, a draining
task, batches without duplicate paths, fallback one by one),
`Database::commit_files_now` with a savepoint per file and the change's
description written last, `commit_in`; tokio (sync, rt) for larder-db; the
upload worker runs four jobs at once. The e2e `row_menu` helper opens and
clicks in one retried step (a listing could render again in between).

Tests: service (DB) `commits_made_together_are_committed_together` (41
concurrent commits: fewer changes, a failing one alone refused, two
versions of one file in two changes).

## 12.2 Security review (2026-12-21)
larder-server `security_headers.rs` (a layer over every route);
`origin_check::redacted`; service `quota::room` and the check in
`upload_stream_as`; cargo-audit installed in `~/.cargo/bin`. Findings and
what was accepted in D-053.

Tests: router `responses_carry_security_headers`; origin_check
`link_tokens_stay_out_of_logs`; service (DB) `quotas_limit_what_owners_store`
extended (a streamed upload past the quota stops after one piece).

## 12.4 Install and operations docs (2026-12-21)
`docs/INSTALL.md`, `docs/BACKUP.md`, `dist/larder.service`; a backup and
restore tried end to end (D-055).

## 12.3 Static release build (2026-12-21); phase 12 done
`scripts/release.sh`, mimalloc for musl targets, `strip = true`, the CLI
named `larder`; the e2e suite and the benchmark run against the binary
alone (D-054). `share_with_all_and_share_admin` checks the saved
permission after a reload.

## 13.1 Phone layout (2026-12-21)
Drawer side nav, wrapping title bars and stacked table rows up to 900 px;
the desktop icon-name gap fixed; e2e at a desktop window size plus a phone
test (D-056).

## 13.2 Polish batch (2026-12-21)
404 page, file-type icons, clearer delete dialogs, one header for unlocked
encrypted libraries, drop hint, snapshot order and breadcrumbs, library
name in the move tree, link colours, restore several and empty the trash
(D-057).

## 13.3 Search (2026-12-21)
A name filter in folders and a search across every library the user can
open, from the top bar; a trigram index; 1-2 ms on 10,000 names (D-058).

## 13.4 Quota warnings and sizes (2026-12-21)
Warnings when space is nearly or fully used, in the user menu and the
upload panel; 507 for out-of-space uploads with advice; library sizes in
My Libraries and folder sizes and counts in the details panel (D-059).

## 13.5 Links (2026-12-21)
Folder download links that take uploads into any of their folders;
changing a link's password, expiry and uploads after it is made; copying
a new link together with its password (D-060).

## 13.6 History by day (2026-12-21)
The library history grouped by day with times, narrowed by date and file
name, and each change's files listed (D-061). The file page follows.

## 13.6 The file page (2026-12-21)
Star, share, rename and delete on the file page; image actual size and
full screen; CSV and TSV as tables (D-062).

## 13.7 Two-factor sign-in (2026-12-26)
TOTP with an authenticator app, set up from a QR code or the key and
confirmed with a code; ten recovery codes, each working once; codes
refused when replayed; wrong codes limited like passwords; an
administrator can turn it off for a user (D-063).

## Correctness audit (2026-12-27)
Seven read-only agents audited the code by area and fixed what they
confirmed on their own branches; merged, reviewed and checked together.
Session cookies renewed and expired sessions swept; tree changes locked
before their checks; long numbered names; restore-removed entries in the
trash; chunk temp files and GC rows on failures; HEAD not counted; drops
on encrypted libraries sealed; upload jobs wait for their folder; dialogs
reset; and smaller fixes (D-064).

## Sealed chunk limit (2026-12-27)
Full-size chunks of encrypted libraries upload: the limits allow the
40 bytes sealing adds, for encrypted libraries only (D-065).

## Current-password limits (2026-12-27)
Wrong current passwords in Settings (password change, two-factor setup,
recovery codes, turning two-factor off) count against the account's
sign-in limit (D-066).

## Search in folder shares (2026-12-27)
Search fills its 100 results with matches the user can open: matches
outside a shared folder no longer use up the limit (D-067).

## A deleted owner's groups (2026-12-27)
Deleting a user who owns groups asks the administrator who owns them
next, or deletes them (D-068).

## Encrypted snapshot downloads (2026-12-27)
Files and "Download all" on snapshots of encrypted libraries, decrypted and
zipped in the browser (D-069).

## Nonce-based script policy (2026-12-27)
Pages run only Larder's own scripts and inline scripts carrying the
page's nonce (D-070).

## Security keys (2026-12-27)
Security keys (WebAuthn) as a second sign-in step beside the authenticator
app: added and removed in Settings, used at the code step (D-071).

## Folder view kept across reloads (2026-12-27)
A reload of the folder shown (each upload landing, each change) used to
build its whole view again, so the name filter lost focus mid-typing and
the details panel flickered. The view is now built only for another folder
and updates its rows in place; the browser test checks the filter keeps
focus while a file lands. The router also states the 2 MiB request-body
limit for server functions (axum's default) and tests it.

## Project front page (2026-12-29)
A README (what Larder is, features and gaps, screenshots from the browser
tests, a quick start checked against a scratch database), docs/BUILDING.md
(tools, builds, development, tests), CONTRIBUTING.md, SECURITY.md, and
GitHub issue forms and a pull request template.

## 14.1a OpenDocument packages and lossless XML (2026-12-29)
New crate `larder-odf`: OpenDocument zip packages read within limits and
written as the standard requires, and XML parts as trees that write back
everything they read (D-072). Dependencies quick-xml and flate2, with the
owner's yes. Documents made with LibreOffice round-trip, and LibreOffice
reads Larder's output identically.

## 14.1b Paragraph runs and styles (2026-12-29)
`larder-odf` reads a text document's paragraphs as runs of plain text with
their spans and links, following LibreOffice's whitespace rules case by
case, writes edited runs back so they read the same, and resolves named and
automatic styles to the formatting shown (D-073).

## 14.1c Blocks, new styles and new documents (2026-12-29)
`larder-odf` reads a text document's body as paragraphs, lists, sections and
tables (everything else kept whole), adds formatting as shared automatic
styles (text, paragraph, bulleted and numbered lists), and makes new blank
documents with the usual styles. LibreOffice reads a Larder-made document
with every format intact (D-074). The text model of 14.1 is done.

## 14.2a Saves over the version opened (2026-12-30)
Saves from the coming editor carry the file version they started from and
are refused (412) if another version landed meanwhile, checked inside the
commit transaction. Upload and commit responses now give the new version
(D-075). The owner chose a continuous page and A4 for the editor.

## 14.2b Documents shown as a page (2026-12-30)
`.odt` files open on their page as one continuous sheet at the document's
width and margins, with its formatting, lists and tables, rendered on the
server from larder-odf, with every value from the file checked (D-076).
Share links show them too.

## 14.2c Editing documents in the browser (2026-12-30)
`larder_odf::Editor` holds every edit: typing, deleting, Enter,
formatting, links, paragraph styles, alignment, lists with indent, and
undo. Its positions map onto the browser's (D-077). The file page of an
`.odt` is now an editor with a toolbar and shortcuts, in Rust through
`web-sys`. It autosaves over the version opened and offers a copy on a
conflict (D-078). Checked by saving and reopening, in LibreOffice, and
in a browser test. Two reviews found about thirty problems: duplicated
bookmarks, list moves changing the reading order, a Ctrl+S crash, late
saves landing on the next document, input method caret drift. Each fix
has a test where one could be written outside a browser.

## 14.2d New documents (2026-12-30)
"+ New Document" makes an empty A4 `.odt` in the folder, never over an
existing file, and opens it for editing (D-079). Checked by a service
test against the database and a browser test.

## 14.2e Tables in the editor (2026-12-30)
A Table menu inserts tables and adds or deletes rows and columns
(D-080). New tables are full width with bordered cells, as in a word
processor. Checked by model tests, in LibreOffice, and in a browser
test that inserts one, types in it, adds a row and reloads.

## 14.2f Pictures shown in documents (2026-12-30)
Documents show their pictures instead of a placeholder, in the page and
in the editor (D-081). Each picture is served from the version shown,
one zip entry at a time, by its bytes' type and with the sandbox
headers. Pictures linked from other sites, SVG, WMF and EMF still show
as a placeholder. Checked by unit, database, API and browser tests,
with a new LibreOffice test document.

## 14.2g Pictures added in the editor (2026-12-30)
"Insert picture" in the editor's toolbar puts a picture from the
computer in the text at the caret, scaled to fit the page (D-082). It
shows at once, is saved in the document with a manifest entry, and
LibreOffice draws it in the line. Pictures undone before saving aren't
saved.

## 14.2h Formatted paste (2026-12-30)
Pasting from a web page, Word or Google Docs keeps headings, lists,
alignment, bold, italic, underline, colours, sizes, fonts and safe links
(D-083). The browser parses the HTML; Larder's own code decides what to
keep. A pasted screenshot goes in as a picture.

## 14.2i Markdown and web-page downloads (2026-12-30)
A document's page now offers it as Markdown or as a single web page
with its pictures inside, beside the usual download (D-084). Markdown
keeps headings, lists, quotations, code, tables, links, bold, italic and
strikethrough.

## 14.2j Word downloads (2026-12-30)
Documents also download as Word files, with their headings, formatting,
alignment, lists, tables, links and pictures (D-085); LibreOffice opens
them as Larder shows them. Fixed: after a formatted paste, paragraphs
following a centred one were centred too.

## 14.2k Documents in encrypted libraries (2026-12-30)
Text documents in encrypted libraries now open in the editor, decrypted
in the browser, and save back sealed, with their pictures and the same
conflict handling (D-086). Their Markdown, web page and Word downloads
are made in the browser too. This completes 14.2, the document editor.

## 14.3 Plain text and Markdown editing (2026-12-30)
Text, Markdown, CSV and code files up to 1 MiB now have an "Edit" button
for those who may change them. It opens a plain editor that saves as
you type, over the version read, keeps the file's line ends, and draws
Markdown beside the text (D-087).

## 14.4a Word files (2026-12-30)
Word files (`.docx`) now show as documents, pictures included, and "Open
in editor" makes an editable `.odt` copy beside them, with headings,
lists, emphasis, links, tables and pictures kept (D-088). The Word file
itself is never changed.

## 14.4b Spreadsheets (2026-12-30)
Spreadsheets (`.ods`, `.ots`, `.xlsx`) now show as tables, one per sheet,
with column letters, row numbers, merged cells and Excel's number and
date formats (D-089). Large and hostile files show their first rows and
columns with a note.

## 14.4c Presentations (2026-12-30)
Presentations (`.odp`, `.otp`, `.pptx`) now show as slides of their own
shape, with their text, bullets, pictures and tables where the file puts
them (D-090). That completes 14.4, Office previews and import.

## 15.1 Content search (2026-12-30)
The search page now finds files by the words inside them, below the name
matches, with the words marked in a snippet (D-091). Text, Markdown,
CSV, JSON, code and web pages are indexed in the background within
seconds of being written; existing files are indexed after the upgrade.
Encrypted libraries are never indexed.

## 15.2 Office files in content search (2026-12-30)
OpenDocument text, spreadsheets and presentations, and Word, Excel and
PowerPoint files are now found by their words, with snippets (D-092).
Only the parts holding words are unpacked, within limits, so a small
file that unpacks to gigabytes is refused.

## 15.4 Content search administration (2026-12-30)
Admin, Storage now shows the content search index: its size, the files
waiting and the files whose words couldn't be read, with a switch to
turn content search off, the language words are read in, and a button
to rebuild the index (D-093).

## 15.3 PDF text in content search (2026-12-30)
PDF files are now found by the words on their pages, with snippets
(D-094). Each PDF is read by a separate process with its own memory and
time limits, so a damaged or hostile file fails on its own and is listed
under Admin, Storage. Scans without a text layer aren't searchable.

## 16.1a The spreadsheet model (2026-12-30)
`larder-odf` opens OpenDocument spreadsheets for editing: sheets, cells
and their values, formulas and merges, read and changed through the
repeated rows and columns ODF stores, so a huge sheet costs no more than
its file. What isn't changed is written back as it was, and LibreOffice
opens the result with its formulas recalculated (D-095).

## 16.1b Spreadsheet formatting (2026-12-30)
`larder-odf` reads and sets a spreadsheet's cell formats (font, colours,
borders, alignment, wrapping) as shared automatic styles that keep each
cell's number format, column widths, row heights and frozen panes, a
run of cells at a time so whole columns cost no more than one cell.
Sheet names are checked as LibreOffice checks them. LibreOffice reads
every format back (D-096).

## 16.1c Number formats (2026-12-30)
`larder-odf` reads a spreadsheet's number formats, shows values as they
say (decimals, grouping by language, currencies, percentages,
scientific notation, fractions, dates, times and conditional sections)
exactly as LibreOffice shows them, and writes new formats LibreOffice
shows the same way. Setting a value writes the text its format shows.
The sheet model of 16.1 is done (D-097).

## 16.2 Formulas (2026-12-30)
`larder-odf` reads and works out spreadsheet formulas: references to
cells, ranges and other sheets, the operators, and fifty functions from
SUM to VLOOKUP, with LibreOffice's error values. A recalculation works
every formula out in dependency order, gives cycles `Err:522`, and keeps
the saved result of any function it doesn't know yet. Checked against
134 formulas LibreOffice worked out (D-098).

## 16.3a The spreadsheet editor begins (2026-12-30)
Writers open `.ods` files in an editor: a grid drawn a window at a time
as it scrolls, cells selected by mouse or keys, and a formula bar where
values and formulas are typed as LibreOffice takes them (`=SUM(A1:B2)`,
`12%`, `2024-03-01`). Formulas are worked out again in the browser.
Changes save a few seconds later, over the version read; if someone
else saved first, they can go to a copy (D-099).

## 16.3b Ranges, copy and paste, fill, undo (2026-12-30)
In the spreadsheet editor, ranges are selected with Shift and the arrow
keys, Shift+click or dragging. Copy and paste keep formulas within
Larder, moving their references as LibreOffice does; tables from other
programs paste as tab-separated text or HTML, each cell read as typed.
Ctrl+D and Ctrl+R fill down and right, Delete empties a range, and the
last 50 changes can be undone and redone (D-100).

## Pages change in place (2026-12-30)
"Done" after editing a text file, "Save my copy" in the editors and
signing in with a security key now move to the next page without
loading it again, as the rest of the interface already did (D-101).

## 16.3c Rows, columns, sheets, sorting (2026-12-30)
In the spreadsheet editor, rows and columns are inserted and deleted
from the toolbar, sheets are added, renamed, moved and deleted from
their tabs, and ranges are sorted; formulas, named and print ranges
follow the cells they point at, and merges grow and shrink (D-102).

## 16.3d The formatting toolbar (2026-12-31)
The spreadsheet editor has a formatting toolbar: bold, italic,
underline, strikethrough, size, colours, alignment, wrapping, merging,
borders and number formats; the grid now draws borders and vertical
alignment (D-103).

## 16.3e New spreadsheets (2026-12-31)
"+ New Spreadsheet" in a folder makes an empty spreadsheet and opens it
in the editor (D-104).

## 16.3f Spreadsheet downloads (2026-12-31)
Spreadsheets download as Excel workbooks, written by Larder, and each
sheet as CSV (D-105).

## 16.3g Excel workbooks opened as copies (2026-12-31)
"Open in editor" on an `.xlsx` makes an `.ods` copy beside it, with its
values, formulas, styles and layout, and opens it (D-106).

## 16.3h Spreadsheets in encrypted libraries (2026-12-31)
`.ods` files of encrypted libraries open in the spreadsheet editor (or
as tables to read), decrypted, saved sealed and converted to Excel and
CSV in the browser (D-107). Phase 16 is done.

## 17.1a Spreadsheet operations for editing together (2027-01-01)
The owner chose WebSockets and no live editing in encrypted libraries for
now. Spreadsheet changes become operations with formats by value, their
undo, and their places moved through others'. The server's copy is the
authority and browsers run their own changes again on top; a randomised
test ends with every copy identical to the server's (D-108).

## 17.1b Text document operations for editing together (2027-01-01)
Text document edits become operations, with the same server-authoritative
scheme as spreadsheets. Places move by comparing the text before and
after each change, and undo puts back what a change covered, by value.
A randomised test ends with every copy identical to the server's. On the
way, a place past the last paragraph could panic the editor; it no
longer does (D-109).

## 17.1c Live sessions on the server (2027-01-01)
A file opened by several people has one live session on the server,
over a WebSocket from Larder's own pages. Changes are checked, ordered
and sent to everyone, and the document is saved as a version every 30
seconds and when the last person leaves. A browser joins from the
document as it stands (D-110).

## 17.2a The spreadsheet editor live (2027-01-01)
The spreadsheet editor edits together (D-111, amending D-108): a
page's changes are `SheetOp`s through a `SheetReplica`, others'
changes show as they are typed, and each one's selection is drawn in
their colour with their name, with an "Also here:" list. Undo takes
back one's own changes only, and a deleted sheet can be undone
(`RestoreSheet`, past 20,000 cells it cannot). A page that leaves
holds its connection until its last changes are confirmed. The
encrypted libraries still edit alone (D-107). The e2e harness brings
a page to front before clicking it: a background tab produces no
frames in headless Chromium, and `Element::click` waits for one.

## 17.2b first half: Picture operations for editing together (2027-01-01)
`TextOp::Picture` puts a picture in place of a selection, its bytes and
title travelling by value like a paste's; like a table it is not
undone, and the undo steps before it go (the owner's decision, D-112).
A `Pictures/larder-` part the text no longer shows now leaves a copy's
memory and a save on every copy, so the file a save writes depends only
on what the text shows and copies edited together stay byte-identical;
the list of the parts an editor added is gone. The randomised
convergence test makes pictures among its operations.

## 17.2b The document editor live (2027-01-01)
The document editor edits together (D-112): a page's changes are
`TextOp`s through a `TextReplica`, others' changes show as they are
typed, and each one's selection is drawn on the paragraphs it covers in
their colour with their name, with an "Also here:" list. Undo takes
back one's own changes only. A picture's bytes travel with its change,
and each copy shows it from a `blob:` URL of its own until the session
saves. A page that leaves holds its connection until its last changes
are confirmed. The encrypted libraries still edit alone (D-086), and
`DocumentEditor`'s `version` property is gone: a page starts from the
welcome's document, not the version it was drawn from. The browser
bundle needs the `wasm32-unknown-unknown` Rust target, which was added
here with `rustup target add`.

## Audit follow-up: a refused undo keeps its step (2027-01-01)
A correctness audit of Phase 17 found that `TextReplica::undo` and
`redo` and `SheetReplica::undo` and `redo` popped their step and then
made it, and when the making failed — a `waiting` list at its cap, or
an operation that no longer applies — the step was silently lost: not
back on its stack, not in redo. A refused step now goes back where it
was, so a later undo or redo can try again; two regression tests fill
`waiting` to its cap, refuse the undo, drain the waiting changes and
make the step again. The rest of Phase 17 audited sound: the server
session's ordering, saves and limits; the replicas' merge maths (the
randomised convergence tests cover them); both editors' live wiring and
cleanup; the e2e assertions.

The two live e2e tests had a race of their own. Closing the second tab
while it still had unsaved changes made the page ask whether to leave;
the asking blocks a headless close, so the tab's connection stayed
open, the session never saw it leave, and the first tab's "Also here"
list never cleared. The documents test failed on this race on the clean
tree too; the spreadsheet test passed only by luck, its save happening
to finish first. Both tests now wait for the second tab to save before
closing it, so the close is clean and the list's clearing means what it
says.
