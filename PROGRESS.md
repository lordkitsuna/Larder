# Progress

## State
Phase 1 (foundations) is done. One `larder` binary server-renders a Seafile-style
page shell with its embedded WASM bundle, connects to PostgreSQL 19 and migrates at
startup, and answers `/healthz`. `larder-chunk` (FastCDC + BLAKE3, also builds for
WASM) and `larder-store` (batched durable chunk writes) exist with benchmarks
(D-013) but are not wired into the server yet. Decisions: docs/DECISIONS.md
D-001 to D-013.

## Next
Step 2.1, users and sessions (PLAN.md "2.1"), committed to `main`. First
migration `0001_users.sql`: `users` (id, username unique case-insensitively, display
name, Argon2id password hash, is_admin, created_at) and `sessions` (BLAKE3 hash of
a random 32-byte token, user id, created/last-seen/expires). `larder admin
create-user` CLI (password read from stdin/prompt, never from argv). Login and logout
pages in the app shell; the session token goes in an HttpOnly, Secure-when-HTTPS,
SameSite=Lax cookie and only its hash is stored. An axum extractor and a server-fn
helper give the current user; unauthenticated page requests redirect to `/login`.
State-changing requests check `Origin` (CSRF). Tests: database tests for
create/verify/expire, e2e test for login → home → logout in headless Chromium.
Decide password hashing parameters (Argon2id, OWASP minimums) and session lifetime,
and record them in DECISIONS.md.
