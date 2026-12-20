# Progress

## State
Phases 1-2 and step 3.1 are done. One `larder` binary server-renders the
Seafile-style shell with its embedded WASM bundle, connects to PostgreSQL 19 and
migrates at startup. Accounts, sessions, login/logout, the user menu and password
change work (D-014). The library schema exists (migration 0002: libraries,
library_changes, entries, entry_history, the node_ids sequence) with service
functions to create, list, rename and delete libraries and to list, create and
delete folders; folder delete moves the subtree to history in one statement
(D-015). No library UI yet. `larder-chunk` and `larder-store` exist with
benchmarks (D-013) but are not wired in. Decisions: docs/DECISIONS.md D-001 to
D-015.

## Next
Step 3.2, browsing UI (PLAN.md "3.2"), committed to `main`. Server functions over
the 3.1 service functions. My Libraries page: table of the user's libraries
(name, modified), New Library dialog, rename and delete from a row menu, empty
state. Library view at `/library/<id>/<path>`: breadcrumbs, folder table (name,
modified; size once files exist), folders first then by name, sortable by name
and modified, New Folder, delete with confirmation; list/grid toggle can wait for
thumbnails (phase 7) if the grid has nothing to show. Right-hand details panel for
the selected library or entry. Test: router/DB tests for the server functions,
e2e flow create library → folder → open → delete, screenshots checked, and a
listing of 10,000 entries timed against docs/ARCHITECTURE.md's target.
