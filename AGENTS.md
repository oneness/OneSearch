# Agent Instructions

## Principles

Read [`README.md`](README.md) and [`docs/style-guide.md`](docs/style-guide.md)
first. OneSearch is a single local binary for orientation and lookup: simple,
fast, and private. Every decision should keep it that way. When in doubt,
simplicity wins.

## Environment

- Rust toolchain comes from the project flake (`nix develop`).
- Run the checks CI runs with `./check` — `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, and `cargo test`.
- `./os` prefers a release binary; `cargo run --quiet -- <args>` is the debug
  path. Avoid quoting debug timings as product numbers.
- If a tool is missing, prefer `nix-shell -p <package>` over assuming pip, apt,
  or another package manager is available.

## Style Guide

See [`docs/style-guide.md`](docs/style-guide.md) for the full conventions. Key points:

- **Functional style**: prefer iterator chains over imperative loops unless you
  need `break`, `continue`, or early `return`.
- **Borrow over clone**: pass `&T`, `&str` and `&[T]`; clone only for ownership.
- **Inline format args**: `format!("{name}")`, not `format!("{}", name)`.
- **Errors**: `anyhow`; add `.context(...)`, propagate with `?`, and use
  `bail!(...)` for early exits.
- **No `unwrap()` / `expect()` outside tests** — use `let ... else` or
  `.with_context(...)?`.
- **Comments** say why, not what. One line preferred, three at most.
- Every module starts with `//!`; its first line is the one-line purpose that
  `project-map` records as a contract.

## Linting

Run `./check` before committing. The project has strict `[lints.clippy]` in
`Cargo.toml`. Do not silence warnings with `#[allow(...)]`; fix them. If a lint
is genuinely wrong, use `#[expect(clippy::lint_name)]` with a comment.

`unwrap_used` is a restriction lint, so it would otherwise fire in tests too.
`clippy.toml` sets `allow-unwrap-in-tests = true`, and that file is the only
place it can go — a `config` table beside the lint in `Cargo.toml` is silently
ignored. Unwrapping in a test is fine: a helper that hit an unexpected error
should abort, not pass an `Err` through and report a confusing failure. Outside
tests it stays denied, and `expect()` is denied by the same lint, so production
code returns a `Result`.

## Module Organization

- One concern per module. Split when a file exceeds ~300 lines.
- Private modules with explicit `pub use` re-exports; avoid premature
  generalization.
- Environment variables use the `ONESEARCH_` prefix; OneLoop-relative settings
  use `ONELOOP_`.
- The `project-map` tool lives in `project-map/` and links the library so its
  facts are the constants the code runs. It has no config file; its scan paths
  and output paths are built in.

## Testing

- Descriptive test names: `warm_query_uses_a_stale_free_index()`.
- `#[cfg(test)] mod tests {}` in the same file.
- [`tests/baseline/`](tests/baseline/) holds the retrieval contract. A ranking
  change is not done until those golden records are reviewed and the gates pass.
- [`tests/ranking_invariants.rs`](tests/ranking_invariants.rs) checks that the
  multipliers and grammar list still agree with the code.

## Edit calls

Use `edit` for one file at a time. Read the file with `read` immediately before
editing it: the anchor has to come from the lines the read actually showed, not
from memory.

- **One replacement per call.** Send `path`, `old_str`, `new_str`, and
  optionally `replace_all`. Send all the changes you already know to one file in
  one message; calls on one file apply in the order sent, each against what the
  previous one wrote, so do not wait for a result between them. Wait only when
  you need a result to write the next anchor.
- **Never send `old_str` equal to `new_str`.** The tool refuses no-ops.
- **Prefer one `write` when the whole file is changing.** Many hunks are one
  call to `write`, not many calls to `edit`.

## Search

Every repository question starts with OneSearch, not grep. Read
[`skills/onesearch/SKILL.md`](skills/onesearch/SKILL.md) once per session for the
invocation and query ladder.

1. Ask by behavior, or name the symbol.
2. Pick the filter that holds the answer: `code` (default), `docs`, `config`,
   `session`, or `all`.
3. Read the returned chunks; open whole files only when they fall short.
4. Use `batch` when a question has two aspects — definition and behavior, read
   path and write path — and let hybrid ranking choose unless the mode is clear.
5. Use `--rank lexical` for a name you already have and `--rank semantic` for a
   behavior you can only describe.

Grep is for exhaustive literal checks, and for when OneSearch cannot run.
Reaching for it first is a wasted step, not a shortcut.

## Documentation

A change is not finished until the docs say the same thing.

- [`docs/mental-model.md`](docs/mental-model.md) — the short ASCII map of the
  indexing and query path, with cited facts.
- [`docs/onesearch.html`](docs/onesearch.html) — the product page. Update the
  wording a change touches without changing its style.
- [`docs/style-guide.md`](docs/style-guide.md) — coding conventions, lint config
  and environment variables.
- [`project-map/README.md`](project-map/README.md) — the map and citation
  checker, including the marker syntax.

When behavior, a command, the module layout, or a dependency direction moves,
update the relevant docs in the same change.

A change that moves a module, a public contract or a dependency direction also
regenerates the mental model:

1. Run `./project-map/generate` — writes the gitignored `.oneloop/project-map.json`.
2. Update `docs/mental-model.md` from that artifact, keeping the
   `<!-- module: -->`, `<!-- edge: -->`, and `<!-- fact: -->` citations valid.
3. Run `./project-map/generate --check` and fix every error before finishing.

The check validates citations against the code, not truth: the model still owns
the prose. Never hand-edit the artifact. `onesearch orient` writes a separate,
experimental flow diagram under `.oneloop/`; it is not the cited document.
