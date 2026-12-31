# Larder plan

Read only the section for the current step (`rg -n '^## |^### ' PLAN.md`). Each
step is one commit on `main` (no branches or PRs, see AGENTS.md). Steps in later
phases are outlines; detail them in this file (as their own commit or the first
commit of the step)
before starting them.

## Phase 0: Planning
### 0.1 Planning docs
AGENTS.md, CLAUDE.md, STYLE.md, PLAN.md, PROGRESS.md, HISTORY.md,
docs/ARCHITECTURE.md, docs/DECISIONS.md, docs/inventory/seafile-features.md.

## Phase 1: Foundations
### 1.1 Workspace skeleton and single binary
- Cargo workspace with the crates from AGENTS.md's layout (empty modules are fine).
  Edition 2024, `resolver = "3"`, latest stable versions of leptos, leptos_axum,
  axum, tokio, sqlx, cargo-leptos (install user-locally with `cargo install
  --locked cargo-leptos`; record the version in HISTORY.md).
- Workspace `[lints]` table and `clippy.toml` implementing every **[lint]** rule in
  STYLE.md (`unwrap_used`, `missing_assert_message`, `undocumented_unsafe_blocks`,
  `disallowed-methods` for mutex poison access and `catch_unwind`,
  `too-many-lines-threshold = 100` as advisory, etc.).
- `larder serve` renders one SSR Leptos page ("Larder" title bar in the accent colour
  with an empty side nav) and hydrates it (a counter button proves hydration).
- Assets embedded into the binary; verify by copying `target/release/larder` alone
  into an empty temp dir and loading the page plus its `.wasm`.
- Config: TOML file + `LARDER_*` env overrides (listen address, data dir, database
  URL). CLI with clap (`serve`, later `admin ...`).
- Fill in AGENTS.md's build and test commands with what actually works.
- Done when: fmt, clippy `-D warnings`, the wasm check and `cargo test` pass, and the
  single-binary check works.

### 1.2 Database plumbing
- `scripts/dev-db.sh up|down|psql` (podman, `postgres:19`, port 55432, password from
  untracked `.env`). sqlx pool, migrations embedded with `sqlx::migrate!`, run on
  startup. `/healthz` checks the database.
- Test harness: `db-tests` feature + `#[sqlx::test]`; one smoke test.
- `.sqlx/` offline cache committed; `SQLX_OFFLINE=true` for normal builds.

### 1.3 Chunk store and benchmarks
- `larder-chunk`: streaming FastCDC + BLAKE3 over `AsyncRead` and over byte slices
  (for WASM). `larder-store`: write (temp, fsync, rename, dir fsync), read, read
  range, exists, list-for-GC.
- Criterion benchmarks: chunk+hash throughput; store write/read of 1×4 GiB, 10,000×
  16 KiB; edit-in-middle dedup ratio. Pick final chunk sizes from the results and
  record them in D-004 and the performance targets.
- Verify the chunker builds for `wasm32-unknown-unknown`.

## Phase 2: Accounts
### 2.1 Users and sessions (done, D-014)
Argon2id password hashes; sessions table (random token in an HttpOnly, SameSite=Lax
cookie, only its hash stored); Origin check on state-changing requests; `larder admin
create-user`; login/logout pages; auth extractor for Axum and server functions.
### 2.2 App shell (done; details panel moved to 3.2, where it first shows something)
Seafile-like layout (top bar, side nav, main pane, details panel) per
docs/inventory/seafile-features.md; user menu; password change.

## Phase 3: Libraries and tree
### 3.1 Schema and core operations (done, D-015; file tables moved to 4.1)
Migrations for libraries, library_changes, nodes, entries, entry_history,
file_versions, file_version_chunks, chunks (D-003). Library create/rename/delete.
Folder delete moves the whole subtree to history (D-003); measure it on a
1,000,000-entry subtree and batch inside the transaction if it is too slow.
### 3.2 Browsing UI (done, D-016; list/grid toggle moved to phase 7)
My Libraries list; folder view with breadcrumbs, list/grid, sorting; empty states;
the right-hand details panel (library/file info).
Test listing of 10,000 entries against the target.

