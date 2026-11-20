# Mental model — how OneSearch works

One page, end to end: what the index holds, how a query is answered, and where
the cost is. It is not the contract (`docs/baseline.md` is) and not the plan
(`TODO.md`, `docs/project-memory-plan.md` are); it is the shape those documents
assume a reader already has.

**This file is verified, not trusted.** The blocks marked `gated` are
regenerated from the code by `tests/mental_model.rs`, so a change that moves a
number, adds or removes a module, or changes a score multiplier fails the build
until this page says the same thing. Prose outside those blocks is on the author:
change behaviour, update the sentence in the same commit.

## The shape

One Rust binary and no Python, plus `git ls-files` at index time. Two corpora (code, sessions)
feed two retrievers (BM25, exact cosine) whose ranks are fused by one ranker and
multiplied by a few boosts. A **snapshot** on disk *is* the index; a process
loads it, answers queries in milliseconds, and never re-walks the tree.

```
walk ─▶ chunk ─▶ embed ──┐
                         ├─▶ snapshot (.osb) ─▶ in-memory index ─▶ query ─▶ fuse ─▶ boost ─▶ fold ─▶ print
walk ─▶ chunk ─▶ BM25 ───┘
```

The invariants worth holding on to:

- **Chunk `i` is BM25 document `i` is vector row `i`.** Every stage is built from
  the same ordered map of file → chunks, so a rank from either half names the
  same chunk. Anything that reorders one of them silently corrupts retrieval.
- **The snapshot is derived and disposable.** It is keyed by the corpus and by
  the configuration, so deleting it costs a rebuild and nothing else.
- **Ranking is relative, not calibrated.** `--explain` prints every term that
  made a score; the score itself means nothing on its own.

## Modules

First token of each line is the path; the gate insists the set matches
`src/search/` exactly, so a new module has to be described here.

