# Progress

## State
Phases 1-4 are done. One `larder` binary server-renders the Seafile-style UI
with its embedded WASM bundle, connects to PostgreSQL 19 and migrates at
startup, and opens the chunk store in `data_dir`. What works:
- Accounts and sessions (D-014).
- Libraries and folders with a browsing UI (D-015, D-016).
- Uploads: the `/api/v1` chunk API with group commit (D-017), and a browser
  uploader with a WASM Web Worker, drag and drop, folder upload and a
  progress panel (D-018).
- Downloads: file downloads stream with Range and ETag support, and folders
  download as streamed zips (D-019).

Decisions: docs/DECISIONS.md D-001 to D-019.

## Next
Step 5.1, rename, move and copy (PLAN.md "5.1"), committed to `main`.
- DB:
  - `rename_entry`: one row update, plus history of the old row.
  - `move_entry`: change parent and name. Refuse to move a folder into itself
    or below itself (check the target's ancestors with a recursive query).
  - `copy_entry`: copy a folder with one recursive statement that gives every
    copied entry a new node id from `node_ids` and maps parents. Copied files
    share the file versions (no chunk work). The target library may be a
    different one later (phase 8); keep the copy within one library for now.
  - Each is one change in `library_changes`. Time the copy of a 10,000-entry
    folder and record it.
- Conflicts: on a name clash, moving and copying pick "name (1).ext",
  "name (2).ext" and so on (Seafile's rule; the extension stays last;
  folders get no extension split). Renaming onto an existing name is an
  error.
- Server functions plus UI:
  - Rename action in rows and in the details panel (inline edit or dialog).
  - Move and Copy dialogs with a lazily loaded folder tree of the library.
- Tests: DB tests (rename keeps the node id, history snapshots see the old
  name, moving into itself fails, a copy is independent of later changes to
  the original, conflict names), and an e2e test of rename, move and copy.
