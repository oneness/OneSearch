# OneSearch TODO

## Phase 1: Core Code Search (Week 1-2)
- [ ] **Tree-sitter chunking**: Port Semble's `chunking/core.py` → `chunking/tree_sitter.rs`
  - [ ] `ChunkBoundary { start, end }` byte offsets → merge adjacent up to ~750 chars
  - [ ] Language detection from extension → `tree-sitter-*` parser
  - [ ] Fallback to line-based chunking for unsupported languages
- [ ] **Embeddings**: `model2vec-rs::StaticModel::from_pretrained("minishlab/potion-code-16M-v2")`
  - [ ] Batch encode `Vec<Chunk>` → `Vec<Vec<f32>>` (dim=256)
- [ ] **ANN Index**: `arroy::AnnIndex::new(256, Metric::Cosine)` → `add_items()` + `save_mmap()/load_mmap()`
- [ ] **BM25**: `bm25::BM25::new()` → `add_document(chunk_id, tokens)` + `get_scores(query_tokens)`
  - [ ] **Critical**: Port Semble's `tokenize()` exactly — splits `camelCase`, `snake_case`, `CONSTANT_CASE`
- [ ] **Hybrid Search**:
  - [ ] Semantic: ANN `search(query_vec, k*5)` → cosine similarities
  - [ ] Lexical: BM25 `get_scores(tokens)` → top `k*5`
  - [ ] **RRF fusion**: `score = α/(60+rank_sem) + (1-α)/(60+rank_bm25)`
  - [ ] `α = 0.3` for symbol queries (regex: `::`, `_`, `CamelCase`), `0.5` for NL
- [ ] **Reranking** (port Semble's `ranking/`):
  - [ ] Definition boost (3× max_score) for `def/class/struct/interface/trait/fn` + symbol name
  - [ ] Embedded symbol boost (1.5×) for `CamelCase`/`camelCase` in NL queries
  - [ ] File-stem match boost for NL queries
  - [ ] File coherence boost (multi-chunk files)
  - [ ] Penalties: test paths, `compat/`, `legacy/`, `.d.ts`, generated dirs

## Phase 2: Persistence + Incremental (Week 2-3)
- [ ] **Manifest**: `HashMap<PathBuf, FileManifestEntry>` — track mtime, size, chunk range
- [ ] **Serialization**: `rkyv` for zero-copy load of:
  - [ ] `Vec<Chunk>`
  - [ ] BM25 postings (via `bm25` crate's internal structs)
  - [ ] ANN vectors (`arroy` supports mmap directly)
  - [ ] Manifest
- [ ] **Incremental reindex**:
  - [ ] Walk repo → compare mtime/size vs manifest
  - [ ] Changed files → re-chunk → `BM25.remove(old_ids)` + `add_document(new)` + `ANN.remove/add` (tombstones)
  - [ ] Update manifest → atomic write (temp file + rename)
- [ ] **Periodic rebuild**: Full rebuild when config changes (model, chunk size, languages)

## Phase 3: Session Search (Week 3)
- [ ] **SessionIndex**: Same pipeline, different chunking:
  - [ ] Input: `.oneloop/session/*.md` (daily markdown)
  - [ ] Chunking: Split on `## ` headers, then paragraphs (~500 chars)
  - [ ] Same model (`potion-code-16M-v2`) → **mergeable with CodeIndex**
  - [ ] Watch `.oneloop/session/` → incremental reindex (tiny, fast)
- [ ] **UnifiedIndex**: `merge([("code", code_idx), ("session", session_idx)])`
  - [ ] Prefix chunk paths: `code/src/main.rs`, `session/2025-01-15.md`
  - [ ] Single search call returns mixed results
  - [ ] Filter by `source_type` in results

## Phase 4: OneLoop Tool Integration (Week 3-4)
- [ ] **SearchTool**: Implements `Tool` trait
  - [ ] `execute(query, top_k, filter)` → `ToolResult`
  - [ ] Register in OneLoop's `ToolRegistry::with_builtin_tools()`
- [ ] **Config**: `ONELOOP_SEARCH_CACHE_DIR`, `ONELOOP_SEARCH_MAX_FILE_SIZE`, language enable/disable

## Quality Parity Checklist (vs. Semble)
- [ ] Tree-sitter chunking (750 chars)
- [ ] `potion-code-16M-v2` model via `model2vec-rs`
- [ ] HNSW ANN via `arroy`
- [ ] BM25 incremental via `bm25` crate
- [ ] RRF fusion + adaptive α
- [ ] Definition boost
- [ ] Embedded symbol boost
- [ ] File-stem/path coherence
- [ ] Noise penalties
- [ ] Incremental (mtime manifest)
- [ ] Multi-repo merge
- [ ] Session markdown search