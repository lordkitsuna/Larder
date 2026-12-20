# Progress

## State
Step 1.1 is done: the Cargo workspace builds into one `larder` binary that
server-renders a Seafile-style page shell and serves its embedded, precompressed
WASM bundle; most crates are still empty stubs. Decisions and build gotchas are in
docs/DECISIONS.md (D-001 to D-011), the plan in PLAN.md, the Seafile reference in
docs/inventory/seafile-features.md. Licence is
GPL-3.0-only; the repo is `lordkitsuna/Larder`, and all work goes straight to `main`.

## Next
Step 1.2, database plumbing (PLAN.md "1.2"), committed to `main`. Add
`scripts/dev-db.sh up|down|psql` (podman, `docker.io/library/postgres:19`, port
55432, password from an untracked `.env`), sqlx with a pool in `larder-db`,
migrations embedded with `sqlx::migrate!` and run at startup, a `database_url`
config field (`LARDER_DATABASE_URL`, never logged), `/healthz` checking the
database, a `db-tests` feature with one `#[sqlx::test]` smoke test, and the `.sqlx/`
offline cache with `SQLX_OFFLINE=true` for normal builds. Owner still to confirm in
a browser that the step 1.1 counter button hydrates (click count increases).