```
<!-- gated:modules -->
src/search/mod.rs               the module list: nothing else lives here
src/search/types.rs             Chunk, SearchResult, ScoreBreakdown, SourceType, MatchType
src/search/config.rs            every tunable, read once at startup into one Config
src/search/content.rs           path extension → Kind (code | docs | config)
src/search/filter.rs            what a query may return, and whether sessions are needed at all
src/search/chunking/mod.rs      chunk size, the reusable Chunker, line spans, the documentation block
src/search/chunking/tree_sitter.rs  grammar table and top-level-boundary chunking
src/search/chunking/line_fallback.rs  byte-safe line chunking for everything else
src/search/embed/mod.rs         Model2Vec wrapper: model name, revision pin, encode
src/search/answer.rs            judged line → full answer span (test rule, not runtime)
src/search/index/mod.rs         SearchIndex: add_chunks, candidates, search_explained, find_related
src/search/index/lexical.rs     corpus to BM25: the parallel split, serial build, path terms
src/search/index/bm25.rs        BM25 over interned terms, storable and mergeable
src/search/index/bm25/tokenize.rs  identifier-aware tokenizer; its output is what a snapshot stores
src/search/index/vectors.rs     flat row-major buffer, exact cosine scan
src/search/index/parallel.rs    the one spawn-join over every core: worker count, ordered results
src/search/index/codec.rs       the binary snapshot format: encode/decode
src/search/index/entry_key.rs   tagged snapshot key: code path or session name; path containment
src/search/index/codec/io.rs    the snapshot as a file: atomic write, owner-only mode
src/search/index/persist/mod.rs      the refresh: reuse, rebuild, restore, write, search
src/search/index/persist/build.rs    the per-file half: walk, reuse, read, chunk, embed
src/search/index/persist/corpus.rs    the Corpus a snapshot describes
src/search/index/persist/snapshot.rs  cache identity, snapshot location, clear
src/search/index/code.rs        `git ls-files` walk, `.oneloop` skip, the code corpus
src/search/index/session.rs     OneLoop JSONL → session chunks, per-record-kind resolution
src/search/ranking/mod.rs       RRF constant, alpha, symbol-vs-question classification
src/search/ranking/fusion.rs    RRF fusion of the two halves, boosts, and the final order
src/search/ranking/boosting.rs  exact-symbol scan, definition boost, name-match boost
src/search/ranking/penalties.rs path penalty, metadata penalty
<!-- /gated:modules -->

Outside `src/search/`: `src/main.rs` is the CLI and the command dispatch,
`src/output.rs` the one-hit-per-file fold, the score scale and the text of a
result, `src/location.rs` the `FILE:LINE` a `related` call starts from,
`src/progress.rs` the indexing bar, `src/timing.rs` the `ONESEARCH_TIMING`
phases, `build.rs` the digest of the sources that determine stored chunks and
embeddings.

## The numbers, as gated

```
<!-- gated:numbers -->
code chunk chars 750
session chunk chars 500
embedding dimensions 256
embedding model minishlab/potion-code-16M-v2
snapshot magic ONSEARCH
snapshot format version 4
rrf k 60
alpha symbol 0.3
alpha natural language 0.4
candidates natural language 50
candidates symbol 25
bm25 k1 1.2
bm25 b 0.9
plain identifier emphasis 3
max file bytes 1048576
<!-- /gated:numbers -->
```

Why each of those is what it is belongs in `docs/baseline.md`; this page only has
to agree with the code.

## Indexing

- **Walk.** `git ls-files --cached -z` for tracked files only, `.oneloop/`
  skipped (it holds sessions and caches, never source), files over the size cap
  and symlinks skipped, paths sorted. A symlink is tracked as a link, not as the
  bytes at its target: following one would index files outside the checkout
  under the link's path. Skipped files are counted in the `index` summary.
  Untracked and ignored files are invisible: this is a search over the
  repository, not over the directory.
- **Reuse.** A file's key is its repository-relative path; its version is
  `(size, mtime_ns)`. Unchanged files keep their chunks, their vectors and their
  position. Changed files are re-chunked and re-embedded; keys that disappear
  from the walk are dropped, and their count is reported as `deleted`.
- **Unreadable files** (binary, non-UTF-8) are stored as an *empty* entry, so the
  next run reuses them instead of re-reading them forever.
- **Snapshot** (`index/codec.rs`). Length-prefixed little-endian: magic, format
  version, configuration hash, root, then one record per file (key, size, mtime,
  chunks, embeddings), then a BLAKE3 checksum over the body. Written atomically.
  `Chunk.file_path` is not stored: it always equals the tagged key's path.
  A key is `Code(path)` or `Session(name)`, written as a one-byte tag: a tracked
  `session/` directory is code, never a session. Session names must be unique
  across the configured directories; a collision is an error, not an overwrite.
  Embeddings are one
  flat row-major `f32` buffer per file, adopted by the in-memory index without a
  copy.
- **Cache identity**, two layers. The *filename* is `blake3(corpus identity).osb`
  in `~/.cache/onesearch` (corpus = code root + session directories, absolute,
  sessions sorted). The *header* records a configuration hash: the digest of
  `src/search/chunking`, `src/search/embed`, `src/search/index/bm25` and
  `src/search/index/session.rs` computed at build time, plus the model identity,
  the model path, and the code chunk size. Either mismatch discards the
  snapshot; neither is a failure, it is a cold index. The tokenizer is in the
  digest because the stored postings *are* its output — the policy string
  records its parameters, not its behaviour.
- **Lexical reuse is stricter** than file reuse. The stored BM25 index is
  restored only when no file was rebuilt, deleted or unreadable, the stored
  document count matches the chunk count, and the stored *policy* string
  (`path_terms`, `plain_emphasis`) matches. Path terms and emphasis change which
  terms exist, so they cannot be recovered from the chunks; the rest of the BM25
  parameters affect scoring only and may change freely. A rebuild is written
  back, so changing a policy costs one start rather than every start.
- **Parallelism** goes through one helper, `index/parallel.rs`, which spawns every
  worker before joining any (spawning and joining in one step runs them one at a
  time, measured three times slower than a single thread) and returns results in
  the order given. A panicking worker is an error, not a silent serial retry.
  Read+chunk uses every core (one tree-sitter parser per thread); embedding at
  most 8, because the encoder is already parallel inside each call and the two
  pools contend; BM25 is built as up to 8 contiguous, chunk-count-balanced ranges
  and merged with term ids remapped, which keeps byte output deterministic.
  Contiguity matters: document ids are offset by the parts before them.

## Chunking and language support

- tree-sitter, **top-level declarations only**. Child nodes whose kind is a
  definition/declaration boundary cut the file; a declaration also takes the
  comment, attribute or decorator block immediately above it, so a doc comment
  is read with the declaration it documents instead of ranking as prose in the
  code corpus; adjacent groups are merged while
  they fit under the code chunk size; a single definition larger than the limit
  falls back to line chunks; an extension with no grammar goes straight to the
  line fallback. Line spans are exact in every path, and a non-blank line is
  always inside some chunk (the baseline gates that). Two exceptions survive, by
  design: a file-level `//!` block belongs to the file rather than to a
  declaration, and a documentation block longer than the chunk size cannot be
  kept whole.
