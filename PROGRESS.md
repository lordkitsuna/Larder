# Progress

## State
Phases 1-5 are done. One `larder` binary server-renders the Seafile-style UI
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

Decisions: docs/DECISIONS.md D-001 to D-021.

## Next
Phase 6, history (PLAN.md "Phase 6"), committed to `main`. Split it into
steps first and write them into PLAN.md: the trash with restore, file
history (download and restore old versions), library snapshots and restore,
retention settings, and the background job runner with the GC sweep (D-005).
GC must count every entry and history row that references a version, since
copies share versions (D-020). The job runner also takes deletes of very
large folders (D-021).
