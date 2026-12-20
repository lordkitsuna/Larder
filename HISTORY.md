# History

One "as built" entry per finished step. Search it; don't read it in full.

## 0.1 Planning docs (2026-12-19)
Wrote AGENTS.md, CLAUDE.md, STYLE.md (owner-provided), PLAN.md, PROGRESS.md,
docs/ARCHITECTURE.md, docs/DECISIONS.md and docs/inventory/seafile-features.md.
Chose GPL-3.0-only, Leptos SSR on Axum, Postgres 19, the live tree and its history
as two Postgres tables (folder delete moves the subtree to history), encrypted names
with a keyed-hash lookup column, content as large FastCDC/BLAKE3 chunks on disk,
and end-to-end encrypted libraries in WASM. Read seafile-server, seafile and seahub (shallow clones in the git-ignored
`scratch/ref/`) to find Seafile's bottlenecks (D-002). Nothing installed. Done in a
local session acting under the cloud-session primer.
