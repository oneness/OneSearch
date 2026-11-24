# Retrieval baseline

OneSearch is measured by this baseline and nothing else. It is a **contract**,
not a leaderboard: frozen inputs, a stated hit rule, recorded per-case outcomes,
gates that fail a build, and a procedure for changing them deliberately. The
tool was *inspired* by Semble; it is no longer measured against it, and no
number here depends on another program being installed.

## How to run it

```sh
cargo test --test baseline -- --nocapture   # every corpus, with per-case metrics
cargo test --test baseline code             # the six code corpora
cargo test --test baseline sessions         # the session-log corpus
cargo test --test baseline                  # all three modules, gates only

cargo test --test baseline -- --ignored update_baseline   # regenerate the records
cargo test --release --test perf -- --ignored --nocapture # latency
```

The module name is the `cargo test` filter. No suite is pointed at a live
checkout and no environment variable selects one: the corpora are committed
copies, so a suite keeps measuring the revision it was judged on.

Each corpus has two JSON files: `tests/baseline-<corpus>.json` holds the
judgments and is the source of truth; `tests/baseline-golden-<corpus>.json`
holds the recorded ranks and is regenerated only for a deliberate, measured
change.

## The inputs

| corpus | source | frozen at | cases | kinds |
|---|---|---|---:|---|
| `hermetic` | written for these suites | — | 15 | 13 symbol, 2 natural-language |
| `rust` | OneLoop | `d266763` | 20 | 15 symbol, 5 natural-language |
| `swift-js` | OneSwitch | `fb00db9` | 23 | 17 symbol, 6 natural-language |
| `cross-platform` | OneScribe | `80e3953` | 15 | 10 symbol, 5 natural-language |
| `scheduling` | written for these suites | — | 10 | 4 symbol, 6 natural-language |
| `inline-tests` | written for these suites | — | 7 | 4 symbol, 3 natural-language |
| `sessions` | written for these suites | — | 11 | 11 session |

Each corpus is indexed on its own. Judgments in different corpora legitimately
name the same query with different answers (`Config` is a different declaration
in `rust` and `cross-platform`), so one shared index would make the suites
contradict each other. Fixtures live under `tests/fixtures`; judgments are the
`tests/baseline-<corpus>.json` files.

The embedding model is `minishlab/potion-code-16M-v2`, pinned by
`embed::MODEL_REVISION` and folded into the snapshot key. `model2vec-rs` 0.3
takes no revision argument, so the pin is enforced by pointing
`ONESEARCH_MODEL_PATH` at a local copy of that revision; without it the Hub's
current `main` is used and the pin is only a record.

## The rule

A judgment is a query plus an answer location. The location resolves to its
**full answer span** — the enclosing definition together with the documentation
comment attached to it (`search::answer`) — so a result that returns the
documented declaration is a correct answer even when it does not touch the
judged line. A hit requires the right file, the right source type (code or
session), and overlap with that span; session hits also require the right
speaker. Natural-language judgments may carry explicitly reviewed
*alternative* locations, counted in the "acceptable" metric.

Two ranks are recorded for each case: **primary** (the judged location) and
**acceptable** (primary or a reviewed alternative).

## Current numbers

Recorded at `d018ea7`, last regenerated at `ca26d7a`, and re-measured from the
golden records by `tests/baseline/main.rs` (`the_documented_numbers_are_the_recorded_ones`)
— this table and those records cannot disagree. Ranks are measured at depth 10.

| corpus | primary @1 | primary @5 | acceptable @1 | acceptable @5 | MRR |
|---|---:|---:|---:|---:|---:|
| hermetic | 14/15 | 15/15 | 14/15 | 15/15 | 0.956 |
| rust | 16/20 | 19/20 | 18/20 | 20/20 | 0.942 |
| swift-js | 21/23 | 22/23 | 22/23 | 23/23 | 0.978 |
| cross-platform | 11/15 | 14/15 | 14/15 | 15/15 | 0.967 |
| scheduling | 8/10 | 9/10 | 9/10 | 10/10 | 0.950 |
| inline-tests | 7/7 | 7/7 | 7/7 | 7/7 | 1.000 |
| sessions | 11/11 | 11/11 | 11/11 | 11/11 | 1.000 |
| **code (90)** | **77/90** | **86/90** | **84/90** | **90/90** | |

By kind: symbols are **63/63** at 1 across the code corpora; the 27
natural-language cases are 14/27 primary at 1, 23/27 primary at 5, and 27/27
acceptable at 5.

