# OneSearch

Code and session search in Rust: hybrid lexical + vector retrieval over a
repository and over coding-agent session logs, with no Python and no server. The
only subprocess is `git ls-files`, once per index build; queries never leave the
process.

It exists to be a tool an agent can call directly — one process, a warm index,
milliseconds per query — and it is measured by its own frozen baseline rather
than asserted to be good. The contract and the current numbers are in
[`docs/baseline.md`](docs/baseline.md). It was inspired by Semble; it is not
compared against it.

How it works end to end — indexing, chunking, embeddings, ranking, sessions,
and where the cost is — is one page in
[`docs/mental-model.md`](docs/mental-model.md). It is a one-page map: the
project map behind it is built by [`./project-map/generate`](project-map/README.md)
and its citations are checked by `./project-map/generate --check`; the score
multipliers and grammar list stay gated by `tests/ranking_invariants.rs`.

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
`--session-dir` names a session-log directory and defaults to
`<repo-dir>/.oneloop/sessions`. Repeat it to index several stores at once
(agent logs live under the home directory, not the checkout); a relative path
is taken from the repo dir. All three are global, so they may come before or
after the subcommand. For example:

```sh
cargo run --release -- --session-dir ~/.codex/sessions \
  --session-dir ~/.claude/projects \
  search 'where we decided to drop the cache' --filter session
```

`--filter` chooses what may be returned: `code` (the default), `docs`, `config`, `session`
or `all`. Documentation and configuration repeat a question's vocabulary and win
on words alone, so they are searched only when asked for. `--explain` prints the 1-based semantic and lexical
ranks, the fusion contributions and every multiplier behind a score — the score
is a ranking value, not a probability. `--json` emits one object per query
instead.

Text output keeps one hit per file, which is what a reader spends a slot on. A
session log is the exception: one `.jsonl` file holds a whole run — dozens of
turns, and several files per day — so its records
are distinct hits and a single day can fill several slots.

`-k` is a cap, not a promise. Because a file spends one slot, asking for 20
prints fewer than 20 when the ranked candidates name fewer than 20 distinct
files; the header reports how many were printed, and the tool does not reach
further down the ranking to fill the count with worse answers.

Sessions are read recursively from `*.jsonl` under each session directory,
keyed by their path relative to that directory and keeping original line
numbers. The format is detected from the records, so one store can hold logs
from OneLoop, Codex CLI, Claude Code and Antigravity CLI. Every record kind is
indexed — but not at the same resolution. `User` and `Assistant` prose is kept
whole; `ToolCall` keeps the tool name and its target (`path`, `file_path`,
`command`, `cmd`, `query`, `pattern`, `AbsolutePath`) and drops bulk bodies like
`write.content`, `edit.old_text` and `ReplacementContent`, which the code index
already holds; `ToolResult` keeps the head and tail of the output, because a
command's verdict lands at the end; a successful read of a file inside the code
root is skipped, because the corpus may already hold it — a read outside the
repository keeps its text. Reasoning and thinking scratchpads are not indexed.

Where an agent writes two transcripts of one session, the complete one wins:
Antigravity's `transcript_full.jsonl` is indexed instead of its clipped
`transcript.jsonl`, and its byte-split `chunks/` are skipped. Codex rollouts
compressed to `.jsonl.zst` are not indexed. Results name the nested path, e.g.
`2026/03/07/rollout-….jsonl:8`.
**Session results can contain private conversation text** — review before
sharing.

### One process, many queries

A one-shot `search` pays model load and index setup. `batch` reads one query per
line and loads once, which is what a tool integration would do in-process:

```sh
printf 'ToolRegistry\nhow are sessions loaded\n' | \
  cargo run --release -- --repo-dir ~/repos/OneLoop batch --filter code --top-k 5
```

Measured in release on one checkout: first query ~68 ms (model load), then
**median 5.1 ms, p95 5.2 ms** warm for natural-language queries, against
~154–162 ms per one-shot invocation (both query classes cost about the same at
this size). `--timing` prints per-query milliseconds to stderr. Identifier
queries cost more as a corpus grows — 27 ms at 16.5k chunks against 7.5 ms for
natural language.

Quote these from the release build only: a `target/debug` binary is ~4.6x
slower and returns identical results, so its timings describe the compiler.

