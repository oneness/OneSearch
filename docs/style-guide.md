# OneSearch — Rust Style Guide

This guide adapts the Rust conventions used by OneLoop for OneSearch. The aim
is clean, idiomatic Rust with explicit error handling and consistent linting.

## References

- [OneLoop Rust Style Guide](https://github.com/) — source conventions adapted here
- [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/)
- [Rust Analyzer Style Guide](https://rust-analyzer.github.io/book/contributing/style.html)
- [Rust Design Patterns](https://rust-unofficial.github.io/patterns/)

## Imports

Group imports in this order: `std`, external crates, then `crate`/`super`.

## Ownership and borrowing

- Prefer borrowing over cloning unless ownership transfer is needed.
- Use `&str` and slices in parameters when ownership is unnecessary.
- Prefer `.copied()` / `.cloned()` on iterators over explicit clone maps.

## Error handling

- Add human-readable context at error boundaries with `anyhow::Context`.
- Propagate errors with `?`; use `bail!` for early errors.
- Do not use `unwrap()` or `expect()` in production code. Tests may use them.
- Use `unreachable!()` only when the branch is demonstrably impossible.

## Iterators and loops

Prefer iterator chains for straightforward transformations. Use loops where they
make side effects, early exits, or complex logic clearer; readability wins over
forcing a chain.

## Comments and documentation

- Comments explain why, not what; keep them concise.
- Document public APIs with `///` comments and modules with `//!` where helpful.
- Explain any lint suppression locally and narrowly.

## Formatting and organization

- `cargo fmt` is required.
- Use inline format arguments (for example, `format!("{name}")`).
- Keep modules focused; consider splitting files that grow beyond roughly 300
  lines when it improves cohesion.

## Naming

- `snake_case` for functions, variables, modules, and files.
- `PascalCase` for types and traits.
- `SCREAMING_SNAKE_CASE` for constants and statics.
- Boolean names should read as predicates, such as `is_empty` or `has_results`.

## Clippy

Run Clippy across all targets before committing:

```sh
cargo clippy --all-targets -- -D warnings
```

Fix warnings rather than silencing them. If an exception is necessary, use a
narrow `#[expect(clippy::lint_name)]` with a reason. `clippy.toml` permits
`unwrap()` in tests only; production code must propagate or handle errors.

## Testing

- Name tests for the behavior they verify.
- Keep tests focused, with one primary assertion/behavior per test where practical.
- Put unit tests alongside the code under `#[cfg(test)] mod tests`.
