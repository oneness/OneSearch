# OneSearch

Code and session search in Rust: hybrid lexical + vector retrieval over a
repository and over OneLoop's session logs, with no Python and no external
processes.

It exists to be a tool an agent can call directly — one process, a warm index,
tens of milliseconds per query — and it is measured against Semble rather than
asserted to be comparable. The evidence trail is in
[`docs/measurement-log.md`](docs/measurement-log.md).

## Quick start

```sh
cd ~/repos/OneSearch
nix develop                     # or use your own Rust toolchain
cargo test
cargo run --release -- --repo-dir ~/repos/OneLoop index
cargo run --release -- --repo-dir ~/repos/OneLoop search 'where are builtin tools registered' --top-k 5
cargo run --release -- --repo-dir ~/repos/OneLoop search 'ToolRegistry' --filter code --top-k 5 --explain
```

A command is required — `search`, `batch`, `related`, `index` or `clear` — so a
bare query is a usage error that prints the available commands rather than being
guessed as a search. That is deliberate: it keeps `clear` from shadowing the
word, so `onesearch search "clear"` searches for it.

`--repo-dir` is the code root and must be a Git checkout; it defaults to `.`.
`--session-dir` is the directory of session logs and defaults to
`<repo-dir>/.oneloop/sessions`; a relative override is taken from the repo dir.
Both are global, so they may come before or after the subcommand. Filters are
`code`, `session` or `all`. `--explain` prints the 1-based semantic and lexical
ranks, the fusion contributions and every multiplier behind a score — the score
is a ranking value, not a probability. `--json` emits one object per query
instead.

Sessions are read from `*.jsonl` in the session directory: user and assistant
text only, tool calls and results skipped, original line numbers preserved.
**Session results can contain private conversation text** — review before
sharing.

### One process, many queries

A one-shot `search` pays model load and index setup. `batch` reads one query per
line and loads once, which is what a tool integration would do in-process:

```sh
printf 'ToolRegistry\nhow are sessions loaded\n' | \
  cargo run --release -- --repo-dir ~/repos/OneLoop batch --filter code --top-k 5
```

Measured on one checkout in release: first query ~68 ms (model load), then
**median 5.1 ms, p95 5.2 ms** warm for natural-language queries, against
~154–162 ms per one-shot invocation (both query classes cost about the same at
this size). `--timing` prints per-query milliseconds to stderr. Identifier
queries cost more as a corpus grows — 27 ms at 16.5k chunks against 7.5 ms for
natural language — and the per-class table is in
[`docs/measurement-log.md`](docs/measurement-log.md).

Quote these from the release build only: a `target/debug` binary is ~4.6x
slower and returns identical results, so its timings describe the compiler.

On VS Code (351k chunks, a ~500 MB snapshot) the same three numbers scale as
you would expect: **~5.5 s** process startup (snapshot read plus index build),
**105 ms median / 115 ms p95** per warm query, and ~5.3 s for a one-shot
invocation — against roughly **13 s per query** for Semble 0.5.4's CLI on the
same repository, which reloads its index every time. That gap is the argument
for the in-process shape rather than for our ranking. That comparison predates
Semble 0.6's speed work; the re-measured version against 0.6.1, on a public
checkout, is in [`docs/measurement-log.md`](docs/measurement-log.md).

### Finding code related to a location

`related` takes a location in the form `FILE:LINE` — exactly what a `search`
result prints, and the printed span form `FILE:START-END` is accepted too — and
returns chunks semantically similar to the chunk at that location. It is
Semble's `find_related` operation, and it answers a different question from
`search`: not "what matches this text", but "what else looks like this place".
A typical use is discovering every implementation of an interface, or every
caller of a function, once `search` has found one of them.

```sh
cargo run --release -- --repo-dir ~/repos/OneLoop related src/agent/session.rs:29 --top-k 5
```

`rel` is a shorter alias, and `find-related` still works for older habits.

