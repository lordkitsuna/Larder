# Contributing to Larder

Thank you for your interest. Larder is a small project, so a short note
before you start saves everyone time.

## Reporting a problem
Open an issue with the bug report form. Say:
- what you did;
- what you expected;
- what happened instead;
- the Larder version (`larder --version`), your browser, and how Larder is
  run (directly, or behind which proxy).

Leave out passwords, database URLs, share-link tokens and file names you
don't want public.

Security problems are different: please **don't** open an issue for them.
See [SECURITY.md](SECURITY.md).

## Suggesting a feature
Open an issue first, before writing code. Larder follows Seafile's
features, but it doesn't copy every one, and some choices are already
settled. Each one is recorded, with its reasons, in
[docs/DECISIONS.md](docs/DECISIONS.md). An issue is the place to agree on
whether a feature fits, and how.

Ask in an issue first for any change that:
- adds a dependency;
- adds `unsafe` code;
- trades security for convenience;
- changes stored data in a way that can't be undone;
- reopens a recorded decision.

## Sending a change
1. Read [AGENTS.md](AGENTS.md) and [STYLE.md](STYLE.md). They are the
   project's rules for everyone, human or AI: what needs asking first,
   what is never done, and how code is written.
2. Set up a build with [docs/BUILDING.md](docs/BUILDING.md).
3. Make one logical change per pull request. Don't include unrelated
   reformatting.
4. Add tests with the change. A bug fix comes with a test that fails
   without the fix. Never weaken or skip an existing test to make a
   change pass.
5. Run the checks in [docs/BUILDING.md](docs/BUILDING.md). For changes to pages, also run the
   browser tests.
6. In the pull request, say:
   - what changed and why;
   - which checks you ran, and which you skipped and why;
   - whether and how AI tools were used.

Larder must not contain code from Seafile. Seafile's server is AGPLv3 and
its client is GPLv2. Read them for how something behaves, never to copy.

By contributing, you agree that your contribution is licensed under the
GNU General Public License, version 3 only, like the rest of Larder.