`inline-tests` measures one thing — whether a test body written in the same
words as the code it tests outranks that code. It now passes 7/7, and the case
that took it from 6/7 is worth recording because two diagnoses of it were
wrong before the third was right.

The miss was *"how is a summary row formatted for the table"*, answered at 2 by
`formatSummary` and at 1 by `interface SummaryRow`. It looked like a test-block
problem, and then like a "first declaration in the chunk" problem (`const WIDTH`
sits above the function). Neither: `name_match_multiplier` compared the
question's words to the name's components for **exact equality**, so *"formatted"*
never matched `format`, and the function earned nothing (1.000) while a type
sharing two exact nouns earned 1.125. Matching a shared prefix above three
characters — the same rule that makes `load`/`loaded` match — fixed it, and
`matching-terms` is measured as a gain, not asserted: +1 primary@1 here and +1
primary@5 on `cross-platform`, with no case worse anywhere.

Two variants were measured and rejected first, and both are worth not repeating:

- **Crediting the best-matching declaration in the chunk** rather than the first
  one. It reads like an obvious improvement and it is not: a production chunk
  that happens to *contain* a later `test_parse_header(...)` function lends that
  name to code with nothing to do with the question, and two cases regressed.
- **Relaxing the threshold** so one matching term is enough. Not tried against
  the suites, because a single common word (`search`, `load`) is exactly what
  the two-term floor exists to keep out.

The Python half never missed: `parse_header` beat its `test_`-prefixed
neighbours before any of this, so no name-prefix rule was added for it.

### Changes to the records

Three changes moved these numbers, and the per-case diff is in the golden files:

- **One query classifier, not three.** Ranking read the query class from three
  separate predicates: one for the candidate depth, one for the blend, one for
  the noise penalty. They disagreed on lowercase identifiers — `refresh`,
  `persist`, `index` are ordinary Rust, Go and C names, but only the depth
  predicate called them symbols, so they got a symbol's shallow pool with a
  question's blend. One function now decides, and casing is not part of it. No
  judged case moved: none of them queries a lowercase bare identifier, which is
  its own finding, and is why the class rule has a unit test.
- **Inline `#[cfg(test)]` chunks are damped like test files.** Rust keeps its
  tests inline, in the same vocabulary as the code they test, with no path for
  the ranking to recognise them by — so a test body competed on equal terms
  with the code a question was about. The chunker now marks the chunks it takes
  from a `#[cfg(test)]` block (including every part of a module too large to
  stay one chunk) and the noise penalty damps them at 0.3, the same weight as a
  test path. Nothing regressed: `rust` gains primary 17→19 at 5 and MRR
  0.938→0.942, `cross-platform` gains acceptable 12→13 at 1, primary 12→13 at 5
  and MRR 0.878→0.933. A chunk that mixes a marked block with ordinary code is
  not damped, because damping it would damp the code too. The snapshot format
  version is now 3: a chunk carries one more byte.
- **A declaration takes its documentation with it.** A doc comment used to
  become its own chunk, so prose sat in the code corpus competing with the code
  it describes. On this checkout that fell from 21 comment-only chunks to 6 (the
  survivors are file-level `//!` module docs, which belong to the file, and doc
  blocks longer than the chunk limit, where the cap has to win), and chunks
  carrying their documentation rose from 45 to 116. The cost is real and small:
  `where does the agent store tool registry` drops 2→6 on its primary line while
  its acceptable rank stays at 1, and `how is system prompt built` 3→4
  acceptable. It gains `how are sessions rotated` 3→2, `how are native host
  messages framed` 3→2, and `where are browser favicons cached` from unretrieved
  to 8.

## What is gated

These fail the build:

- **Symbols are top-1** in every code corpus (63/63).
- **Every judgment is retrievable in the acceptable top 5** — 90/90 code, 11/11
  sessions. This is the floor; a corpus that cannot retrieve one of its own
  answers is broken, whatever the ranking.
- **Every judged target is indexed**, primary and alternative.
- **Sessions are top-1** (their queries are exact phrases from the record).
- **No judgment ranks worse than its golden record**
  (`tests/baseline-golden-<corpus>.json`). Improvements pass and are printed.
- **Every non-blank line of every code fixture is inside some chunk**, so a
  grammar that stops being recognised fails before it moves a rank.
- **Judgments still point at real lines** holding the text they are about.

