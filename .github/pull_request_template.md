## What and why

<!-- What changed, and why. Link the issue it settles. -->

## Checks

<!-- Which checks from docs/BUILDING.md you ran, and which you skipped and why. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] Database tests
- [ ] Browser tests (changes to pages)
- [ ] `cargo deny check` (dependency changes)
- [ ] Tests added; a bug fix has a test that fails without it

## AI use

<!-- Whether AI tools were used, and for which parts (written, reviewed). -->