## Phase 4: Upload and download
### 4.1 Chunked upload API and plain streaming upload (D-006) (done, D-017)
Migration for file_versions, file_version_chunks and chunks (D-015), and the
foreign key from entries.file_version_id.
### 4.2 Browser uploader: Web Worker in WASM, parallel chunk PUTs, resume, progress dialog, folder upload (done, D-018)
### 4.3 Download: streaming, Range, folder/multi-select zip (streamed, no temp file) (done, D-019)

## Phase 5: File operations
mkdir, new file, rename, move, copy (metadata-only), delete, multi-select, conflict
naming ("name (1).ext").
### 5.1 Rename, move and copy (done, D-020)
Rename in place; move and copy of files and folders into another folder of the same
library (D-003: a move is one row update, a copy is new entries that point at the
same file versions, one statement for a whole folder); conflict naming
"name (1).ext"; refusal to move a folder into itself; a move/copy dialog with a
folder tree.
### 5.2 Multi-select and batch actions (done, D-021)
Checkbox column and select-all; toolbar actions for the selection (download as zip,
move, copy, delete); "New File" (an empty file); deleting large folders in the
background (D-015 follow-up) if measurements need it.

## Phase 6: History
Retention rules: D-022.

### 6.1 Trash (done, D-023)
A library's Trash page lists what was deleted (each delete's top entries,
with when and by whom), and restores an entry with everything that was
deleted with it, to its old folder or to the root if that folder is gone,
with a numbered name if its own is taken.

### 6.2 File history (done, D-024)
A file's versions with time, author and size; download any of them, and
restore one as a new current version.

### 6.3 Library snapshots (done, D-025)
A library's list of changes; browse the library as it was after any change,
download from it, restore an entry from it, or restore the whole library to
it (one new change).

### 6.4 Chunk compression (done, D-026)
zstd per chunk, kept only when it saves enough space; a header flag in the
chunk file (D-012), so old chunks stay readable. Measure that uploads and
downloads keep their speed, and the saving on text.

### 6.5 Retention, jobs and GC (done, D-027)
A background job runner in the server. Jobs: trash purge after 30 days,
history pruning by the D-022 rules, the GC sweep of unreferenced versions
and chunks (D-005; versions are shared by copies, D-020), and deletes of
very large folders (D-021). Library settings for history (one year or
unlimited), showing how much space history takes.

## Phase 7: Previews
Image/text/Markdown/PDF/audio/video viewers; thumbnails generated on demand and
cached (not for encrypted libraries).

### 7.1 File viewer, with images, text, Markdown, audio and video (done, D-028)
A file page (`/library/:id/file?p=`) opened by clicking a file: name, size,
time, Download and History, previous/next file of the folder, and a viewer
chosen by extension. Images (not SVG) in an `<img>`, text and code as plain
text (the first 1 MiB), Markdown rendered on the server with raw HTML
escaped, audio and video in the browser's players (Range is served already).
Other files: "No preview" with Download. A `view` endpoint serves content
inline only for an allowlist of types, with `nosniff` and a sandboxing CSP,
so an uploaded HTML or SVG file can never run as the site.

### 7.2 PDF (done, D-029)
Show PDFs in the file page: the browser's own viewer from the `view`
endpoint if it can be sandboxed safely, else a bundled pdf.js; decide by
testing in Chromium and record it.

### 7.3 Thumbnails and the grid view (done, D-030)
Thumbnails for common image formats, made on the server on demand (pure
Rust decoders), at most a few at once, cached on disk by content hash and
size (so copies and versions share them) and dropped by the GC sweep when no
version has that content. Shown in the folder table, and in a grid view
toggled from the toolbar.

## Phase 8: Groups and sharing (done)
Groups and members; share libraries/folders to users and groups with r/rw;
Shared with me, Shared with all, Share Admin pages; permission checks centralised in
larder-core.

Defaults chosen like Seafile's: any user may create groups; a share is
read-only or read-write; only a library's owner shares it or its folders
(recipients never re-share); the owner alone renames, deletes, changes
history settings or restores the whole library.