On VS Code (351k chunks, a ~500 MB snapshot) the same numbers scale as you
would expect: **~5.5 s** process startup (snapshot read plus index build),
**105 ms median / 115 ms p95** per warm query, and ~5.3 s for a one-shot
invocation. That is the argument for the in-process shape. The small-corpus
numbers, re-measured by `tests/perf.rs`, are in
[`docs/baseline.md`](docs/baseline.md).

### Finding code related to a location

`related` takes a location in the form `FILE:LINE` — exactly what a `search`
result prints, and the printed span form `FILE:START-END` is accepted too — and
returns chunks semantically similar to the chunk at that location. It answers a
different question from `search`: not "what matches this text", but "what else
looks like this place". A typical use is discovering every implementation of an
interface, or every caller of a function, once `search` has found one of them.

```sh
cargo run --release -- --repo-dir ~/repos/OneLoop related src/agent/session.rs:29 --top-k 5
```

`rel` is a shorter alias, and `find-related` still works for older habits.

It embeds the seed chunk's own text and compares it by cosine similarity against
the other chunks, restricted to the seed's language; it deliberately skips the
BM25 half, the fusion and the reranking that `search` uses. The default
`--filter` is `code`. `--json` and `--timing` behave as for `search`. The
behaviour is covered by `tests/find_related.rs` on the checked-in fixture.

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
src/
  main.rs         the CLI and command dispatch
  output.rs       the text of a result, and the one-hit-per-file fold
  location.rs     the FILE:LINE a `related` call starts from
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
| `ONESEARCH_MODEL_PATH` | unset (Hub repository) | load a local model directory instead, e.g. a pinned revision |
| `ONESEARCH_PATH_TERMS` | on | index file stem and parent directory in the lexical index |
| `ONESEARCH_ALPHA` | auto | semantic/lexical blend (0.3 identifiers, 0.4 questions) |
| `ONESEARCH_MIN_CANDIDATES` | 50 | candidate depth for natural-language queries |
| `ONESEARCH_SYMBOL_CANDIDATES` | 25 | candidate depth for exact identifier queries |
| `ONESEARCH_CHUNK_CHARS` | 750 | chunk size (part of the cache identity) |
| `ONESEARCH_BM25_K1`, `ONESEARCH_BM25_B` | 1.2, 0.9 | BM25 saturation and length normalization |
| `ONESEARCH_PLAIN_EMPHASIS` | 3 | times a plain identifier is counted |
| `ONESEARCH_QUERY_TF` | on | weight query terms by their frequency |
| `ONESEARCH_METADATA_PENALTY` | on | damp launchers, build metadata and documentation in NL search |
| `ONESEARCH_PROGRESS` | on | draw an indexing progress line on stderr |
| `ONESEARCH_TIMING` | off | print cache load/save phase timings |

Booleans accept `1/true/yes` and `0/false/no`. An unrecognised value is an
error: the tool names the variable and refuses to start rather than silently
using a default. Everything here is either a default that measurement supports
or a knob that changes index identity:
`ONESEARCH_CHUNK_CHARS` rebuilds the snapshot, while `ONESEARCH_PATH_TERMS` and
`ONESEARCH_PLAIN_EMPHASIS` change which terms exist and so rebuild the stored
lexical half — once, because the rebuilt index is written back.

Four reranking boosts, an additive path boost and an approximate (`arroy`)
vector index were measured, rejected and then **deleted** rather than kept
behind switches; the reasoning is in [`docs/baseline.md`](docs/baseline.md).

## Quality, and how to check it

The retrieval baseline is a contract: frozen corpora, a stated hit rule,
recorded per-case ranks, and gates that fail a build when a judged answer ranks
lower than its record. The full contract, the current numbers, the procedure for
changing them, and what it does not measure are in
[`docs/baseline.md`](docs/baseline.md).

```sh
# the suites: `code`, `sessions`, `all` — the module name is the test filter
cargo test --test baseline -- --nocapture          # all three, with per-case metrics
cargo test --test baseline code                    # the six code corpora
cargo test --test baseline sessions                # the session logs

# regenerate the golden records after a deliberate ranking change
cargo test --test baseline -- --ignored update_baseline
```

### Where it stands

