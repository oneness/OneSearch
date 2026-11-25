# OneSearch — Rust Style Guide

This guide defines the coding conventions for OneSearch. The goal is clean,
idiomatic, functional-leaning Rust that is consistent across the codebase.

OneSearch is a binary with a small library face (`src/lib.rs`) so the tests and
the `project-map` tool can call it. API-design guidance here is a strong
recommendation, not a contract: favor simplicity and directness over broad
reusability, avoid premature generalization, and solve the problem in front of
you. (After the [Google Rust style guide](https://google.github.io/styleguide/rustguide.html).)

## References

- [`README.md`](../README.md) — what the tool is and how to try it
- [`docs/mental-model.md`](mental-model.md) — how indexing, ranking and the
  query path fit together; its module map and numbers are generated
- [`tests/baseline/main.rs`](../tests/baseline/main.rs) — the retrieval contract
  and the gates that enforce it
- [Apollo Rust Best Practices](https://github.com/apollographql/rust-best-practices)
- [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/)
- [Rust Analyzer Style Guide](https://rust-analyzer.github.io/book/contributing/style.html)
- [Rust Design Patterns](https://rust-unofficial.github.io/patterns/)

---

## Imports

Order: `std` → external crates → `crate`/`super`. One module per `use`
statement: no `::` inside the `{...}` block (`use foo::{a, b}`, never
`use foo::{bar::Baz}`). (rustfmt's `imports_granularity = "Module"` would
enforce this, but it is nightly-only and this project pins stable, so it stays a
review convention.)

```rust
use std::collections::HashMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::search::index::bm25;
use crate::search::types::Chunk;
```

## Ownership & Borrowing

- **Prefer `&T` over `.clone()`** unless ownership transfer is genuinely needed.
- Use `&str` / `&[T]` in function parameters, not `String` / `Vec<T>`.
- Small `Copy` types (≤24 bytes) are fine to pass by value.
- When you do need to clone, use `.cloned()` / `.copied()` on iterators
  instead of `.map(|x| x.clone())`.

## Error Handling

- **`anyhow`** is our error type (this is an application, not a library API).
- Use `.context("...")` / `.with_context(|| ...)` to add human-readable context
  at the call site.
- Use `?` to propagate errors — avoid verbose `match` chains.
- `bail!("...")` for early returns with a formatted error.
- **Never** use `unwrap()` / `expect()` outside tests. Use
  `let Some(x) = ... else { bail!("...") }` or `.with_context(|| ...)?`.
- `todo!()` is acceptable for stubs; `unreachable!()` when you've proven a branch
  can't be hit.

## Iterators & Functional Style

We lean **functional**. Prefer iterator chains over imperative loops:

```rust
// ✅ Preferred
let names: Vec<&str> = items.iter().filter(|i| i.active).map(|i| i.name.as_str()).collect();

// ❌ Avoid
let mut names = Vec::new();
for item in &items {
    if item.active {
        names.push(item.name.as_str());
    }
}
```

When to use `for` loops instead:

- You need `break`, `continue`, or early `return`.
- The body is mostly side-effects (I/O, logging).
- The iterator chain would be harder to read than the loop.

## Comments

Comments and docstrings follow one rule: say why, never what the code already
says. One sentence preferred, three at most. A self-explanatory name beats a
comment, and a paragraph belongs in a doc or an issue instead.

- Use `// SAFETY:`, `// PERF:`, `// CONTEXT:` prefixes for specific concerns.
- `// TODO(#42): description` — always reference an issue.

## Documentation

- `///` doc comments on all public items (functions, structs, enums, traits).
- Include `# Examples`, `# Errors`, `# Panics` sections where relevant.
- `//!` at the top of every module. The first line is the module's one-line
  purpose: `project-map/generate` records it as the module's purpose in the
  artifact, so it is part of the source's contract, not decoration.
- `docs/mental-model.md` is a short ASCII map, not an essay: one paragraph, one
  picture of the path, and `Where to start reading`. Every module, edge or fact
  it names carries a citation that `./project-map/generate --check` validates
  against the map from `./project-map/generate`.

## Formatting

- `cargo fmt` is law. No discussion.
- Inline format args: `format!("{name}")` not `format!("{}", name)`.
- Collapse single-arm `match` into `if let` or `if` (clippy will catch this).

## Module Organization

- One concern per module. If a file exceeds ~300 lines, consider splitting.
- Name the file and its leaf module after the primary item inside
  (`index/codec.rs` holds the snapshot format, not a grab bag).
- Prefer private modules with explicit `pub use` re-exports.
- Module file structure:
  ```
  src/
    search.rs            ← the module list; nothing else lives here
    search/
      index.rs           ← SearchIndex: candidates, search, related
      index/
        bm25.rs          ← BM25 over interned terms, and its stored form
        codec.rs         ← the binary snapshot format
        persist.rs       ← the per-file refresh: reuse, rebuild, restore, write
      ranking.rs         ← RRF constant, alpha, query classification
      ranking/
        fusion.rs        ← the two halves fused, boosted, and ordered
        boosting.rs      ← the exact-symbol scan and the name-match boost
  ```

### Dependency direction and cycles

Rust modules form a tree of containment; their imports and cross-module paths
form a separate dependency graph. Keep that graph acyclic, and prefer
dependencies that point from orchestration toward lower-level, more stable
responsibilities. Rust permits cycles between modules in one crate; this is a
project rule, not a compiler requirement. Cargo forbids cycles between packages.
For example, `search::index` may depend on `search::chunking`, `search::embed`
and `search::types`; those must not depend back on `search::index`.

- **Avoid cycles.** If two modules need each other, move the shared contract or
  behavior to a module both can depend on, or revise the boundary. A DAG may
  have shared dependencies and multiple paths; it does not need to be a tree.
- **Allow sibling dependencies when they express a real relationship.** Prefer a
  common lower-level owner for genuinely shared behavior, but do not add a facade
  or helper solely to avoid one sibling importing another.
- **Treat `super::` as a path, not a layer rule.** It names the parent module. A
  child can use it to reach an item owned or deliberately re-exported there; that
  is not inherently an upward architectural dependency. Keep parent modules
  primarily organizational: declare submodules and re-export their intended
  interfaces, while keeping most implementation in leaf modules.
- **Put shared behavior where its concept is owned.** A mechanism used by
  several modules belongs in the module that owns the concept, not in its
  callers.

When adding a dependency, ask whether it points toward a stable lower-level
responsibility, whether it introduces a cycle, and whether a shared contract
belongs in a common module. Do not reject a dependency only because the two
modules are siblings in the filesystem or module tree.

## Environment Variables

All runtime configuration follows the `ONESEARCH_` prefix convention and is read
once, in `src/search/config.rs`:

```
ONESEARCH_CHUNK_CHARS        code chunk size (default: 750; part of the cache identity)
ONESEARCH_MODEL_PATH         a local model directory instead of the Hub repository
ONESEARCH_PATH_TERMS         index file stem and parent directory (default: on)
ONESEARCH_ALPHA              semantic/lexical blend (default: 0.3 symbols, 0.4 questions)
ONESEARCH_MIN_CANDIDATES     candidate depth for questions (default: 50)
ONESEARCH_SYMBOL_CANDIDATES  candidate depth for exact identifiers (default: 25)
ONESEARCH_BM25_K1            BM25 saturation (default: 1.2)
ONESEARCH_BM25_B             BM25 length normalization (default: 0.9)
ONESEARCH_PLAIN_EMPHASIS     times a plain identifier is counted (default: 3)
ONESEARCH_QUERY_TF           weight query terms by frequency (default: on)
ONESEARCH_METADATA_PENALTY   damp launchers and metadata in NL search (default: on)
ONESEARCH_PROGRESS           draw an indexing progress line (default: on)
ONESEARCH_TIMING             print cache load/save timings (default: off)
```

Two more are read outside the query path: `ONESEARCH_CHUNK_DIGEST`, computed at
build time by `build.rs`, and `ONELOOP_SEARCH_CACHE_DIR`, which names the
snapshot cache directory — the one `ONELOOP_` name, kept because the wrapper sets
it.

Every knob is read into a `Config` at startup by `Config::from_env`, which
returns an error naming any invalid override; the hot path never touches the
environment, and a test builds a `Config` instead of mutating the process.
There is no silent fallback for a malformed `ONESEARCH_*` value.

## Clippy

Run before every commit:

```sh
./check
```

It runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and
`cargo test` — the same three steps as CI.

The project's `[lints.clippy]` config in `Cargo.toml` denies key lints
(`unwrap_used`, `expect_used`, `redundant_clone`, `uninlined_format_args`,
`single_match`, and more). Fix warnings, don't silence them. If you must
suppress, use `#[expect(clippy::lint_name)]` with a comment explaining why.

`unwrap_used` and `expect_used` are restriction lints, so they would otherwise
fire in tests too. `clippy.toml` sets `allow-unwrap-in-tests = true` and
`allow-expect-in-tests = true`, and that file is the only place those can go — a
`config` table beside the lint in `Cargo.toml` is an unused manifest key,
silently ignored. Tests unwrap and expect freely: a helper that hits an
unexpected error should abort rather than pass an `Err` along and report a
misleading failure. Production code returns a `Result` with context instead.
The three integration-test crate roots carry a crate-level
`#![allow(clippy::expect_used)]` for the same reason: helpers there are not
`#[test]` functions, so `clippy.toml` alone does not cover them.

`--all-targets` is not optional. Without it clippy never compiles the test
modules, so the tests holding the suite together go unchecked.

## Testing

- Test names describe behavior: `the_multipliers_are_the_ones_the_ranking_applies()`.
- One primary assertion per test when practical.
- `assert_eq!(got, expected)` — expected on the right.
- Unit tests live beside the code under `#[cfg(test)] mod tests {}`.
- The retrieval baseline is a contract with golden records
  (`tests/baseline*.json`); a judged answer that ranks worse than recorded fails
  the build. Regenerate the goldens only for a deliberate, measured change.

## Naming

- `snake_case` for functions, variables, modules, files.
- `PascalCase` for types, traits, enums.
- `SCREAMING_SNAKE_CASE` for constants and statics.
- Booleans read as assertions: `is_empty`, `has_results`, `path_terms`.
- Builder / constructor methods: `new`, `from_env`, `with_emphasis`.
