# OneSearch TODO

## Plan status

What the original phase plan asked for, against what exists. The retrieval
baseline — the frozen corpora, the numbers, and what was measured and reverted —
is in [`docs/baseline.md`](docs/baseline.md); this file is the work list.

### Phase 1: Core code search — implemented
- [x] Tree-sitter chunking (`src/search/chunking/`): language detection by
  extension, top-level definition grouping, ~750 chars, line-based fallback.
  A recursive AST grouping was prototyped and reverted: it improved one corpus's
  acceptable top-5 but cost two corpora's acceptable top-1.
- [x] Embeddings: `minishlab/potion-code-16M-v2` via `model2vec-rs`, 256 dims,
  pinned by revision (`embed::MODEL_REVISION`).
- [x] Lexical: own BM25 with identifier-aware tokenization
  (`camelCase`/`snake_case`/`CONSTANT_CASE`), interned terms, tuned `b` and
  identifier emphasis. The `bm25` crate is not used.
- [x] Hybrid search: exact cosine + BM25, RRF fusion, adaptive alpha swept to
  0.3 (identifiers) / 0.4 (questions).
- [x] Reranking: definition boost for exact identifiers, plus path penalties.
  Four other boosts were implemented, measured harmful and removed
  ([`docs/baseline.md`](docs/baseline.md)).
- [x] ~~Optional ANN~~ implemented with `arroy`, measured (500/500 recall@25,
  same answers, slower than the linear scan at every size) and **removed** along
  with its switch and three dependencies. See [`docs/baseline.md`](docs/baseline.md)
  for what re-adding would take.

### Phase 2: Persistence + incremental — implemented
- [x] Per-file manifest of size + nanosecond mtime inside the snapshot.
- [x] Compact binary snapshot (`src/search/index/codec.rs`, magic `OSNAP001`,
  checksum, atomic rename) rather than rkyv; 670 MB -> 276 MB, warm load
  61 s -> 3.6 s (release).
- [x] Incremental refresh: unchanged files reuse chunks and embeddings; changed
  files are re-chunked and re-embedded; deleted files are dropped. BM25 and the
  vector index are rebuilt in memory from the snapshot rather than updated
  incrementally.
- [x] Config changes invalidate the snapshot via a hash in its header.
- [ ] File watcher / long-lived process (a `batch` command already loads once).

### Phase 3: Session search — implemented
- [x] JSONL session chunking: every record kind, at three resolutions — prose
  whole, `ToolCall` as name plus target (bodies dropped), `ToolResult` as head
  and tail (the verdict is at the end). A successful `read` result and
  `reasoning_content` are skipped. Original line numbers preserved.
- [x] A query that cannot return session chunks is answered from a code-only
  corpus and snapshot, so an active session log is never re-embedded for it and
  session text cannot depress code IDF.
- [x] Unified index: `code/` and `session/` path prefixes, one search call,
  filter by source type.

### related — implemented
- [x] `SearchIndex::find_related` + `resolve_chunk`: embed the seed chunk,
  rank the other chunks by cosine, drop the seed, restrict to its language.
  No BM25, fusion or reranking.
- [x] CLI `related <FILE:LINE>` (`--top-k`, `--filter`, `--json`, `rel` alias;
  `--timing`).
- [x] Hermetic fixture and judgments (`tests/fixtures/find-related`,
  `tests/find-related-fixtures.json`) exercised by `tests/find_related.rs`.

### Phase 4: OneLoop tool integration — not started
- [ ] `SearchTool` implementing OneLoop's `Tool` trait, registered in
  `ToolRegistry::with_builtin_tools()`.
- [ ] Keep one `SearchIndex` alive for the session and refresh it on change.
- [ ] Config: cache directory (exists), max file size, per-language enable.

### Phase 5: Project memory — designed, not started

The design lives in [`docs/project-memory-plan.md`](docs/project-memory-plan.md);
it supersedes the exploratory sketch that used to sit here. The short version:
one warm index is L2 and the context window is L1, and what is missing is the
MMU policy between them. A memory is always a **hint to re-check, never a fact**,
and memory is a **separate pool** — never ranked alongside code.

- [ ] **M0 — manual memory.** Hand-authored records with front-matter, indexed as
  a third `SourceType::Memory` by the existing pipeline; `--filter memory`; a
  scope/status predicate. Written by an explicit command — a `memory` CLI
  subcommand first, a `/memory` command if OneLoop integration lands. **No
  automatic trigger, no model extraction.**
- [ ] M1 — read path: fault detector, budgeted packer, citations; measure tokens
  spent against task success.
- [ ] M2 — freshness flags (reusing the existing size + mtime manifest) and
  supersession.
- [ ] M3 — asynchronous write path: an automatic trigger producing **drafts**
  only. The trigger is undecided; candidates are in the plan doc, §5.8.
- [ ] M4 — review workflow: inspect / correct / reject / delete, plus deletion
  propagation for derived and indexed data.

Start manual; automate only after it is measured. Do not imply that a citation
proves semantic entailment.

## Current state

- Suites: three modules (`code`, `sessions`, `all`) over five checked-in
  corpora (`hermetic`, `rust`, `swift-js`, `cross-platform`, `sessions`). The
  module name is the `cargo test` filter; no suite is measured against a live
  checkout and no environment variable selects one. Suites are named after the
  corpus they judge, not the checkout they were authored on, and the corpora are
  committed copies, so the suites need nothing outside this repository.
- Baseline (`docs/baseline.md`): symbols 55/55 at 1, every judged answer
  retrievable in the top 5 (73/73 code, 11/11 sessions, three of them a tool
  call or a tool result). Per-case ranks are gated
  against `tests/baseline-golden-*.json`.
- Natural language is the weakest axis: 18 cases, 5 primary at 1.
- Warm in-process query on this checkout (1086 chunks, release): ~0.8 ms median,
  ~3 ms p95 (`tests/perf.rs`). Larger checkouts cost more; `batch --timing`
  reports per query.

## Next

1. **Firm up the paraphrase axis**: author ~40 questions that are *not* derived
   from doc comments, on a repository the tuning was not fitted to. This is the
   axis with the least evidence and the one closest to how a person or agent
   actually asks.
2. **Phase 4 (open decision): OneLoop tool integration** — a `SearchTool`
   implementing OneLoop's `Tool` trait, holding one index for the session. The
   `batch` command already proves the in-process shape, so the work is the
   trait, config plumbing, and deciding how index refresh interacts with the
   agent loop. File watching would follow.
3. Language coverage: the chunker and answer-span resolver support Rust, Python,
   TypeScript/JavaScript, Go and Swift, but only TypeScript/JavaScript, Rust and
   Swift have judgments. Python and Go are chunked but unjudged.
