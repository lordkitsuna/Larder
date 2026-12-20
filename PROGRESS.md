# Progress

## State
Steps 1.1 and 1.2 are done: one `larder` binary server-renders a Seafile-style page
shell with its embedded WASM bundle, connects to PostgreSQL 19, applies embedded
migrations (none yet) and answers `/healthz`. Tests: regular, database
(`#[sqlx::test]` on the podman dev database) and headless-Chromium e2e; commands in
AGENTS.md. Decisions and gotchas are in docs/DECISIONS.md (D-001 to D-012).

## Next
Step 1.3, chunk store and benchmarks (PLAN.md "1.3"), committed to `main`.
`larder-chunk`: streaming FastCDC (start at min 1 MiB / avg 4 MiB / max 16 MiB,
D-004) plus BLAKE3 chunk ids, over byte slices (must build for
`wasm32-unknown-unknown`) and over `AsyncRead` on the server. `larder-store`: chunk
files at `<data_dir>/chunks/<2 hex>/<2 hex>/<64 hex>`, written to a temp file in
the same filesystem, fsynced, renamed, directory fsynced (D-005); read, range read,
exists, and listing for the GC sweep. Criterion benchmarks: chunk+hash throughput,
store write/read of one 4 GiB file and of 10,000 16 KiB files, and the dedup ratio
after an edit in the middle of a large file. Pick final chunk sizes from the results
and record them in D-004 and the ARCHITECTURE.md performance targets. Benchmarks
need fast scratch space: use `scratch/` (git-ignored), not /tmp.