Reported, not gated: per-case ranks, per-kind splits, MRR, and the
natural-language diagnosis (where each miss sits in the raw semantic and
lexical lists).

## Changing the baseline

- **Tuning that improves ranking:** let the golden gate print the improvements,
  then regenerate the records and commit them with the change:
  `cargo test --test baseline -- --ignored update_baseline`.
- **A judgment is wrong** (moved, mislocated, missing a valid alternative):
  fix the judgment, regenerate, and say why in the commit.
- **Never edit a judgment to make a failing test pass.** A recorded rank that
  cannot be reached again is the finding.
- **A new corpus** means a directory under `tests/fixtures/code`, a
  `baseline-*.json`, a `baseline-golden-*.json`, and one `static Corpus`.

## Latency

`tests/perf.rs` reports, it does not gate — wall-clock numbers are
machine-dependent. On the OneSearch checkout itself (1357 chunks, release):

| phase | time |
|---|---:|
| model load + first encode | 105 ms |
| snapshot reload (warm process) | 6.4 ms |
| first search after build | 2.6 ms |
| warm query, median | 0.5 ms |
| warm query, p95 | 2.0 ms |

Measured on an AMD Ryzen AI 9 HX 370 w/ Radeon 890M, rustc 1.98.1, 2026-11-17.
The previous record — 78 ms / 5 ms / 3.2 ms / 0.8 ms / 3.0 ms at 1086 chunks —
was taken on an HX PRO 375, so the two are not a before-and-after: the machine
changed with the corpus. A larger checkout costs more, mostly in the snapshot
load; `os batch --timing` prints per-query milliseconds for any checkout.

## What it does not measure

- **Paraphrase breadth.** Twenty-seven natural-language cases — 11 of them
  written for these suites — is a small sample, and the axis I trust least.
- **Language coverage.** Rust, Python, TypeScript/JavaScript, Go and Swift are
  chunked; only TypeScript/JavaScript, Rust and Swift-adjacent fixtures are
  judged. Go and Python quality is unmeasured.
- **Any checkout not in the table.** There is deliberately no way to point a
  suite at an arbitrary repository.
- **Latency and memory at scale**, and session logs beyond eleven records.

## Decisions behind the defaults

Each of these was measured on the frozen suites (and, historically, on other
checkouts); the mechanism was kept or removed on the result. They are recorded
so a later reader does not re-litigate them, or re-add something already
refuted.

- **Chunking: top-level definitions, ~750 chars, line fallback.** A recursive
  AST grouping was prototyped and reverted: it improved one
  corpus's acceptable top-5 (14/15 → 15/15) but cost two corpora's acceptable
  top-1 (rust 19/20 → 17/20, cross-platform 19/20 → 18/20).
- **Chunk size 750.** A sweep to 250 chars looked like a large gain under
  span-overlap scoring, but scoring a hit only when the result contains the
  *judged declaration line* reversed it — a 250-char chunk often holds only the
  doc comment or only the body. The gain was metric sensitivity, so the size
  stays at 750.
- **BM25 `k1=1.2`, `b=0.9`, plain emphasis 3.** `b` moved from 0.75 to 0.9 and
  emphasis from 2 to 3; `k1` 1.5/2.0/3.0 were all worse.
- **Blend 0.3 symbol / 0.4 natural language.** Swept 1.0 → 0.0; 0.3 retrieves
  the most but loses top-1, 0.4 was taken because it also helped the more
  paraphrase-like cases.
- **Candidate depth 25 symbol / 50 natural language.** Raising the
  natural-language minimum from 25 to 50 improved a corpus's top-5. A deeper
  pool (200) was measured on the held-out checkout: it recovers four answers,
  but at ranks 106–180, so it changes no top-10 result and was not kept. Exact
  identifiers stay at 25, where a deeper pool lets an unrelated declaration
  outrank its definition.

- **Documentation and configuration are out of scope by default.** A question
  repeats the words of the docs that describe it, so docs win on vocabulary
  alone. Measured on a real checkout, 15 near-identical instruction `.md` files
  held 15 of the top 20 slots and pushed the correct source file to rank 29;
  excluding docs/config from the default scope moved it to rank 1 with no change
  to any frozen suite. `--filter docs|config|all` brings them back.
- **Test and peripheral paths are matched by path segment, not substring.** A
  relative path has no leading slash, so `tests/…` never matched `"/tests/"` and
  a root-level test file received no penalty at all. Matching whole segments and
  cross-language test filename patterns penalises it at 0.3, like the other
  peripheral directories.

