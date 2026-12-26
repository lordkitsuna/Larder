# Rust style rules (applications)

Condensed from the Google Rust style guide for application code. Rules
marked **[lint]** are enforced by `cargo clippy`/`rustc` through
`[workspace.lints]` in the root `Cargo.toml` (every crate opts in with
`[lints] workspace = true`) and `clippy.toml`; the rest are checked by review.
This file is the same in every project: change the master copy, and put
project-specific rules in `AGENTS.md`. Base style: the official
Rust Style Guide (`cargo fmt`, default `rustfmt` settings; skip formatting
only for deliberate alignment or generated code, never for taste).

## Imports
- No glob imports (`use x::*`), except `use super::*` in test modules and
  documented preludes. **[lint]**
- One module per `use` statement: no nested paths inside braces
  (`use a::{b::C, d::E}` → two statements).
- Types: import and use unqualified (`use foo::Bar;` then `Bar`), unless the
  bare name would be ambiguous (e.g. two `Error` types).
- Free functions: call through their module (`fs::read_to_string`, not an
  imported `read_to_string`).
- Traits: import inside the function that needs them, unless the file uses
  them heavily.

## Modules
- Function length is advisory, never a reason on its own to split: a
  function past 100 lines is worth a look (`cargo clippy --workspace --
  -W clippy::too_many_lines` lists them), and is split when a part has its own job and a good name. Tables, struct
  literals, route lists and straight-line markup stay whole.
- Name a file/leaf module after its main type (`foo.rs` for `Foo`).
- Non-leaf modules (`mod.rs`, `lib.rs` with submodules) only declare modules
  and re-export; no implementation there.

- Split a file when it covers more than one concern, never purely for its
  line count.
- Share logic that must stay the same everywhere. Where similar code differs
  on purpose, a comment says why. Do not merge code only because it looks
  alike.

## Ownership
- Prefer unique ownership and borrows; use `Rc`/`Arc` only when the
  alternative is unreasonably complex (cloning an `Rc`/`Arc` is fine).
- Don't clone just to avoid borrowing; clone when a real copy is needed.
  **[lint: redundant_clone]**

## Signatures
- Take `&T`, `&[T]`, `&str`, `Option<&T>`, not `&Box<T>`, `&Vec<T>`,
  `&String`, `&Option<T>`. **[lint: ptr_arg]**
- A parameter whose meaning isn't obvious at the call site (especially
  `bool`) becomes an `enum`. **[lint: fn_params_excessive_bools]**
- `impl Into<T>` parameters: rarely in application code.

## Errors
- `Option` for obvious absence; `Result` for recoverable failures that need
  context; `panic!` only for bugs and broken invariants.
- `expect("why this cannot fail")`, not `unwrap()` (tests excepted).
  **[lint: unwrap_used]**
- `if let` / `match` instead of checking then unwrapping. **[lint]**
- `assert!` carries a message explaining the expectation, with values.
  **[lint: missing_assert_message]**
- Never reach into a poisoned mutex. Don't call `panic::catch_unwind`.
  **[lint: disallowed-methods]**

- Never check a `Result` or `Option` and then unwrap it: use `match`,
  `if let` or `let ... else`.
- Do not silence a lint with `#[allow]`. Where one cannot apply, use
  `#[expect(lint, reason = "why")]` on that one item.

## Types
- Newtypes for values with different meaning, units or validity rules;
  type aliases only as shorthand for the same meaning.
- Named fields over tuples and tuple structs, except single-field newtypes
  and very local code.
- Options structs (bags of settings with public fields) implement `Default`.

## Traits
- Implement standard traits (`FromStr`, `Display`, `From`, `Add`, ...)
  instead of look-alike methods. **[lint: should_implement_trait]**
- `#[derive]` whenever it produces the right impl. **[lint: derivable_impls]**
- Define a trait only for generic code, `impl`/`dyn` returns, or extension
  traits; otherwise use inherent methods. Extension traits end in `Ext`.
- Add trait impls when they become necessary, not in advance.
- Pair important `From` impls with an explicit constructor (`new`, `from_foo`).
- `Copy` only for small plain values; `Eq`/`Hash` consistent with `PartialEq`;
  `Ord` consistent with `PartialOrd`.

