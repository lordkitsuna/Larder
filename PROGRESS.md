# Progress

## State
Planning is done; there is no code yet. Stack, storage and metadata decisions are in
docs/DECISIONS.md (D-001 to D-009), the phased plan is in PLAN.md, and the Seafile
feature/UI reference is in docs/inventory/seafile-features.md. Licence is
GPL-3.0-only; the repo is `lordkitsuna/Larder`, and all work goes straight to `main`.

## Next
Step 1.1, workspace skeleton and single binary (PLAN.md "1.1"), committed
to `main`. Create the Cargo workspace and crates from AGENTS.md's
layout, the `[lints]` table and `clippy.toml` from STYLE.md, a `larder serve` command
that SSR-renders and hydrates one Leptos page, and embed all assets so the release
binary works alone in an empty directory. Then replace the "intended" build and test
commands in AGENTS.md with the ones that work. Install `cargo-leptos` and the
`wasm32-unknown-unknown` target user-locally if missing.