### 8.1 Access rules and sharing a library with users (done, D-031)
One place decides what a user may do with a library: `larder_core::Access`
(`Read`, `ReadWrite`, `Owner`) and the rules for each operation, with the
service's `library()` check replaced by an access lookup that every read
and write goes through (the HTTP API, server functions, downloads, zips,
uploads, history, snapshots, trash, previews, thumbnails). A `shares` table
(library, optional folder node, user or group, permission). A Share dialog
on the libraries page (find users by name, pick read-only or read-write,
change or remove), a "Shared with me" page, and read-only libraries
showing no write actions. Tests for every write being refused read-only.

### 8.2 Groups (done, D-032)
Groups with an owner, admins and members; pages to create groups, list
mine, manage members (add by name, set admin, remove, leave), rename and
delete. Libraries can be shared with a group; members get the access, and
the group's page lists its libraries.

### 8.3 Sharing a folder (done, D-033)
Share a folder (not just a whole library) with users or groups. Recipients
see it in "Shared with me" as its own root: the folder's contents, with
paths inside the share, never anything outside it. Moving or renaming the
folder keeps the share (it names the folder's node, not its path);
deleting it ends the share until it is restored.

### 8.4 Shared with all and Share Admin (done, D-034)
An owner can share a library with every user of the instance, read-only or
read-write ("Shared with all" page). "Share Admin" lists everything the
user has shared (libraries and folders, to whom, which permission) and
changes or removes it in place.

## Phase 9: Share links (done)
Download links (password, expiry, view of folder), upload links (plain streaming
upload), link management pages.

Defaults: a link is made by the library's owner or anyone with read-write
access to it (through a library or folder share, within that share); it
lives until it expires or is deleted, and stops working while its file or
folder is deleted or the maker loses access. Links name the node, so a
moved or renamed item keeps its link. Tokens are 128 random bits in the
URL; passwords are hashed like account passwords.

### 9.1 Download links for files (done, D-035)
A `share_links` table (token, library, node, maker, kind, optional password
hash and expiry, view and download counts). "Share link" in a file's menu
makes or shows its link, with an optional password and expiry. A public
page `/d/<token>` (no account needed) shows the file's name, size and
preview, with a download button; a password form first when it has one
(a cookie for that link afterwards). Expired, deleted or revoked links say
so plainly.

### 9.2 Download links for folders (done, D-036)
The same for folders: `/d/<token>` browses the folder read-only (folders,
files, previews, single downloads and zips), never anything above it.

### 9.3 Upload links (done, D-037)
A folder's upload link: `/u/<token>` lets anyone with the link (and
password, if set) upload files into that folder, streamed like ordinary
uploads; existing files are never replaced (a taken name gets a number).
The uploader can't see what is in the folder.

### 9.4 Link management and attempt limits (done, D-038)
"Links" in Share Admin lists the user's download and upload links (item,
created, expiry, counts), copies or deletes them. Wrong passwords for links
and for logging in are limited (per link or account and per address), so
neither can be guessed at speed.

## Phase 10: Encrypted libraries (D-007) (done)
WASM crypto (Argon2id, XChaCha20-Poly1305, keyed BLAKE3); create/unlock/change
password; encrypted upload and download in the browser; encrypted names with a
keyed-hash lookup column (D-007).

Decisions (the user, 2026-12-20): an unlocked library stays unlocked for
the tab's session (`sessionStorage`); a "Remember this device" box keeps
the key until logout (`localStorage`, cleared by logging out). Encrypted
libraries have no share links; sharing with users and groups works, and
recipients need the library password. Folder downloads are zipped in the
browser and streamed to disk.

Defaults: the server stores only the Argon2id salt and parameters, the
wrapped library key and a key check; a forgotten password loses the
library (said plainly when creating one). Nothing moves or copies between
an encrypted library and another library. No previews made on the server,
thumbnails or search; the browser previews what it can decrypt.

### 10.1 Crypto core and locked libraries (done, D-039)
A `larder-crypto` crate (native and WASM) with the key derivation,
wrapping, sealing and keyed hashes, and known-answer tests. Libraries gain
encryption fields; "New Library" can make an encrypted one; the library
opens behind an unlock dialog (with "Remember this device"); the owner can
change the password (the library key is re-wrapped, nothing re-encrypted).
The server refuses its plaintext operations for encrypted libraries.