- **A question that names a definition gets a boost for it.** Topic terms of a
  natural-language question (stopwords removed) that appear in the enclosing
  declaration's *name* multiply the score by `1 + 0.25 * matched/terms`, and only
  when at least two terms match. On a real checkout, a question naming what a
  function does ranked a docstring-heavy sibling above it; the boost moved the
  named function to rank 1 and lifted one swift-js case (primary 19→20), at the
  cost of one rust alternative slipping 2→3 while its judged primary rose from
  unranked to 7. It fires rarely: on one of four spot-check queries.

  It only fires from a **callable** declaration. Crediting a `struct`, `class` or
  `interface` too was measured: neutral on all six corpora, and wrong in shape —
  a type named like the question reached rank 1 for *"how is a summary row
  formatted for the table"*, ahead of the function that formats it, purely
  because it shared two exact nouns. Restricting the boost to callables left
  every recorded rank untouched and moved that type from 2nd to 3rd on the
  `inline-tests` fixture, widening the winner's margin from 4 points to 13.

- **Query term-frequency weighting and the launch/config metadata penalty are
  on**, and the penalty extends to documentation extensions (`md`, `mdx`,
  `rst`, `adoc`, `txt`, `org`): documentation repeats a question's vocabulary
  and was winning natural-language questions over the code being described.
- **The definition boost is case-sensitive and prefers exported declarations**,
  so a helper named `tool_result` is not a definition of `ToolResult`, and a
  private twin does not outrank the exported one.
- **Four reranking boosts (file coherence, file-stem, embedded-symbol,
  signature) and an additive path boost were removed**, not switched off. File
  coherence was the worst offender (top-1 62 → 86 on one checkout once it was
  gone); the mechanism was deleted with its switches.
- **The approximate vector index was removed.** An `arroy` (Annoy-style over
  LMDB) index matched exact cosine on recall (500/500 recall@25) but was slower
  than the linear scan at every size tried, so it and its three dependencies
  were deleted rather than kept behind a flag.
- **Persistence is a purpose-built binary snapshot**, not `rkyv` or JSON:
  670 MB → 276 MB and a 61 s → 3.6 s warm load on the largest corpus measured.
  The cache key hashes the chunker, session chunker and embedder source
  (`build.rs`), so a change to any of them discards every snapshot.
- **Sessions index every record kind, at three different resolutions.** Kept
  whole: `User` and `Assistant` prose. Kept as a target only: `ToolCall`, which
  records the tool name and the `path`/`command`/`query` it was aimed at;
  `write.content` and `edit.old_text`/`new_text` are dropped because they are
  file bodies the code index already holds with syntax boundaries, and indexing
  them measured at 1.25 M characters — 2.4× the `User` + `Assistant` prose of the
  same logs. Kept as head (400) and tail (400): `ToolResult`, because a command's
  verdict is at the end of its output, and a head-only cap drops it. Skipped: a
  successful `read` result, but only when the file it names sits inside the code
  root — the read path comes from the call, which is remembered for the length of
  the log, so a read of a file outside the repository keeps its text — and
  `Assistant.reasoning_content` (a quarter of a log's bytes, and a
  scratchpad rather than a record of what happened). Measured on one machine's
  logs: prose alone was 1,611 chunks, indexing every byte was about 15× that
  (24,408), and this rule is 4.8× (7,754) — so it keeps what a log can answer
  without the log becoming the whole index. It is still the larger half of a
  full snapshot, roughly six times the code corpus beside it (7,754 against
  1,199), which is the other reason a query that cannot return sessions is
  answered from a corpus that has none.
  Text output folds one hit per file, except for a session log, where the record
  is the unit: a run is one file, so folding by path would let a whole run answer
  only one question in a result list.
- **A query that cannot return session chunks is answered from a code-only
  corpus.** `--filter code|docs|config` gets its own snapshot keyed without the
  session directories. Beyond latency — an active session log is appended to
  between queries, so re-embedding it for a question that cannot see it is pure
  cost — the code and session chunks previously shared one BM25 index, where
  `document_frequency` and `average` are computed before `Filter::allows` runs.
  Session text therefore depressed the IDF of every identifier that had been
  read or grepped in a past session, silently changing code ranking. Splitting
  the corpus removes that coupling and the session vectors from the scan.
