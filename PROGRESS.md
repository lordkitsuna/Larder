# Progress

## State
Phases 1-3 and steps 4.1-4.2 are done. One `larder` binary server-renders the
Seafile-style UI with its embedded WASM bundle, connects to PostgreSQL 19 and
migrates at startup, and opens the chunk store in `data_dir`. Accounts and
sessions (D-014), libraries and folders with a browsing UI (D-015, D-016).
Uploads: the `/api/v1` chunk API with group commit (D-017), and a browser
uploader. It offers Upload Files, Upload Folder and drag and drop, and chunks
and hashes in a Web Worker with WASM. It sends only the chunks the server
lacks and shows a progress panel with cancel and retry (D-018). There is no
download yet. Decisions: docs/DECISIONS.md D-001 to D-018.

## Next
Step 4.3, download (PLAN.md "4.3"), committed to `main`.
- `GET` of a file streams its chunks in order from the store (no buffering of
  the whole file). Range requests read only the chunks that overlap, using the
  `(file_version_id, chunk_offset)` key. Correct Content-Length, ETag (the
  content hash), Last-Modified, Content-Disposition with RFC 5987 names, and
  If-None-Match / If-Range.
- A folder or several selected entries download as a zip that is streamed
  while it is built (no temp file, stored without compression or deflated by
  type; zip64 for big entries). Pick a maintained crate or write the small
  writer; decide in D-019.
- UI: click a file name to download; a Download action in the row and in the
  details panel; a folder Download action that gives the zip.
- Tests: Range edge cases (suffix ranges, ranges past the end, multiple
  ranges, which may answer 200 with the whole file), a large file streamed with
  bounded memory, a zip that `unzip -t` accepts (or the zip crate reads back in
  the test), and an e2e download.
- Measure: a 1 GiB download through the release server against a plain file
  read.