- A chunk taken from a `#[cfg(test)]` block — or from a function marked
  `#[test]` or `#[tokio::test]` — is **marked as a test** (one byte in the
  snapshot), because Rust keeps its tests inline and a test body is written in
  the same words as the code it tests. A JavaScript or TypeScript
  `describe(...)`/`it(...)`/`test(...)` call is a boundary of its own for the
  same reason — an expression statement the declaration walk never cut at, so
  the block's prose used to sit inside the production chunk above it. Python's
  `test_` naming is not recognised: its declarations already outrank those
  neighbours in the `inline-tests` corpus, so a name rule would be a guess. The ranking damps a marked chunk at
  0.3, the same weight as a test path, for questions and symbol lookups alike.
  A chunk that mixes a marked block with ordinary code is not marked.
- **Grammars:** Rust, Python, JavaScript (`js`, `mjs`, `cjs`, `jsx`), TypeScript
  (`ts`, `tsx`), Go, Swift. The JavaScript grammar parses JSX; TSX needs its own
  because the TypeScript grammar does not handle it. Everything else — Elisp, C, Java, Ruby, shell, Markdown — is
  line-chunked: searchable, but without declaration boundaries.
- The declaration-name parser used by the boosts covers a wider extension list
  than the grammars, so an Elisp `defun` can still be recognised as a definition.
- **Kind** (code / docs / config) comes from the extension, in `content.rs`, or
  from the name when a file has none — `LICENSE` is prose and a `Makefile` is
  build metadata, while anything unnamed stays code because most extensionless
  files that matter are scripts. It decides the `--filter`, nothing else. The
  ranking has its own, deliberately different list: stylesheets and images are
  code for filtering and noise for a question about behaviour.

## Embeddings

- Model2Vec **static** embeddings from `minishlab/potion-code-16M-v2`, 256
  dimensions, loaded once per process into a `OnceLock`. No transformer runs at
  query time; encoding is a table lookup and an average, which is why a warm
  query is milliseconds.
- The revision is pinned as a constant, and `ONESEARCH_MODEL_PATH` is the only
  way to actually enforce that pin: `model2vec-rs` takes no revision argument, so
  a Hub load means whatever `main` points at today.
- Embeddings are of `chunk.content` only — never the path terms, never a
  rewritten query. Retrieval is an **exact cosine linear scan** over the whole
  buffer; an approximate index was built, measured slower at equal recall, and
  deleted.