## Naming
- Constructors: `new`, `new_with_foo`, `try_new` (fallible), `from_foo`
  (conversion). `new()` returns `Self`. **[lint]**
- Conversions follow std: `as_` (cheap borrow), `to_` (expensive or owned),
  `into_` (consumes self). **[lint: wrong_self_convention]**
- Accessors: `foo()`, `foo_mut()`, `set_foo()`, `take_foo()`, `replace_foo()`;
  `with_foo(|x| ...)` for closure-based access.
- Lifetimes: descriptive names, except `'a` for one simple input→output link.
  Generic parameters: short, hinting at the kind (`T`, `K`/`V`, `F` for fns).
- No abbreviations an outsider wouldn't know; don't drop letters inside words.

## API shape
- Implementing `len()` means implementing `is_empty()` too. **[lint]**
- `#[must_use]` where ignoring the return value is a mistake (errors,
  computed results, builder methods **[lint: return_self_not_must_use]**).
- Operator overloading only for its mathematical/logical meaning.
- Mark a public fn `const` only if it can stay `const`.
- Don't use items marked `#[doc(hidden)]` that you don't own.

## Iteration and strings
- Plain `for` loops instead of long combinator chains, chains inside a `for`
  header, or `.for_each()`. **[lint: needless_for_each]**
- Explicit types on `.into()`, `.parse()` and non-obvious iterator results.
- `format!`/`write!` to join more than two strings or substitute values.

## Macros
- Prefer functions and types, then `macro_rules!`, then other code
  generation; `proc_macro` last.

## Unsafe and runtime
- Avoid `unsafe`; isolate what remains behind a safe API; every `unsafe`
  block has a `// SAFETY:` comment. **[lint: undocumented_unsafe_blocks]**
- Where unsafe code may live is listed in `standards.toml`; a new place needs
  the maintainer's yes first.
- No unstable features. No code before `main()` (no `ctor`-style crates).

## Docs
- Document public items with `///` (module docs `//!`), Markdown, and an
  example where useful; state when a function panics **[lint:
  missing_panics_doc]** and the invariants of any unsafe code. Don't write
  comments that restate the code.

## Library-only rules (skip in application code)
Apply only to a crate published or shared as a library: return iterators
instead of `Vec`; accept `impl IntoIterator` when only iterating; generics
over `dyn Trait`; `#[non_exhaustive]` on public enums and on public structs
with public fields; anticipate trait impls users will need.

## Reliability (our own additions, not from Google's guide)
- **Outside numbers.** Convert numbers from users, files, the network or the
  database with `try_from`, not `as`. Use checked or saturating arithmetic on
  them.
- **Dropped errors.** `let _ =` or `.ok();` on something that can fail has a
  comment saying why ignoring it is safe.
- **Cutting text.** Never slice a `str` at a byte position that is not known to
  be a character boundary. Use `get(..)`, `char_indices` or
  `floor_char_boundary`.
- **Limits.** Everything that waits or grows has one: timeouts on network calls
  and child processes, maximum sizes for queues, caches, request bodies and
  whatever a parser allocates.
- **Secrets** have their own type, whose `Debug` and `Display` print them as
  redacted.
- **Files and records together.** When a file and a database record change
  together, a comment gives the order and what happens if it stops halfway. A
  test covers the halfway case.
- **Two at once.** If two tasks could do the same thing at the same time, a
  database constraint, lock or atomic operation prevents it, not a check
  beforehand.
- **Blocking work** (filesystem walks, hashing, decoding) stays off the async
  runtime: use `spawn_blocking` or a thread pool.
- **Background tasks** have an owner that keeps their handle, notices when they
  fail and can cancel them on shutdown.
- **New crates.** Say what the crate is for, why the standard library or an
  existing dependency will not do, and whether it is maintained.

## Review before each commit
Review only the added and changed lines, against the rules not marked
**[lint]**. Use a fresh helper agent if you can, otherwise do it yourself a few
files at a time. For each real violation give: file:line, the rule and its
section, and the fix in one line, most important first; "none" if clean. Fix
what it finds before committing.
