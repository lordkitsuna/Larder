# Progress

## State
Phases 1-5 and steps 6.1-6.2 are done. One `larder` binary server-renders the Seafile-style UI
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

Decisions: docs/DECISIONS.md D-001 to D-024.

## Next
Step 6.3, library snapshots (PLAN.md "6.3"), committed to `main`: a list of
the library's changes; browsing the library as it was after any change (rows
with `valid_from <= seq` that are live or ended after `seq`); downloading and
restoring entries from a snapshot; restoring the whole library to one, as
one new change. Retention rules: D-022.
