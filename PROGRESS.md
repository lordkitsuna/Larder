# Progress

## State
Phases 1-5 and steps 6.1-6.4 are done. One `larder` binary server-renders the Seafile-style UI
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

Decisions: docs/DECISIONS.md D-001 to D-026.

## Next
Step 6.5, retention, jobs and GC (PLAN.md "6.5"), committed to `main`: a
background job runner in the server; trash purge after 30 days; history
pruning by the D-022 rules (one year, the previous version always kept,
unlimited per library); the GC sweep of unreferenced versions and chunks
(D-005; copies share versions, D-020); background deletes of very large
folders (D-021); library history settings and the space history takes
(stored chunk sizes, D-026).
