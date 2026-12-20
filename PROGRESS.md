# Progress

## State
Phases 1-3 and step 4.1 are done. One `larder` binary server-renders the
Seafile-style UI with its embedded WASM bundle, connects to PostgreSQL 19 and
migrates at startup, and opens the chunk store in `data_dir`. Accounts and
sessions (D-014), libraries and folders with a browsing UI (D-015, D-016). Files
can be uploaded through `/api/v1`: chunk negotiation, verified chunk PUTs and
commits, or one streamed body chunked on the server. Chunks are made durable with
group commit, and listings show file sizes (D-017). There is no upload UI and no
download yet. Decisions: docs/DECISIONS.md D-001 to D-017.

## Next
Step 4.2, the browser uploader (PLAN.md "4.2"), committed to `main`.
- Upload button and drag and drop on the library view; folders too (keep the
  relative paths and create missing folders).
- Chunk and hash in WASM inside a Web Worker (`larder-chunk` already builds for
  wasm32), reading the `File` in slices. Then ask `/chunks/needed`, PUT the
  needed chunks with a few in parallel, and commit.
- Resume: a failed or interrupted file restarts by asking again; chunks already
  uploaded are skipped.
- Progress dialog (Seafile's uploader as reference): per-file progress, overall
  progress, cancel, errors with retry.
- Measure browser-side chunk+hash speed in Chromium (target: not the
  bottleneck below ~200 MB/s) and decide whether the worker needs more than one
  thread.
- Tests: e2e upload of a small file and a multi-chunk file (generated in the
  page with `DataTransfer`), checking the listing and the stored size, and a
  dedup re-upload that sends no chunks.
