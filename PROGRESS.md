# Progress

## State
Phases 1-3 are done. One `larder` binary server-renders the Seafile-style UI with
its embedded WASM bundle, connects to PostgreSQL 19 and migrates at startup.
Accounts, sessions, the user menu and password change work (D-014). My Libraries
lists, creates, renames and deletes libraries. The library view
(`/library/<id>?p=<path>`, D-016) shows breadcrumbs, a sortable folders-first
table, New Folder, delete with confirmation, and a details panel. Folder delete
moves the subtree to history in one statement (D-015). There are no files yet:
`larder-chunk` and `larder-store` exist with benchmarks (D-013) but are not wired
in. Decisions: docs/DECISIONS.md D-001 to D-016.

## Next
Step 4.1, the chunked upload API and plain streaming upload (PLAN.md "4.1",
D-006), committed to `main`. Re-read D-004 to D-006, D-013 and D-015 first.
- Migration for `file_versions`, `file_version_chunks` (PK `(file_version_id,
  chunk_offset)`, an index on `chunk_id` for the existence check and GC) and
  `chunks`, plus the foreign key from `entries.file_version_id`. Record the
  final shape in D-017.
- Wire `ChunkStore` into the server: `data_dir/chunks`, opened at startup; a
  setting for `SyncMode` (open item in D-013).
- API (Axum routes, not server functions, since bodies are binary and
  streamed): ask which chunks of a list are needed (the same-library rule from
  D-006), PUT a chunk (verify its BLAKE3 id and size; batch commits), commit a
  file version as an ordered chunk list at a path (new file or new version),
  and a plain streaming upload that chunks on the server.
- Tests: DB tests for the commit transaction and the existence oracle; router
  tests for the PUT checks (wrong hash, too large); a 1 GiB streaming-upload
  measurement against the targets in docs/ARCHITECTURE.md.