### 10.2 Encrypted names and the tree (done, D-040)
Entries of encrypted libraries are named by keyed name hashes, with a
dictionary of sealed names; uniqueness and lookups use the hash. The
browser decrypts, checks and sorts listings, and addresses entries by name
hashes, so plaintext names never reach the server (nor its logs through
URLs). Create, rename and delete in the browser; moves, trash and history
work on hashes on the server (their dialogs and pages come in 10.5).

### 10.3 Encrypted upload (done, D-041)
The upload worker seals chunks in WASM with keyed-BLAKE3 ids (dedup only
inside the library), sends them through the chunk API as opaque blobs and
commits with the sealed name.

### 10.4 Encrypted download and preview (done, D-042)
Files are fetched and decrypted in the browser, streamed to disk (File
System Access API, else an in-memory `Blob`); images, text (Markdown as
text), audio, video and PDF preview from decrypted data. Listings show
plaintext sizes (stored size less 40 bytes per chunk).

### 10.4b Encrypted folder downloads (done, D-043)
Folder downloads are zipped in the browser (names opened, files decrypted
one after another) and streamed the same way.

### 10.5a Encrypted sharing (done, D-044)
Shares of encrypted libraries (recipients unlock with the password),
"Share link" hidden, folder shares inside encrypted libraries, their names
opened where the key is known.

### 10.5b Encrypted move and copy (done, D-045)
Move and copy with a decrypted folder picker.

### 10.5c Encrypted trash, history and snapshots (done, D-046)
Trash, file history, library history and snapshots with decrypted names.
Downloading files and zips from snapshots of encrypted libraries came
later (D-069).

## Phase 11: Admin and quotas (done)
Admin pages for users, libraries, storage stats; per-user quotas enforced at commit;
favorites.

