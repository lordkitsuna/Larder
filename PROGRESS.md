# Progress

## State
Phases 1-4 and step 5.1 are done. One `larder` binary server-renders the Seafile-style UI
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

Decisions: docs/DECISIONS.md D-001 to D-020.

## Next
Step 5.2, multi-select and batch actions (PLAN.md "5.2"), committed to `main`.
- A checkbox column with select-all in the folder view. The details panel
  shows the selection's count and total size when more than one entry is
  selected.
- Toolbar actions for the selection:
  - Download, as one zip through `/zip?names=`.
  - Move and Copy, in the same dialog as for one entry.
  - Delete, with one confirmation.
  - Batch server functions that do all entries in one transaction and one
    change ("Moved 12 items"), so history and snapshots see one step.
- "New File": an empty file, committed with no chunks. Pick a name with the
  same conflict rule.
- Measure deleting a folder of 100,000 entries. If it takes over a second
  or two, move large deletes to a background job (D-015 follow-up) and show
  the folder as being deleted.
- Tests: DB tests for the batch operations (all or nothing, one change),
  and an e2e test that selects several entries, downloads them as a zip,
  moves them and deletes them.