- One 256-length check per vector on the way in, so a model swap cannot silently
  store a different width.

## Lexical

- Identifier-aware tokenizer: each identifier is emitted whole **and** split into
  snake_case and camelCase components; a word with no separator and no case
  boundary is emitted `plain_emphasis` times, which is the deliberate weight on
  whole-identifier matches. Terms are interned to dense ids, so indexing does not
  allocate one `String` per token.
- BM25 with `k1`, `b`, query term-frequency weighting on by default.
- **Path terms** are appended for code chunks only — file stem twice plus the
  parent directory — and never for sessions, and never to the embedded text.
- Indexing runs the same tokenizer over the query, so query and document agree on
  what a token is. That is also why the tokenizer is part of the snapshot's
  identity.

## The query path

Two functions: `SearchIndex::candidates` fetches the two ranked halves, and
`SearchIndex::search_explained` fuses them into a ranking. Steps 1–4 are the
first, 5–8 the second — one implementation of each, so the diagnostic that
prints raw ranks reads the same halves a query does.

1. Encode the query once.
2. Semantic candidates by cosine, with the filter applied **inside** the scan: a
   rejected row costs a predicate call and not a dot product, and the filter
   selects from its own candidates rather than spending slots on the corpus's.
3. Lexical candidates the same way.
4. Truncate both to the candidate depth, from `candidate_depth`: deeper for a
   question, shallower for an exact identifier, because a deep pool lets an
   unrelated declaration outrank the definition — and never shallower than the
   caller asked for, because text output folds repeats of a file away and a pool
   smaller than the request under-delivers silently.
5. Fuse by reciprocal rank: `weight / (RRF_K + rank)`, with `alpha` as the
   semantic share and `1 - alpha` the lexical share. The two halves are weighted
   per query class, not per query.
6. A bare identifier also triggers a **declaration scan**: any chunk whose
   declaration line names it is admitted at the rank-1 scale
   (`(1 - alpha) / (RRF_K + 1)`) even when it reached neither candidate list.
   This is a synthetic candidate, not a lexical rank, and it is labelled
   `exact_definition` in the breakdown.
7. Multiply: `definition` (3.0 exported, 2.0 private, case-sensitive on the
   identifier, so `tool_result` is not `ToolResult`), `name` (a question that
   names the declaration: `1 + 0.25 × matched/terms`, only with at least two
   topic terms, and only from a *callable* declaration — a type or an extension
   answers "what is it", not "how does it work", and a `struct` sharing two
   nouns with a question was outranking the function that did the work), `noise` (0.3 for tests, fixtures, stories, examples, vendor and
   build output; a further ×0.5 for documentation and configuration extensions —
   the last two apply to multi-word questions only, never to symbol lookups and
   never to sessions).
8. Sort by score, tie-break on path then line, truncate to `top_k`.

`alpha`, both candidate depths and the RRF constant are in the gated table above;
`ONESEARCH_ALPHA` overrides the blend for measurement.

## Corpora and filters

- `--filter` is `code` (default), `docs`, `config`, `session`, `all`. Docs and
  config are out of default scope on purpose: they repeat a question's
  vocabulary, win on words alone, and are not what a question about behaviour is
  asking for.
- A query that cannot return session chunks (`code`, `docs`, `config`) is
  answered from a **code-only corpus with its own snapshot**. Two reasons, both
  load-bearing: an active session log is appended to between queries, so indexing
  it for a query that cannot see it is pure cost; and sharing one BM25 index let
  session text depress the IDF of every identifier that had ever been read or
  grepped in a past session, changing code ranking silently.
- `index` and `clear` cover both variants, because they are about the cache
  rather than about one query.

## Sessions

- `*.jsonl` in the session directory, sorted; one chunk per record, cut at the
  session chunk size; the original line number is kept, so `path:line` points at
  the record. Every chunk opens with its speaker (`User:`, `Assistant:`,
  `ToolCall:`, `ToolResult`, `ToolResult (error)`), because a chunk is read on
  its own, out of a ranked list.
