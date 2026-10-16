# OneSearch TODO

## Plan status

What the original phase plan asked for, against what exists. The measured
history — every number, and what was reverted — is in
[`docs/measurement-log.md`](docs/measurement-log.md); this file is the work list.

The original phase plan, updated to what is actually implemented. The measured
history of how each number was reached is in the log below.

### Phase 1: Core code search — implemented
- [x] Tree-sitter chunking (`src/search/chunking/`): language detection by
  extension, top-level definition grouping, ~750 chars, line-based fallback.
  Semble's *recursive* grouping was prototyped and reverted (it cost more than
  it gained on the suites).
- [x] Embeddings: `minishlab/potion-code-16M-v2` via `model2vec-rs`, 256 dims.
  Vector parity with Semble's Python path confirmed (cosine >= 0.9999999).
- [x] Lexical: own BM25 with identifier-aware tokenization
  (`camelCase`/`snake_case`/`CONSTANT_CASE`), interned terms, tuned `b` and
  identifier emphasis. The `bm25` crate is not used.
- [x] Hybrid search: exact cosine + BM25, RRF fusion, adaptive alpha swept to
  0.3 (identifiers) / 0.4 (questions).
- [x] Reranking: definition boost for exact identifiers, plus path penalties.
  Four other boosts were implemented, measured harmful and removed (log).
- [x] ~~Optional ANN~~ implemented with `arroy`, measured (500/500 recall@25,
  same answers, slower than the linear scan at every size) and **removed** along
  with its switch and three dependencies. See the log for the numbers and what
  re-adding would take.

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
- [x] JSONL session chunking: user and assistant text only, tool calls and
  results skipped, original line numbers preserved.
- [x] Unified index: `code/` and `session/` path prefixes, one search call,
  filter by source type.

### find-related (Semble parity) — implemented
- [x] `SearchIndex::find_related` + `resolve_chunk`: embed the seed chunk,
  rank the other chunks by cosine, drop the seed, restrict to its language.
  Mirrors Semble 0.6.1's `find_related`; no BM25, fusion or reranking.
- [x] CLI `find-related <FILE_PATH> <LINE>` (`--top-k`, `--filter`, `--json`,
  `--timing`).
- [x] Hermetic fixture and judgments (`tests/fixtures/find-related`,
  `tests/find-related-fixtures.json`) plus `scripts/compare_find_related.py`.
  Coverage parity with Semble on the fixture (5/5 expectations met by both);
  numbers and the one chunk-granularity difference are in the log.

### Phase 4: OneLoop tool integration — not started
- [ ] `SearchTool` implementing OneLoop's `Tool` trait, registered in
  `ToolRegistry::with_builtin_tools()`.
- [ ] Keep one `SearchIndex` alive for the session and refresh it on change.
- [ ] Config: cache directory (exists), max file size, per-language enable.

## Future: source-grounded project memory (explore)

Goal: evolve session/code search into durable, trustworthy project memory without
silently treating model-generated summaries as facts. This is a design direction,
not an implementation commitment; revisit after the search/tool integration work.

- [ ] Start with manually saved, reviewed memories; keep drafts distinct from
  approved memories. Possible kinds: decisions, preferences, procedures, and
  unresolved questions.
- [ ] Store each memory's scope (project/workspace), status, timestamps, and
  explicit links to supporting source files or exact session turns.
- [ ] Search reviewed memories alongside source passages using the existing
  hybrid BM25 + semantic retrieval. Label result types and return citations;
  preserve the distinction between a memory and its evidence.
- [ ] Make memory inspection, correction, rejection, and deletion straightforward;
  define privacy and deletion propagation for derived/indexed data.
- [ ] Later, consider supersession/history, valid-time vs recorded-time, and
  code-linked freshness. Begin with a stale/review-needed flag rather than
  pretending to automatically establish whether a code change invalidates a claim.
- [ ] If adding model-generated memory proposals, keep them as drafts requiring
  review. Do not imply that a citation proves semantic entailment.

**Suggested first milestone:** a small manual-memory workflow with source links,
project scope, hybrid search, and citations back to the original source/session
turn. Measure usefulness and trust before adding automated extraction or temporal
reasoning.

**Reference:** Graphicle-AI/graphicle, inspected from its GitHub repository in
this conversation: `crates/graphicle/STRUCTURED_MEMORY.md`,
`crates/graphicle/TEMPORAL_HISTORY.md`, `crates/graphicle-memory/README.md`, and
`crates/graphicle-memory/src/{ingest,retrieval,recall,packing,lifecycle,temporal,cache}.rs`.
Useful ideas to evaluate—not copy wholesale—include reviewed, source-backed notes,
explicit time/revision semantics, eligibility checks before ranking, and code-linked
freshness. Graphicle's docs also explicitly caveat that structured metadata is
caller-supplied and citations do not constitute entailment verification.

## Current state

- Suites: `oneloop`, `oneswitch` (Swift + GJS), `voicetotext`, `sessions`
  (hand-built), plus a mechanically derived benchmark buildable for any
  checkout. Nothing here refers to a private repository.
- Symbol declarations rank first across all suites (42/42).
- Public head-to-heads: `microsoft/vscode` at `18ab3d9c` (300 judgments, 288
  TypeScript): lenient 289 retrieved / 179 top-1 / MRR 0.747, strict 235 / 125 /
  0.686; on a 75-judgment subsample against Semble, 73/43/0.720 vs 60/26/0.602
  (span-overlap) and 53/26/0.667 vs 47/23/0.658 (declaration-line).
  `tauri-apps/tauri` at `9c94eef` (300 judgments, 90% Rust): 273/171/247/0.743
  vs Semble's 240/114/211/0.640. Private TypeScript monorepos agree in
  direction.
- Warm in-process query: ~18 ms median, ~19 ms p95 (`batch`).

## Next

1. ~~Measure on a public, multi-language repository.~~ Done on tauri — see the
   README table. Next: a repository whose TypeScript share is larger (tauri is
   90% Rust), since the TS numbers there were the weakest and might indicate the
   tuning favours Rust naming. Also worth adding: a Go codebase, which needs a
   Go declaration pattern in the judgment builder.
2. **Firm up the paraphrase axis**: author ~40 questions that are *not* derived
   from doc comments, on an untuned repository. This is the axis with the least
   evidence and the one closest to how a person or agent actually asks.
3. **Phase 4 (open decision): OneLoop tool integration** — a `SearchTool`
   implementing OneLoop's `Tool` trait, holding one index for the session. The
   `batch` command already proves the in-process shape (~18 ms/query vs ~790 ms
   per process), so the work is the trait, config plumbing, and deciding how
   index refresh interacts with the agent loop. File watching would follow.
4. Language coverage: the chunker supports Rust, Python, TypeScript/JavaScript
   and Go, but only TypeScript has been measured. Swift is not supported, which
   is why the OneSwitch suite is limited to its JavaScript and shell scripts.
