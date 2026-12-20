# Progress

## State
Phases 1-5 and step 6.1 are done. One `larder` binary server-renders the Seafile-style UI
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

Decisions: docs/DECISIONS.md D-001 to D-023.

## Next
Step 6.2, file history (PLAN.md "6.2"), committed to `main`: a file's
versions from `entry_history` rows with a different `file_version_id`, with
time, author and size; download any of them; restore one as a new current
version (one change). Retention rules: D-022.
