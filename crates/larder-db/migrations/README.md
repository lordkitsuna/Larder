# Migrations

Embedded into the binary with `sqlx::migrate!` and applied at startup.

- Name: `NNNN_description.sql` (`0001_users.sql`), numbered in order. sqlx
  ignores files that don't end in `.sql`, like this one.
- Never edit a migration after it has been committed: sqlx stores a checksum per
  applied migration and refuses to start if one changes. Add a new migration.
- After adding or changing any `query!` in the workspace, regenerate the
  offline cache: see AGENTS.md ("Database").