- Resolution differs by record kind: **prose** is kept whole; a **tool call** is
  reduced to the tool name plus its target (`path`, `command`, `query`,
  `expression`, `name`), so file bodies in `write.content` and `edit.old_text`
  are dropped; a **tool result** keeps 400 characters of head and 400 of tail,
  because a command's verdict lands at the end.
- Dropped entirely: `Assistant.reasoning_content` (a scratchpad, and a large
  share of the bytes) and a successful `read` result whose path resolves inside
  the code root — the call record survives, the body is a copy of something the
  code corpus may already hold. A read outside the root, a failed read, and a
  corpus with no code all keep their text.
- Folding is per **file** for code but per **file:line** for sessions: a day is
  one file, so folding by path would let a whole run answer only one question.
- Session text can contain private conversation. Review before sharing a result.

## The CLI

`search` (one query), `batch` (one query per stdin line, one model load — the
in-process shape), `related|rel|find-related FILE:LINE`, `index`, `clear
[--all] [--dry-run]`. Flags: `-k/--top-k`, `--explain`, `--json`, `--all-chunks`,
`--timing`. A command is always required, so a bare word is a usage error rather
than a search, which is what lets `clear` and `index` exist without stealing the
word.

Output asks for three times as many hits as wanted and keeps the best chunk of
each file, because a file's second chunk is usually a sibling of its first; that
headroom is why text output and `--json` can differ in length.

`related` inverts the question: it resolves `FILE:LINE` to the chunk containing
it, embeds that chunk's own text, and returns its cosine neighbours restricted to
the same language. No BM25, no fusion, no boosts — the caller already knows where
it is and wants what looks like there.

## Quality, and what it does not cover

Frozen fixture corpora, hand-reviewed judgments, and **golden rank records**: a
build fails if any judged answer ranks worse than recorded. A judged line
resolves to its full answer span (enclosing definition plus the doc comment
attached to it) through `answer.rs`, so the rule is one rule for every suite.
Current standing, the procedure for changing it, and what it does not measure are
in `docs/baseline.md`. The short version: symbols are effectively solved, and
natural-language paraphrase is the weak axis.

## Where the cost is

The list to start from when optimising, most expensive first:

- **Cold start** is dominated by the snapshot read, then by restoring or
  rebuilding BM25, then by adopting the vectors. Warm queries never touch it.
- **The cosine scan is one dot product per allowed row**, 256 multiply-adds
  each: that arithmetic *is* the 105 ms at 351k chunks, not the ranking around
  it. The top `k` comes from a partial selection, so no query sorts the corpus.
- **A filter is now cheaper than no filter**, not dearer: a rejected row skips
  its dot product. Rejecting 90% of a 200k-row corpus measured 3.1 ms against
  24.1 ms unfiltered. The corpus split still earns its keep — it keeps session
  vectors out of the code corpus's scan and its IDF.
- **Per-query allocations**: a `Vec` of every score in the vector scan, a
  `HashMap` of scores in BM25, and a `Chunk` clone per returned hit.
- **No file watcher.** `batch` reuses one index and sees no edits; every fresh
  process re-stats every tracked file, so warm-start cost scales with file count,
  not with corpus size.
- **A session log is re-embedded and re-tokenized whole when it grows.** Files are
  the reuse unit, and appending a record changes the file, so one appended turn
  re-embeds the whole log and invalidates the stored BM25 index for the entire
  corpus (the restore requires that no file was rebuilt). On a 387 KB log that
  measured 80 ms of embedding and 26 ms of re-tokenizing per appended line, in
  release — which is why `--filter session` against a live log is not a warm
  path, and why the `code` filter does not touch logs at all. Per-record reuse is
  the fix, and it is a change to the cache format, not a tuning knob.
