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
- Retention: the trash keeps 30 days, history a year (the previous version
  always), or everything per library; an hourly job prunes, then deletes
  unused file versions, chunks and chunk files (D-027).

Decisions: docs/DECISIONS.md D-001 to D-027.

## Next
Step 6.5, the rest (PLAN.md "6.5"), committed to `main`: the library history
setting in the UI (1 year or unlimited, `set_history_days`) with the space
the library and its history take (`chunks.stored_size`, falling back to
`size`), and the trash and history notes following the setting. Deletes
stay synchronous: 100,101 entries take under a second (D-021). Then phase 7
(encrypted libraries).
