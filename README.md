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
cargo run --release -- --root ~/repos/OneLoop index
cargo run --release -- --root ~/repos/OneLoop search 'where are builtin tools registered' --top-k 5
cargo run --release -- --root ~/repos/OneLoop search 'ToolRegistry' --filter code --top-k 5 --explain
```

`--root` goes **before** the subcommand. Filters are `code`, `session` or `all`.
`--explain` prints the 1-based semantic and lexical ranks, the fusion
contributions and every multiplier behind a score — the score is a ranking
value, not a probability. `--json` emits one object per query instead.

Sessions are read from `.oneloop/sessions/*.jsonl`: user and assistant text
only, tool calls and results skipped, original line numbers preserved.
**Session results can contain private conversation text** — review before
sharing.

### One process, many queries

A one-shot `search` pays model load and index setup. `batch` reads one query per
line and loads once, which is what a tool integration would do in-process:

```sh
printf 'ToolRegistry\nhow are sessions loaded\n' | \
  cargo run --release -- --root ~/repos/OneLoop batch --filter code --top-k 5
```

Measured on one checkout: first query ~610 ms (model load), then **median
18 ms, p95 19 ms** warm, against ~790 ms per one-shot invocation. `--timing`
prints per-query milliseconds to stderr.

On VS Code (351k chunks, a ~500 MB snapshot) the same three numbers scale as
you would expect: **~5.5 s** process startup (snapshot read plus index build),
**105 ms median / 115 ms p95** per warm query, and ~5.3 s for a one-shot
invocation — against roughly **13 s per query** for Semble 5.5.4's CLI on the
same repository, which reloads its index every time. That gap is the argument
for the in-process shape rather than for our ranking.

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

- **Hand-built suites** (`tests/baseline*.json` for OneLoop, OneSwitch and
  VoiceToText, plus OneLoop's session logs) — a few dozen queries per
  repository, including natural-language questions with explicitly reviewed
  *alternative* answer locations. They are the only evidence on paraphrase-style
  questions, and they are the axis I trust least. OneSwitch is the Swift + GJS
  desktop switcher and contributes 17 symbol and 6 natural-language judgments.
- **A mechanically derived benchmark** — `scripts/build_docstring_eval.py`
  turns a repository's own doc comments into queries whose answers are the
  documented declarations. Nothing consults search output, so it cannot be
  tuned toward either system.

```sh
# hand-built suites: TEST_REPO points at the checkout the judgments refer to
TEST_REPO=~/repos/OneLoop TEST_SUITE=oneloop   cargo test --test baseline -- --nocapture
TEST_REPO=~/repos/OneSwitch TEST_SUITE=oneswitch cargo test --test baseline -- --nocapture
TEST_REPO=~/repos/VoiceToText TEST_SUITE=voicetotext cargo test --test baseline -- --nocapture
TEST_REPO=~/repos/OneLoop TEST_SUITE=sessions  cargo test --test baseline -- --nocapture

# the model also has to be validated against Semble's Python path
python3 scripts/compare_embeddings.py

# a mechanical benchmark on any checkout
cargo build --release --example enclosing
python3 scripts/build_docstring_eval.py ~/repos/<repo> --limit 300 -o /tmp/eval-a.json
ONELOOP_SEARCH_CACHE_DIR=/tmp/bench-cache python3 scripts/eval_parity.py ~/repos/<repo> \
  /tmp/eval-a.json --binary target/release/onesearch --depth 10 \
  --semble-cache /tmp/semble-cache.json          # omit --semble-cache to skip Semble
python3 scripts/compare_reports.py before.json after.json   # what moved, and which way
```

Three smaller tools, all used to produce the numbers in the log:

```sh
# side-by-side with Semble on the hand-built suites (primary, acceptable, and
# both scoring rules), using the same answer-span rule as the Rust suites
python3 scripts/compare_semble.py ~/repos/OneSwitch --suite oneswitch

# warm in-process latency, on a disposable cache
python3 scripts/benchmark_batch.py ~/repos/vscode --repeats 25

# where a judged answer sits in the raw semantic and lexical lists, before
# fusion — the diagnostic that separates "never a candidate" from "ranked low"
ONELOOP_SEARCH_CACHE_DIR=/tmp/bench ./target/release/examples/candidates ~/repos/vscode 200 < /tmp/cands.jsonl
ONELOOP_SEARCH_CACHE_DIR=/tmp/bench ./target/release/examples/chunks ~/repos/vscode src/vs/base 20
```

`eval_parity.py --strict` counts a hit only when the result **contains the
judged declaration line**, instead of merely overlapping its enclosing span.
Both numbers are useful: the lenient rule credits a result that shows the
documentation, the strict rule asks whether the declaration itself was returned.

### Where it stands

The headline measurement is on the most popular TypeScript codebase there is:
`microsoft/vscode` at commit `18ab3d9c` (October 2026) — 20,389 tracked files,
14,387 of them TypeScript, indexing to 351,150 chunks. Judgments were harvested
from VS Code's own JSDoc with `build_docstring_eval.py` (300 of them, 288
TypeScript); OneSearch and Semble 5.5.4 answered identical queries. The Semble
pass is slow enough on a repo this size (~13 s per query, see below) that the
head-to-head used every fourth judgment:

| judgments | rule | system | retrieved@10 | top-1 | top-5 | MRR |
|---|---|---:|---:|---:|---:|---:|
| 75 (subsample) | span-overlap | OneSearch | **73** | **43** | **65** | **0.720** |
| 75 (subsample) | span-overlap | Semble | 60 | 26 | 48 | 0.602 |
| 75 (subsample) | declaration-line | OneSearch | **53** | **26** | **47** | **0.667** |
| 75 (subsample) | declaration-line | Semble | 47 | 23 | 41 | 0.658 |
| 300 (full) | span-overlap | OneSearch | 290 | 181 | 269 | 0.751 |
| 300 (full) | declaration-line | OneSearch | 236 | 126 | 212 | 0.688 |

This is the first large TypeScript-only measurement and it is the strongest
result so far: 60% top-1 under the lenient rule and 42% under the strict one,
both above every earlier repository.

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
our symbol path also does (42/42 symbol cases first across the hand-built
suites).

## Performance and the index cache

`index` and `search` refresh a per-repository snapshot. Unchanged files keep
their chunks and embeddings — matched on size and nanosecond mtime — and changed
or deleted files are re-chunked, re-embedded and reconciled; deleted files are
dropped. `index` prints reused/rebuilt/deleted counts.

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