The numbers are in [`docs/baseline.md`](docs/baseline.md#current-numbers):
per-corpus cases, primary and acceptable ranks at 1 and 5, MRR, and the
symbol/natural-language split. They are computed from the golden records and
checked against them by `tests/baseline/main.rs`, so that page cannot drift from the
data — which is why this one points at it instead of repeating it. A second
hand-typed copy is a second thing to forget, and the copy that was here had.

What survives the summary: every symbol lookup puts its declaration first, every
judged answer is retrievable in the top five, and natural-language paraphrase is
the weak axis. `--nocapture` prints each case's rank and, for a miss, where it
sits in the raw semantic and lexical lists.

## Performance and the index cache

`index` and `search` refresh a snapshot of a **corpus** — a code root plus the
session-log directories it is pointed at. Unchanged files keep their chunks and
embeddings — matched on size and nanosecond mtime — and changed or deleted files
are re-chunked, re-embedded and reconciled; deleted files are dropped. `index`
prints reused/rebuilt/deleted counts, and reports how many files it could not
index — unreadable, or over the size cap — because a file that is silently
absent from every search is the worst outcome of all. The snapshot file is named by the
**corpus** — the code root and the session directories — so the same checkout
measured with different session logs gets its own file. The **configuration** is
hashed into the header instead: a changed model, chunk size or tokenizer makes
the next run discard and rebuild rather than read it.

A query that cannot return session chunks is answered from a **code-only**
corpus with its own snapshot: `--filter code`, `docs` and `config` never walk,
read or embed a session log. That is not only about latency — a session log is
appended to while a session is running, so indexing one for a question that
cannot see it would re-embed it under every keystroke — but also about ranking,
since session text sharing a lexical index depresses the IDF of every identifier
that was read or grepped in a past session. `--filter session` and `all` use the
full corpus. `index` and `clear` cover both.

The snapshot is a compact **binary** format (`codec`, magic `ONSEARCH`, trailing
BLAKE3 checksum), replaced atomically, with embeddings stored row-major in one
buffer that the in-memory index adopts. On the largest corpus measured
(169k chunks):

| | JSON (before) | binary, debug | binary, release |
|---|---:|---:|---:|
| snapshot size | 670 MB | 276 MB | 276 MB |
| read | 24.7 s | 3.6 s | 0.41 s |
| build in-memory index | 36.0 s | 3.2 s | 3.2 s |

`ONESEARCH_TIMING=1` prints those phases. The header stores a digest of the
chunker, session chunker, tokenizer and embedder source (computed by
`build.rs`), so a change to any of them discards the snapshot and rebuilds.
Avoid sharing a cache: it contains indexed source and session text — which is why it and its directory
are created owner-only (`0600`/`0700`), so the rest of the machine cannot read
the conversation a log showed to one person.

## Known limits

- Language quality is measured for TypeScript/JavaScript and Rust only; Python
  and Go are chunked but unjudged.
- Paraphrase questions are covered by 27 cases, 11 of them written for these
  suites.
- Latency is reported, not gated, and measured on one machine.
- A long-lived process exists as the `batch` command; there is no file watcher,
  so a running process does not see edits. A *session* log is worse: it is one
  file, so an appended turn re-embeds the whole log and invalidates the stored
  lexical index — `--filter session` against a live log is not a warm path
  (about 110 ms per appended line on a 387 KB log, in release).
- Ranking help for an inline test body is Rust and JS/TS only: `#[cfg(test)]`,
  `#[test]`, `#[tokio::test]` and `describe`/`it`/`test` calls are recognised;
  Python's `test_` naming is not, because the `inline-tests` corpus shows its
  declarations already outrank those neighbours.
- No OneLoop tool integration yet.

## Trial builds (repo stays private)

Testers install from the public channel repo, which holds binaries, the
installer and the skill file only — never source:

```sh
curl -fsSL https://raw.githubusercontent.com/oneness/OneSearch-dist/main/install.sh | bash
```

To cut a release:

```sh
git tag v0.1.1 && git push origin v0.1.1   # CI builds portable binaries (dist.yml)
dist/publish.sh v0.1.1                     # verify, smoke-test, publish to OneSearch-dist
```

`publish.sh --dry-run` verifies without pushing. The skill agents read ships
from `skills/onesearch/SKILL.md` — edit it here, and it is synced to the
channel on publish.
