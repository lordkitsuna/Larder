# Progress

## State
Phases 1-13 are done. One `larder` binary server-renders the Seafile-style UI
with its embedded WASM bundle, connects to PostgreSQL 19 and migrates at
startup, and opens the chunk store in `data_dir`. What works:
- Accounts and sessions (D-014).
- Libraries and folders with a browsing UI (D-015, D-016).
- Uploads: the `/api/v1` chunk API with group commit (D-017), and a browser
  uploader with a WASM Web Worker, drag and drop, folder upload and a
  progress panel (D-018).
- Downloads: file downloads stream with Range and ETag support, and folders
  download as streamed zips (D-019).
- Rename, move and copy, with conflict names and a folder-tree picker
  (D-020).
- Multi-select with batch download, move, copy and delete, each one change,
  and New File (D-021).
- A Trash page per library that restores deleted entries (D-023).
- File history: download or restore any earlier version of a file (D-024).
- Library history: browse the library as it was after any change, download
  from it, restore an entry or the whole library (D-025).
- Chunks are stored zstd-compressed when that saves space (D-026).
- Retention: the trash keeps 30 days, history a year (the previous version
  always), or everything per library, chosen in History settings with the
  space history takes; an hourly job prunes, then deletes unused file
  versions, chunks and chunk files (D-027).
- A file page with previews of images, text, Markdown, audio and video,
  served inline only for safe types and sandboxed (D-028); PDFs in the
  browser's own viewer (D-029).
- Image thumbnails, made on demand, cached by content and swept when
  unused, in the folder table, the details panel and a grid view
  remembered in a cookie (D-030).
- Libraries can be shared with users, read-only or read-write; one access
  check guards every operation; "Shared with me" (D-031).
- Groups with owners, admins and members; libraries shared with groups
  (D-032).
- Folders shared with users or groups, reached only inside the folder
  (D-033).
- Libraries shared with everyone; Share Admin lists and changes every
  share made (D-034).
- Download links to files and folders, with optional password and
  expiry, opened by anyone at `/d/<token>` (D-035, D-036); upload links
  to folders at `/u/<token>` that never replace files (D-037); Share
  Admin lists, copies and deletes them (D-038).
- Wrong passwords for logins and links are limited per account or link
  and per address (D-038).
- Encrypted libraries can be made, locked and unlocked in the browser
  (for the tab, or remembered until logout), and their password changed
  (D-039); their folders are made, renamed and deleted with names
  encrypted in the browser (D-040), files uploaded sealed in the
  browser (D-041), and files downloaded and previewed, decrypted in the
  browser (D-042), folders as zips built there (D-043); shared with users and groups, folder
  shares included (D-044); entries moved and copied with a decrypted folder
  picker (D-045); trash, history and snapshots with opened names (D-046),
  downloads from snapshots (D-069).
- Phase 13 UX work: phone layout, polish, search, space warnings and
  sizes, upload-and-download links, history by day, a fuller file page
  (D-056 to D-062).
- Two-factor sign-in with an authenticator app (TOTP) and recovery codes,
  turned off by an administrator for someone locked out (D-063); security
  keys as the second step too (D-071).
- Pages run only Larder's own scripts (a nonce-based CSP, D-070).
- Phase 14 under way: `larder-odf`'s text model is done: packages and
  lossless XML (D-072), paragraph runs and styles (D-073), blocks, new
  styles and new documents (D-074).

Decisions: docs/DECISIONS.md D-001 to D-112.

## Next
PLAN.md is finished. A correctness audit followed (D-064), then the
owner's answers to its open questions: sealed chunks (D-065), limits on
current-password checks (D-066), search in folder shares (D-067) and a
deleted owner's groups (D-068). The owner then chose the three items
left for later (2026-12-27): downloads from encrypted snapshots (done,
D-069), a nonce-based `script-src` in the CSP (done, D-070), and
security keys (WebAuthn, done, D-071). After that the folder view keeps
its filter's focus as uploads land (no decision). The owner then planned
Phases 14 to 17 (2026-12-29): a Rust-built document editor saving
OpenDocument files, with Office previews and import (14); full-text
search (15); spreadsheets (16); real-time editing together (17). Their
decisions are in each PLAN.md section. The text model (14.1) is done:
packages and XML (D-072), paragraph runs and styles (D-073), blocks, new
styles and new documents (D-074). 14.2 is under way: saves over the
version opened (D-075), documents shown as a page (D-076) and the
editing in the browser (D-077, D-078), new documents (D-079),
tables (D-080), pictures (D-081, D-082), formatted paste (D-083) and
downloads as Markdown, web pages (D-084) and Word files (D-085), and
documents in encrypted libraries (D-086) are done: 14.2 is complete.
14.3, plain text and Markdown editing (D-087), is done. 14.4 is done:
Word files show and open in the editor (D-088), spreadsheets show as
tables (D-089) and presentations as slides (D-090). Phase 15 is done:
text files (D-091), office files (D-092) and PDFs (D-094) are
searchable by their contents, and administrators see and run the index
(D-093). Phase 16, spreadsheets, is under way: the sheet model's cells,
merges and sheets are done (16.1a, D-095), and its formatting: cell
styles, widths, heights, frozen panes (16.1b, D-096), and number
formats (16.1c, D-097): the sheet model of 16.1 is done. Formulas
are worked out and recalculated in dependency order (16.2, D-098).
The spreadsheet editor has begun: `.ods` files open for writers in a
grid with a formula bar, autosave and the conflict check (16.3a,
D-099), and ranges are selected, copied and pasted (to and from other
programs), filled and undone (16.3b, D-100); rows and columns are
inserted and deleted, sheets added, renamed, moved and deleted, and
ranges sorted, references following (16.3c, D-102), and cells are
formatted from a toolbar (16.3d, D-103); "+ New Spreadsheet" makes
one in a folder (16.3e, D-104); spreadsheets download as Excel
workbooks and sheets as CSV (16.3f, D-105); "Open in editor" on an
Excel workbook makes an `.ods` copy (16.3g, D-106); spreadsheets of
encrypted libraries are edited, read and converted in the browser
(16.3h, D-107). Phase 16 is done. Phase 17, real-time editing
together, has begun (the owner chose WebSockets, and no live editing in
encrypted libraries for now): spreadsheet operations, their undo and the
server-authoritative merge are done (17.1a, D-108), and so are text
document operations (17.1b, D-109), and live sessions on the server over
a WebSocket (17.1c, D-110). The spreadsheet editor is live (17.2a,
D-111): its changes are `SheetOp`s through a `SheetReplica`, others'
changes show as they are typed, each one's selection is drawn in
their colour with an "Also here:" list, undo takes back one's own
changes only, and a deleted sheet can be undone. The document editor is
live too (17.2b, D-112): its changes are `TextOp`s through a
`TextReplica`, others' changes show as they are typed, each one's
selection is drawn on the paragraphs it covers in their colour with an
"Also here:" list, undo takes back one's own changes only, pictures
travel with their change and show from their own bytes until the
session saves, and encrypted libraries still edit alone. A correctness
audit of Phase 17 followed: the server session, both replicas and both
editors' live wiring were reviewed, a refused undo or redo now keeps its
step instead of losing it, and the two live e2e tests wait for the
second tab to save before closing it (no decisions). Next, the limits
and the two-browser e2e (17.3).
