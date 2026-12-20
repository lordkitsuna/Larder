# Progress

## State
Phase 2 (accounts) is done. One `larder` binary server-renders the Seafile-style
shell with its embedded WASM bundle, connects to PostgreSQL 19 and migrates at
startup. Accounts are made with `larder admin create-user`; signed-out visitors
are sent to `/login`; login sets an HttpOnly session cookie (only its BLAKE3 hash
is stored); the top bar's user menu (a `<details>` dropdown) leads to Settings,
where the password can be changed (the user's other sessions end), and to Log
out. State-changing requests must come from Larder's own origin (D-014).
`larder-chunk` and `larder-store` exist with benchmarks (D-013) but are not wired
into the server yet. Decisions: docs/DECISIONS.md D-001 to D-014.

## Next
Step 3.1, library schema and core operations (PLAN.md "3.1"), committed to
`main`. Migration for libraries, library_changes, nodes, entries, entry_history,
file_versions, file_version_chunks and chunks per D-003 and docs/ARCHITECTURE.md;
re-read both first and reconcile any differences in D-003. Service functions to
create, rename and delete libraries (owner only for now), and the tree operations
that 3.2 and phase 5 build on: list a folder, mkdir, and folder delete that moves
the whole subtree to `entry_history` in one statement. Measure that delete on a
1,000,000-entry subtree in the dev database (generate rows with SQL, not through
the service) and record the time; batch inside the transaction if it is too slow.
DB tests for each operation. No UI in this step.
