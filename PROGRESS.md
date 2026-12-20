# Progress

## State
Phase 1 (foundations) and step 2.1 (users and sessions) are done. One `larder`
binary server-renders the Seafile-style shell with its embedded WASM bundle,
connects to PostgreSQL 19 and migrates at startup, and answers `/healthz`.
Accounts are made with `larder admin create-user`; signed-out visitors are sent to
`/login`; login sets an HttpOnly session cookie (only its BLAKE3 hash is stored);
the top bar shows the user's name and a Log out button; state-changing requests
must come from Larder's own origin (D-014). `larder-chunk` and `larder-store`
exist with benchmarks (D-013) but are not wired into the server yet. Decisions:
docs/DECISIONS.md D-001 to D-014.

## Next
Step 2.2, app shell (PLAN.md "2.2"), committed to `main`. Fill in the frame per
docs/inventory/seafile-features.md: side nav sections (Files: My Libraries,
Shared with me; Tools later), a details panel slot on the right, the user menu as
a dropdown (name, Settings, Log out), a Settings page with password change
(current password required; other sessions of the user are ended). Add a
`change_password` service function with DB tests, a server function, and extend
the e2e test to change the password and log in with the new one. Keep pages
hydrating without console errors.
