# Agent Instructions

## Principles

Read [`README.md`](README.md) and [`docs/style-guide.md`](docs/style-guide.md)
first. OneSearch is a single local context layer for agents and humans:
simple, fast, and private. Every decision should keep it that way. When in doubt,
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

## Search

Every repository question starts with OneSearch, not grep. Read
[`skills/onesearch/SKILL.md`](skills/onesearch/SKILL.md) once per session for the
invocation and query ladder.

1. Decide the mode. A question about behavior is a `batch` of exact queries;
   "what is this repository" is `os orient`, whose names then feed those queries.
2. Pull the core terms out of the question and write them the way the code would
   declare them — `CamelCase`, `snake_case`, the quoted error, `path/file.ts` —
   plus one line in the user's own words. Never append a name to a question.
3. Pick the filter that holds the answer: `code` (default), `docs`, `config`,
   `session`, or `all`.
4. Read the printed range, numbered, not the whole file: a bare-path read costs
   what having no tool costs, and the search output is then paid for on top.
5. If the answer is not in the first batch, search the names the results used.
   The tool matches words, so the caller supplies the synonyms.

Grep is for exhaustive literal checks, and for when OneSearch cannot run.
Reaching for it first is a wasted step, not a shortcut.

## Documentation

A change is not finished until the docs say the same thing.

- [`docs/mental-model.md`](docs/mental-model.md) — the short ASCII map of the
  indexing and query path, with cited facts.
- [`docs/index.html`](docs/index.html) — the product page. Update the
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
the prose. Never hand-edit the artifact. `onesearch orient` prints a cited
purpose brief, workspace members from package manifests, declared entry points
from manifests and language conventions, TF-IDF concept-to-code links with
call-graph propagation and a search handoff, community detection with
ACDC role names, role-tagged landmarks, dependency-derived layers, cycles
and runtime surfaces. Client calls are paired with matching server routes.
A test-only benchmark scores communities, entry points, runtime surfaces,
layers and concept links against simple baselines. Named flows carry
call-resolution evidence; the default is compact cited flow lines, `--full`
adds the ASCII map, and `--json` emits the same facts.