It embeds the seed chunk's own text and compares it by cosine similarity against
the other chunks, restricted to the seed's language; it deliberately skips the
BM25 half, the fusion and the reranking that `search` uses. The default
`--filter` is `code` (Semble's default content type). `--json` and `--timing`
behave as for `search`. The behaviour is compared against Semble on a checked-in
fixture by `scripts/compare_find_related.py`; see the evidence in
[`docs/measurement-log.md`](docs/measurement-log.md).

### Clearing the cache

The snapshot is derived from the checkout, so it is always safe to delete —
the next search rebuilds it. `clear` deletes this checkout's snapshot and
reports what it freed; `--all` clears every snapshot in the cache directory and
`--dry-run` reports without deleting:

```sh
cargo run --release -- --repo-dir ~/repos/OneLoop clear --dry-run
cargo run --release -- --repo-dir ~/repos/OneLoop clear          # this checkout only
cargo run --release -- --repo-dir ~/repos/OneLoop clear --all    # every snapshot
```

Nothing is rebuilt, so this is how to reclaim the disk or force a cold index.
Every command is explicit, so `clear` does not shadow the word: to search for it,
`onesearch search "clear"`.

## Layout

```
src/search/
  types.rs        Chunk, SearchResult, ScoreBreakdown, SourceType
  config.rs       every tunable, read once at startup
  answer.rs       resolves a judged line to its answer span (definition + doc)
  chunking/       tree-sitter chunking, line fallback, size limit
  embed/          Model2Vec wrapper (minishlab/potion-code-16M-v2, 256 dims)
  index/          BM25, cosine vector scan, snapshot codec, per-file incremental
                  refresh, one index serving code and sessions
  ranking/        RRF fusion, blend selection, definition boost, path penalties
```

## Configuration

Every knob lives in `src/search/config.rs`, read once at startup, so the
ranking hot path never touches the environment and tests build a `Config`
instead of mutating it.

| variable | default | effect |
|---|---|---|
| `ONELOOP_SEARCH_CACHE_DIR` | `~/.cache/onesearch` | where the snapshot lives (an empty value is ignored) |
| `ONESEARCH_PATH_TERMS` | on | index file stem and parent directory in the lexical index |
| `ONESEARCH_ALPHA` | auto | semantic/lexical blend (0.3 identifiers, 0.4 questions) |
| `ONESEARCH_MIN_CANDIDATES` | 50 | candidate depth for natural-language queries |
| `ONESEARCH_SYMBOL_CANDIDATES` | 25 | candidate depth for exact identifier queries |
| `ONESEARCH_CHUNK_CHARS` | 750 | chunk size (part of the cache identity) |
| `ONESEARCH_BM25_K1`, `ONESEARCH_BM25_B` | 1.2, 0.9 | BM25 saturation and length normalization |
| `ONESEARCH_PLAIN_EMPHASIS` | 3 | times a plain identifier is counted |
| `ONESEARCH_QUERY_TF` | on | weight query terms by their frequency |
| `ONESEARCH_METADATA_PENALTY` | on | damp launchers, build metadata and documentation in NL search |
| `ONESEARCH_TIMING` | off | print cache load/save phase timings |

Booleans accept `1/true/yes` and `0/false/no`. Everything here is either a
default that measurement supports or a knob that changes index identity
(`ONESEARCH_CHUNK_CHARS`). Four reranking boosts, an additive path boost and an
approximate (`arroy`) vector index were measured, rejected and then **deleted**
rather than kept behind switches; the numbers are in the log.

## Quality, and how to check it

Two kinds of judgment are used, and both are needed:

- **Hand-built suites** (`tests/baseline-*.json` + `tests/fixtures/`) — a few
  dozen queries per corpus, including natural-language questions with explicitly
  reviewed *alternative* answer locations. Every corpus is checked in, so the
  numbers cannot drift with someone else's checkout. They are the evidence on
  paraphrase-style questions, and the axis I trust least.
- **A mechanically derived comparison** — one script selects up to 75
  documented declarations from a checkout and runs the same queries through
  OneSearch and Semble. It is a quick development signal, not a replacement for
  the hand-built suites or a universal parity claim.

```sh
# the suites: `code`, `sessions`, `all` — the module name is the test filter
cargo test --test baseline -- --nocapture          # all three, with per-case metrics
cargo test --test baseline code                    # the four code corpora
cargo test --test baseline sessions                # the session logs

# mechanically sampled same-repository comparison (default <=75 judgments)
cargo build --release --example enclosing
cargo build --release
ONELOOP_SEARCH_CACHE_DIR=/tmp/onesearch-eval-cache python3 scripts/eval_parity.py \
  ~/repos/vscode --binary target/release/onesearch --limit 75 \
  --semble-cache /tmp/onesearch-vscode-semble.json --report /tmp/onesearch-vscode-report.json
# add --ours-only for a fast OneSearch-only development check
# add --strict to require the judged declaration line, not span overlap
```

The sample is selected deterministically across tracked source paths. Semble is
run on the exact same queries; its optional cache is keyed by judgment identity
(path, span and query), not query text alone. This comparison is a development
signal for that repository/revision, not a broad quality claim.

Three separate diagnostic tools remain available:

```sh
# Rust/Python Model2Vec compatibility check
python3 scripts/compare_embeddings.py

# warm in-process latency on a disposable cache
python3 scripts/benchmark_batch.py ~/repos/vscode --repeats 25
```

`eval_parity.py --strict` counts a hit only when the result contains the judged
declaration line. Default span-overlap scoring credits results that return the
documented declaration together with its comment.

### Where it stands

The current routine head-to-head uses the bounded 75-query sample described
above. On a fresh shallow VS Code clone, it measured:

| system | retrieved@10 | top-1 | top-5 | MRR |
|---|---:|---:|---:|---:|
| OneSearch | **71/75** | **43/75** | **67/75** | **0.749** |
| Semble | 58/75 | 32/75 | 52/75 | 0.708 |

OneSearch took 13.4 s; Semble took 1084.6 s for 75 CLI searches. This is a
small doc-comment-derived sample from one revision, not a general superiority
claim. It differs from the historical VS Code figures below, which used a
different checkout and an every-fourth-query sample.

Historical VS Code comparison:

On `tauri-apps/tauri` at `9c94eef` (300 judgments, 90% Rust) the same
side-by-side gave OneSearch 274/172/251/0.747 against Semble 240/114/211/0.640
span-overlap, and 220/107/184 against 190/89/164 on declaration lines. So the
tuned constants hold on a second language, on a repository nobody involved here
wrote.

Earlier measurements on two private TypeScript monorepos (A: ~7.5k files, 129
judgments; B: ~3.7k source files, 259 judgments) agree in direction; the tuning
was re-checked against a pre-tuning configuration on B so it was not fitted to A
alone. Against the installed **ripgrep**: not a competitor on natural-language
questions (the question's text does not appear in the repository), and for
symbols an exact declaration pattern finds the declaration immediately, which
our symbol path also does (55/55 symbol cases first across the hand-built
suites).

## Performance and the index cache

`index` and `search` refresh a snapshot of a **corpus** — a code root plus the
session-log directories it is pointed at. Unchanged files keep their chunks and
embeddings — matched on size and nanosecond mtime — and changed or deleted files
are re-chunked, re-embedded and reconciled; deleted files are dropped. `index`
prints reused/rebuilt/deleted counts. The snapshot is keyed by the corpus *and*
the configuration, so the same checkout measured with different session logs
never reads the other's snapshot.

The snapshot is a compact **binary** format (`codec`, magic `OSNAP001`, trailing
BLAKE3 checksum), replaced atomically, with embeddings stored row-major in one
buffer that the in-memory index adopts. On monorepo A (169k chunks):

| | JSON (before) | binary, debug | binary, release |
|---|---:|---:|---:|
| snapshot size | 670 MB | 276 MB | 276 MB |
| read | 24.7 s | 3.6 s | 0.41 s |
| build in-memory index | 36.0 s | 3.2 s | 3.2 s |

`ONESEARCH_TIMING=1` prints those phases. The header stores a hash of the model,
chunk sizes and tokenizer, so a change discards the snapshot and rebuilds.
Avoid sharing a cache: it contains indexed source and session text.

## Known limits

- Measured on TypeScript monorepos; Rust, Python and Go quality is untested.
- Paraphrase questions are covered by ~55 hand-authored judgments only.
- A long-lived process exists as the `batch` command; there is no file watcher,
  so a running process does not see edits.
- No OneLoop tool integration yet.
