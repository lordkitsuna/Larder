# Progress

## State
Phases 1-6, steps 7.1-7.2 and 7.3a are done. One `larder` binary server-renders the Seafile-style UI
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
  unused, in the folder table and the details panel (D-030).

Decisions: docs/DECISIONS.md D-001 to D-030.

## Next
Step 7.3b, the grid view (PLAN.md "7.3"), committed to `main`: a toolbar
toggle between the table and a grid of 256 px thumbnails (file and folder
icons for the rest), remembered in a cookie so the server renders the same
view the browser hydrates.