Decisions (the owner's, 2026-12-20):
- A quota counts the current files of the libraries a user owns, at the
  sizes listings show (before sealing for encrypted libraries); trash and
  old versions don't count.
- Users have no quota until an admin sets one; there is no server-wide
  default.
- Deleting a user: the admin either hands their libraries to another user
  or deletes them with the account.
- Admins see metadata only (names, owners, sizes, storage stats) and can
  delete or transfer libraries, but can't browse or download content that
  isn't shared with them.

### 11.1 Admin: users (done, D-047)
An admin area (only for admins, linked from the user menu): users with
role, quota and usage; create users, reset passwords, change roles, set
quotas, delete users (transfer or delete their libraries). The last admin
can't be removed or demoted.

### 11.2 Quotas (done, D-048)
Usage computed per owner; enforced where content is added (chunk commits,
new and copied files, restores, uploads through links: the library
owner's quota); a clear "quota exceeded" error (413 in the API); usage
shown to the user ("X of Y used") in the user menu and settings.

### 11.3 Admin: libraries and storage (done, D-049)
All libraries with owner, size, encrypted and files count; transfer and
delete; storage stats (stored bytes, logical bytes, dedup and compression
savings, counts).

### 11.4 Favorites (done, D-050)
Star files, folders and libraries; a Favorites page in the side nav.

## Phase 12: Release hardening (done)
Benchmarks against targets; security review; static release build; install docs and
a systemd unit; backup/restore guide (Postgres dump + chunk dir).

### 12.1 Benchmarks against the targets (done, D-051)
A `larder-bench` tool (not shipped) that starts the server on a throwaway
database and store and measures, over loopback HTTP: a large upload and
download (sealed-free, streamed API), 10,000 small files in one batch, listing
a 10,000-entry folder (server time), renaming and moving a big folder. Results
against ARCHITECTURE.md's targets in a decision; fix what misses where the
fix is clear, otherwise record it.

### 12.1b Batch commits (done, D-052)
Commit many uploaded files as one change and one transaction (a batch
commit route, used by the upload worker for files that finish together),
so small files aren't limited by one serial commit each (D-051). Measure
again.

### 12.2 Security review (done, D-053)
Go through authentication, sessions and CSRF, authorization of every route
and server function (admin, shares, links, encrypted libraries), path and
name handling, upload limits and quotas, response headers (CSP, frame,
content types of served files), rate limits, logging of secrets. Fix
findings with tests; `cargo audit` for known advisories. Record in a
decision.

### 12.3 Release build (done, D-054)
Release profile (LTO, one codegen unit, stripped); a static binary if
the owner wants one (musl, with a fast allocator); `larder --version`;
check that the binary alone serves the site.

### 12.4 Install and operations docs (done, D-055)
`docs/INSTALL.md`: requirements, configuration (`larder.example.toml`),
first admin, reverse proxy, a systemd unit in `dist/`; upgrades (migrations
run at start); `docs/BACKUP.md`: Postgres dump plus chunk directory, in
which order, and a restore tried end to end.

## Phase 13: UX improvements
From a headless-browser tour of every page and Seafile's most common
forum and issue-tracker requests (owner's order, 2026-12-21).

### 13.1 Phone layout (done, D-056)
Below tablet width: the side nav becomes a drawer behind a menu button,
toolbars wrap or collapse into a menu, tables drop secondary columns, row
actions reachable without hover (a menu button per row), titles don't wrap
a word per line, dialogs fit the screen. e2e at phone size.

### 13.2 Polish batch (done, D-057)
A Larder 404 page; the folder table's icon column at its intended width;
file-type icons; delete says the trash keeps it 30 days (danger-styled
button); one title on encrypted libraries; a drop hint in empty folders;
folders first in snapshots and a plain breadcrumb; the library's name in
the move/copy tree; on-palette links and icons; trash: empty trash,
restore several, "library root" for `/`.

### 13.3 Search (done, D-058)
A name filter in the current folder, then a search across every library
the user can open (names only; sealed names in encrypted libraries are
searched in the browser when unlocked, otherwise left out).

### 13.4 Quota warnings and sizes (done, D-059)
A warning when a user's space is nearly or fully used (user menu and upload
panel), clear errors when an upload fails for space; library sizes in the
libraries list; folder sizes and item counts in the details panel.

### 13.5 Links (done, D-060)
Links that allow both download and upload; editing a link's expiry and
password after it is made; copy the link with its password.

### 13.6 History, icons and the file page (done, D-061, D-062)
History grouped by day with real dates, a jump to a date, a filter by
name, and the files of a batch change listed; the file page gets share,
rename, delete and star; image zoom and full screen; CSV as a table.

### 13.7 Two-factor sign-in (done, D-063)
TOTP with recovery codes; later security keys (WebAuthn).

## Phase 14: Online editing (queued)
Requested by the owner (2026-12-29): a document editor in the style of
Google Docs, built in Rust. Basic formatting is a must; full Google Docs
parity is not. Documents are OpenDocument (ISO 26300) files.

The owner's decisions (2026-12-29):
- **Built in Rust, not taken from elsewhere.** Larder's own editor, as
  static as possible: the document is rendered on the server, WASM
  handles editing, and JavaScript is used only where nothing else can do
  the job (each such use recorded in the step's decision).
- **Format.** OpenDocument, implemented fully (the owner's words):
  documents are `.odt` files, readable and writable by LibreOffice and
  Word.
- **Office files.** A native preview of Word, Excel and PowerPoint files,
  and "Open in editor" to convert a `.docx` into an OpenDocument copy. No
  outside document server.
- **Dependencies approved.** The `zip` crate's deflate feature (its
  compression crate is already in Cargo.lock) and an XML reader and
  writer (quick-xml). Each is added to standards.toml with that yes.

What "fully" covers, and the order: ISO 26300 defines text documents
(`.odt`), spreadsheets (`.ods`), presentations (`.odp`), drawings, charts
and formulas, in a schema of several hundred elements. Phase 14 does text
documents. Its rule is that **nothing is lost**: whatever the editor
cannot edit yet is kept, shown read-only, and written back unchanged.
Spreadsheets and presentations are each a phase of their own, planned
when the owner asks for them.

Facts this rests on:
- A commit (`larder_service::commit_file`) makes a new version, but it
  doesn't check whether the file changed since the editor opened it. A
  save must carry the version it started from, and be refused if another
  version landed meanwhile.
- Encrypted libraries are handled entirely in the browser. Their editor
  reads and seals in WASM, through the sealed upload path (D-041).
- A contenteditable element whose `beforeinput` events are handled in
  Rust (web-sys) lets WASM own every change to the document, with no
  JavaScript. This is still to be confirmed in a spike, together with
  IME input (composition events) and paste.

### 14.1 OpenDocument package and model (larder-odf, no I/O; server and WASM; done: D-072, D-073, D-074)
- Read and write the package: `mimetype`, `META-INF/manifest.xml`,
  `content.xml`, `styles.xml`, `meta.xml`, `settings.xml` and embedded
  pictures.
- A document model for text documents:
  - paragraphs and headings;
  - character formatting: bold, italic, underline, strikethrough, font,
    size, colour, highlight, superscript and subscript;
  - paragraph formatting: alignment, indents, spacing;
  - bulleted and numbered lists, nested;
  - links, tables, pictures, page breaks;
  - named styles (Heading 1 to 6, Title, Quote and the like);
  - headers and footers;
  - and every other element and attribute, kept as is, so a round trip
    loses nothing.
- Tests:
  - round trips of hand-made documents, and of documents written by
    other programs (checked in as test files, made by us);
  - malformed and hostile packages: zip bombs, deep nesting, huge
    attributes.

### 14.2 The editor (done: version-checked saves D-075, the page D-076, editing D-077 and D-078, new documents D-079, tables D-080, pictures D-081 and D-082, formatted paste D-083, Markdown and web-page downloads D-084, Word downloads D-085, encrypted libraries D-086; done)
- A file page for `.odt` files, in the browser:
  - **Toolbar:** undo and redo; paragraph style; font and size; bold,
    italic, underline and strikethrough; text colour and highlight;
    alignment; bulleted and numbered lists, with indent and outdent;
    links; tables (insert, add or remove rows and columns); pictures;
    clear formatting.
  - **Keyboard:** the usual shortcuts.
  - **Paste:** HTML from other programs, cleaned into the model.
  - Content it cannot edit yet shows as a read-only block.
- Static first: the server renders the document as HTML, so it shows at
  once and can be read without WASM; WASM then takes over editing.
- One continuous page at the document's page width and margins, page
  breaks shown as a line (the owner's choice, 2026-12-30). New documents
  are A4.
- Saving:
  - autosave a few seconds after typing stops, as a new version, with
    the conflict check above;
  - on a conflict, the user keeps a copy or reloads;
  - a warning before leaving with unsaved changes.
- New Document in a folder makes an empty `.odt`.
- Download as `.odt`, or as `.docx`, `.html` or `.md`. These exports carry
  what the model knows, and say so.
- Works in encrypted libraries.
- Real-time editing by several people at once is not part of this phase
  (see below).
- Tests: the model (unit), the conflict check (service and database), and
  e2e covering typing, every toolbar action, paste, a save that reopens
  identically, a conflict, and an encrypted document.

### 14.3 Plain text and Markdown editing (done, D-087)
A plain editor (a text area) for text, Markdown, CSV and code files up to
1 MiB, with the same versioning and conflict check, and a Markdown preview
beside it.

### 14.4 Office preview and import (done: Word files D-088, spreadsheets D-089, presentations D-090)
- Previews in the browser, rendered on the server:
  - `.docx` as a document;
  - `.xlsx` as tables, one per sheet;
  - `.pptx` as slides, with text and pictures;
  - the same for `.odt`, `.ods` and `.odp`.
- "Open in editor" on a `.docx` makes an `.odt` copy beside it, with
  basic formatting kept. The original is not touched.
- All of these read hostile input, with the same limits as 14.1.
- Follow-up: the preview and editor count a list that goes on
  counting (`text:continue-numbering`) from 1 again; LibreOffice and
  Word files count on (D-088).
- Follow-up: pictures in documents and slides on a shared link load
  from the signed-in picture endpoint (D-081), so a visitor who isn't
  signed in sees them broken. Serve them through the link, or show the
  placeholder there (D-090).

### Not in this phase
- Real-time editing by several people at once: Phase 17.
- Spreadsheet editing: Phase 16. Presentation editing is not planned (the
  owner, 2026-12-29); `.odp` and `.pptx` files are previewed only.
- Comments and suggestions in documents.

## Phase 15: Full-text search (under way)
Requested by the owner (2026-12-29). The search page (D-058) finds names;
this step adds the words inside files.

The owner's decisions (2026-12-29):
- **Language.** One per server, set by an administrator. The choices are
  PostgreSQL's language configurations, plus "any language" (`simple`,
  exact words). Changing it reindexes everything.
- **Office text.** Yes. It uses the zip and XML dependencies approved for
  Phase 14, and OpenDocument text comes from larder-odf.
- **Size.** The first 1 MiB of text per file is indexed.
- **PDF text.** Pure-Rust extractors exist: pdf-extract (on lopdf),
  pdf_oxide and pdfsink-rs. Before choosing one, check its licence,
  maintenance, dependency count and behaviour on hostile files. The owner
  then approves that one crate.

Facts this rests on:
- PostgreSQL's own full-text search needs no new service: `tsvector`, GIN
  indexes, and `ts_headline` for snippets. `pg_trgm` is already used for
  names.
- Contents are stored by hash, so a file copied many times is indexed
  once.
- The server cannot read encrypted libraries, so their contents are never
  indexed. The search page says so.

### 15.1 Index and plain text (done, D-091)
- A table of extracted text per content hash, with a `tsvector` column
  and a GIN index. Only current files are covered: old versions and the
  trash are not searched.
- A background queue indexes new content after each commit. Content that
  no current file uses is removed by the hourly maintenance (D-027).
- Existing files are indexed after the upgrade, a batch at a time,
  without blocking the server.
- Types: text, Markdown, CSV, HTML (tags dropped), JSON and code.
  Extraction runs with limits on time and size.
- The search page gets content matches with highlighted snippets, beside
  name matches. They use the same access check and folder-share scope as
  name search.
- Benchmark: time to index, and a query over 100,000 indexed files in
  under 100 ms. Record the figures in the step's decision.
- Tests:
  - indexing;
  - permissions: another user's files never match;
  - removal after deletion;
  - e2e for a content search.

### 15.2 Office and OpenDocument text (done, D-092)
Text from `.odt`, `.ods`, `.odp`, `.docx`, `.xlsx` and `.pptx`, with limits
on how much is unpacked, so a small zip that expands to gigabytes is
refused.

### 15.3 PDF text (done, D-094)
Text from PDFs. Each extraction runs on its own thread, with a time limit
and a memory cap. A PDF that fails is skipped and logged, not retried
forever.

### 15.4 Administration (done, D-093)
- Under Admin, Storage: the index's size, the files waiting to be indexed,
  and the ones that failed.
- The language setting.
- A button to rebuild the index.
- A setting to turn content search off.

## Phase 16: Spreadsheets (queued)
Asked for by the owner (2026-12-29). This is a spreadsheet editor in the
same style as the document editor: built in Rust, rendered on the server,
WASM for editing. It saves OpenDocument spreadsheets (`.ods`), under
Phase 14's rule that nothing is lost.

### 16.1 Spreadsheet model (in larder-odf; 16.1a cells and sheets done, D-095; 16.1b formatting done, D-096; 16.1c number formats done, D-097)
- Sheets, with rows and columns, including repeated runs of them, as ODF
  stores them.
- Cells:
  - value types: number, text, boolean, date, time, percentage and
    currency;
  - formulas;
  - merged ranges.
- Formatting:
  - cell styles: font, colours, borders, alignment and wrap;
  - number formats (16.1c: data styles read, values formatted as they
    say, new ones written);
  - column widths and row heights;
  - frozen panes.
- Everything else is kept as written.
- Tests:
  - round trips;
  - hostile files: billions of repeated rows, deep nesting.

### 16.2 Formulas (done, D-098)
- A formula engine in Rust for OpenFormula (ISO 26300's formula language):
  - references, ranges and references to other sheets;
  - arithmetic, comparison and text operators;
  - the common functions: SUM, AVERAGE, MIN, MAX, COUNT and COUNTA, IF,
    AND, OR, NOT, ROUND, ABS, CONCATENATE, LEFT, RIGHT, MID, LEN, UPPER,
    LOWER, TRIM, VLOOKUP, HLOOKUP, INDEX, MATCH, SUMIF, COUNTIF, TODAY,
    NOW, DATE, YEAR, MONTH and DAY, with more as needed;
  - error values;
  - recalculation in dependency order, with cycle detection.
- A function it doesn't know keeps the result last saved in the file.
- Tests: known answers for each function.

### 16.3 The editor (done)
Done: 16.3a (D-099), the grid drawn a window at a time in the
browser (the server's preview shows first), selection, typing and the
formula bar, autosave and the conflict check; 16.3b (D-100), ranges,
fill, copy and paste, undo; 16.3c (D-102), rows and columns inserted
and deleted, sheets added, renamed, moved and deleted, sorting; 16.3d (D-103), the
formatting toolbar; 16.3e (D-104), New Spreadsheet; 16.3f (D-105),
downloads as `.xlsx` and `.csv`; 16.3g (D-106), "Open in editor" on an
`.xlsx` making an `.ods` copy; 16.3h (D-107), spreadsheets in encrypted
libraries, edited, read and converted in the browser. Phase 16 is done.
- A grid that draws only the rows and columns on screen, so large sheets
  stay quick, and rendered on the server at first.
- Cell selection and ranges, typing, and a formula bar.
- Fill down and right, copy and paste (to and from other programs as tab
  separated text and HTML), and undo.
- Inserting and deleting rows and columns, with formulas adjusted.
- Adding, renaming, reordering and deleting sheets.
- Sorting a range.
- Formatting from a toolbar.
- Saving as in Phase 14: autosave, the conflict check, and encrypted
  libraries.
- New Spreadsheet in a folder.
- Download as `.ods`, `.xlsx` or `.csv`.
- "Open in editor" on an `.xlsx` makes an `.ods` copy.
- Tests: the model and formulas (unit), and e2e for editing, formulas, a
  save that reopens identically, and an encrypted sheet.

## Phase 17: Real-time editing together (under way)
Asked for by the owner (2026-12-29). Several people edit the same
document or spreadsheet at once and see each other's changes and cursors
as they type.

Facts and choices to settle when it starts:
- **Merge scheme.** Operational transformation, with the server ordering
  every change, or a CRDT. The server already orders changes for each
  file, so server-ordered transformation is the likely choice. Its
  decision records why.
- **Live connection.** Options:
  - WebSockets: axum's `ws` feature, which pulls in tokio-tungstenite, a
    new dependency, so it needs the owner's yes;
  - Server-Sent Events for changes going out, and plain POST requests
    for changes coming in, which needs no new dependency.
- **Encrypted libraries.** Changes would have to be encrypted in the
  browser and relayed by the server unread. This may come later, or not
  at all; to be decided.

Settled (2027-01-01): WebSockets (the owner's yes; axum's `ws` feature,
already compiled in through leptos_axum, so no new crate); encrypted
libraries not now (they keep single-editor saves; a gap to revisit). The
merge scheme is server-authoritative: a change is a list of operations
carrying formats by value, made at a server revision; the server maps
its places through the changes since, runs it on its own copy and sends
it to everyone in order; each browser keeps the confirmed copy and runs
its unconfirmed changes again on top. Every copy runs the same Rust, so
all end identical (D-108).

Steps:
- 17.1a (D-108, done): spreadsheet operations: what each does, its
  inverse for undo, and how its places move through others; serialised;
  a randomised convergence test.
- 17.1b (D-109, done): text document operations, the same; places
  move by what changed in the text, and undo puts back by value.
- 17.1c (D-110, done): live sessions on the server over a WebSocket:
  access, order, catching up, saving as versions, limits.
- 17.2a: the spreadsheet editor live: others' changes, cursors, who is
  editing, undo of one's own changes.
- 17.2b: the document editor live.
- 17.3: limits, and e2e with two browsers.

### 17.1 Sessions and changes
- A live editing session per open file.
- Each change is checked against the user's access and ordered by the
  server.
- The document is saved as a version at intervals and when the last
  person leaves, keeping the history readable.
- Reconnecting after a dropped connection catches up on what was missed.

### 17.2 In the editors
- Changes from others appear as they are typed, in the document editor
  and the spreadsheet editor.
- Coloured cursors and selections, with names.
- A list of who is editing.
- Undo covers only your own changes.

### 17.3 Limits and tests
- A cap on people per document, on change size and on change rate.
- Tests: the merge scheme with randomised concurrent edits that must end
  identical; and e2e with two browsers editing one document and one
  sheet.
