# Native Rust Code Search — Implementation Plan

> **This is the original proposal, kept for its reasoning.** The implementation
> diverged from it in several places, and where it did, `README.md` and
> `docs/measurement-log.md` are authoritative:
>
> - **Persistence** uses a purpose-built binary snapshot (`src/search/index/codec.rs`),
>   not rkyv.
> - **The ANN index was built, measured and removed.** `arroy` is Annoy-style,
>   not HNSW; it matched exact cosine on recall but was slower at every size
>   tried, so exact cosine (a flat linear scan) is what ships.
> - **The module layout is smaller** than sketched below: one `SearchIndex` serves
>   code and sessions, and `chunking/`, `ranking/`, `index/` and `embed/` are the
>   only search modules.
> - **Four reranking boosts and an additive path boost were implemented,
>   measured harmful, and removed** rather than kept.
> - Session logs are `.oneloop/sessions/*.jsonl`, not markdown.

**Goal**: Build a Semble-equivalent code search engine natively in Rust, integrated as a OneLoop tool, with session JSONL search. No Python, no MCP, no external processes.

---

## 1. Current Landscape

| System | Strengths | Gaps for OneLoop |
|--------|-----------|------------------|
| **Semble (Python)** | Tree-sitter chunking, Model2Vec embeddings, HNSW (vicinity), BM25, RRF fusion, adaptive α, definition boosting, file coherence, noise penalties, incremental indexing, multi-repo merge | Python-only, MCP/server-based, no session search |
| **Pensieve (Python)** | Session indexing, git blame/authorship, worktree awareness, territory analysis, cross-repo UMAP | Heavy, Python, over-engineered for code search |
| **OneLoop (Rust)** | Native agent, session logs at `.oneloop/sessions/*.jsonl`, ToolRegistry | No code search, no semantic search |

**Opportunity**: All core Semble components exist as production-ready Rust crates. Integration glue (~3k lines) gets you parity + session search in-process.

---

## 2. Recommended Crate Stack

```toml
# Core search
model2vec-rs = { version = "0.3", features = ["hf-hub", "local-only"] }  # StaticModel, loads potion-code-16M-v2
arroy = "0.8"                                                             # Annoy-style ANN, LMDB via heed, Cosine distance (not HNSW)
bm25 = "2.3"                                                              # Incremental BM25 (add/remove/get_scores)
tree-sitter = "0.27"                                                      # Parsing
tree-sitter-rust = "0.24"                                                 # Language grammars (add per language)
tree-sitter-python = "0.23"
tree-sitter-typescript = "0.23"
tree-sitter-go = "0.23"
tree-sitter-ruby = "0.23"
tree-sitter-elixir = "0.23"

# Utilities
notify = "6.1"                    # File watcher for incremental reindex
rkyv = { version = "0.8", features = ["bytecheck"] }  # Zero-copy persistence
parking_lot = "0.12"              # Fast RwLock
anyhow = "1.0"
serde = { version = "1.0", features = ["derive"] }
```

**Total deps**: ~30 (vs. 200+ for ripvec-core). No OpenBLAS, no Tantivy, no Python.

---

## 3. Architecture

```
src/search/
├── mod.rs                 # SearchTool entry point
├── index/
│   ├── mod.rs             # CodeIndex, SessionIndex, UnifiedIndex traits
│   ├── code.rs            # Code-specific: tree-sitter chunking, BM25, ANN
│   ├── session.rs         # OneLoop JSONL session message chunking (user/assistant only)
│   ├── merge.rs           # Multi-index merge (prefix paths, merge vectors/BM25)
│   └── persist.rs         # rkyv serialization + manifest (mtime/size/chunk_range)
├── chunking/
│   ├── mod.rs             # Chunk, ChunkBoundary, Chunker trait
│   ├── tree_sitter.rs     # AST-aware chunking (port Semble's chunking/core.py)
│   └── line_fallback.rs   # Line-based fallback for unsupported languages
├── ranking/
│   ├── mod.rs             # RRF fusion, alpha resolution (symbol vs NL)
│   ├── boosting.rs        # Definition boost, embedded symbol, file-stem, file coherence
│   └── penalties.rs       # Test paths, compat/, legacy/, .d.ts penalties
├── embed/
│   └── mod.rs             # model2vec-rs wrapper, batch encoding
└── watcher/
    └── mod.rs             # notify-based incremental reindex (debounced)
```

---

## 4. Core Data Structures

```rust
// search/types.rs
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Chunk {
    pub content: String,
    pub file_path: String,        // repository-relative for code; "session/..." for sessions
    pub start_line: u32,
    pub end_line: u32,
    pub language: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub chunk: Chunk,
    pub score: f32,
    pub match_type: MatchType,   // Semantic | Lexical | Hybrid
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchType { Semantic, Lexical, Hybrid }

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileManifestEntry {
    pub mtime: u64,
    pub size: u64,
    pub chunk_range: (usize, usize),  // start/end index in chunks vec
}

pub type Manifest = HashMap<PathBuf, FileManifestEntry>;
```

---

## 5. Implementation Phases

### Phase 1: Core Code Search (Week 1-2)
- [ ] **Tree-sitter chunking**: Port Semble's `chunking/core.py` → `chunking/tree_sitter.rs`
  - `ChunkBoundary { start, end }` byte offsets → merge adjacent up to ~750 chars
  - Language detection from extension → `tree-sitter-*` parser
  - Fallback to line-based chunking for unsupported languages
- [ ] **Embeddings**: `model2vec-rs::StaticModel::from_pretrained("minishlab/potion-code-16M-v2")`
  - Batch encode `Vec<Chunk>` → `Vec<Vec<f32>>` (dim=256)
- [ ] **ANN Index**: `arroy::Writer<Cosine>` / `Reader<Cosine>` backed by heed LMDB
- [ ] **BM25**: `bm25::BM25::new()` → `add_document(chunk_id, tokens)` + `get_scores(query_tokens)`
  - **Critical**: Port Semble's `tokenize()` exactly — splits `camelCase`, `snake_case`, `CONSTANT_CASE`
- [ ] **Hybrid Search**:
  - Semantic: ANN `search(query_vec, k*5)` → cosine similarities
  - Lexical: BM25 `get_scores(tokens)` → top `k*5`
  - **RRF fusion**: `score = α/(60+rank_sem) + (1-α)/(60+rank_bm25)`
  - `α = 0.3` for symbol queries (regex: `::`, `_`, `CamelCase`), `0.5` for NL
- [ ] **Reranking** (port Semble's `ranking/`):
  - Definition boost (3× max_score) for `def/class/struct/interface/trait/fn` + symbol name
  - Embedded symbol boost (1.5×) for `CamelCase`/`camelCase` in NL queries
  - File-stem match boost for NL queries
  - File coherence boost (multi-chunk files)
  - Penalties: test paths, `compat/`, `legacy/`, `.d.ts`, generated dirs

### Phase 2: Persistence + Incremental (Week 2-3)
- [ ] **Manifest**: `HashMap<PathBuf, FileManifestEntry>` — track mtime, size, chunk range
- [ ] **Serialization**: `rkyv` for zero-copy load of:
  - `Vec<Chunk>`
  - BM25 postings (via `bm25` crate's internal structs)
  - ANN vectors (arroy stores data in mmap-backed LMDB; not a save_mmap API)
  - Manifest
- [ ] **Incremental reindex**:
  - Walk repo → compare mtime/size vs manifest
  - Changed files → re-chunk → `BM25.remove(old_ids)` + `add_document(new)` + `ANN.remove/add` (tombstones)
  - Update manifest → atomic write (temp file + rename)
- [ ] **Periodic rebuild**: Full rebuild when config changes (model, chunk size, languages)

### Phase 3: Session Search (Week 3)
- [ ] **SessionIndex**: Same pipeline, different chunking:
  - Input: `.oneloop/sessions/*.jsonl` (OneLoop message logs; user/assistant text only, skip tool calls/results)
  - Chunking: Split each user/assistant message into ~500-char chunks; preserve JSONL line numbers and role
  - Same model (`potion-code-16M-v2`) → **mergeable with CodeIndex**
  - Watch `.oneloop/sessions/` → incremental reindex (tiny, fast)
- [ ] **UnifiedIndex**: `merge([("code", code_idx), ("session", session_idx)])`
  - Paths stay repository-relative for code; session chunks use a `session/` namespace.
  - Single search call returns mixed results
  - Filter by `source_type` in results

### Phase 4: OneLoop Tool Integration (Week 3-4)
- [ ] **SearchTool**: Implements `Tool` trait
  ```rust
  async fn execute(&self, input: Value, ctx: &AgentContext) -> Result<ToolResult> {
      let query = input["query"].as_str().unwrap();
      let top_k = input["top_k"].as_u64().unwrap_or(10) as usize;
      let filter = input["filter"].as_str().unwrap_or("all"); // "code" | "session" | "all"
      
      let index = self.get_or_build_index(ctx.cwd()).await?;
      let results = index.search(query, top_k, filter).await?;
      
      Ok(ToolResult { content: serde_json::to_string(&results)?, is_error: false })
  }
  ```
- [ ] **Register in `ToolRegistry::with_builtin_tools()`**
- [ ] **Config**: `ONELOOP_SEARCH_CACHE_DIR`, `ONELOOP_SEARCH_MAX_FILE_SIZE`, language enable/disable

---

## 6. Quality Parity Checklist (vs. Semble)

| Semble Feature | Port Strategy | Effort |
|----------------|---------------|--------|
| Tree-sitter chunking (750 chars) | Direct port of `chunking/core.py` | Medium |
| `potion-code-16M-v2` model | `model2vec-rs` loads natively | Zero |
| ANN (vicinity) | `arroy` uses an Annoy-style tree, **not** HNSW; evaluate recall | Low |
| BM25 (incremental) | `bm25` crate has `add/remove/set_doc_order` | Low |
| RRF fusion + adaptive α | ~50 lines, port `resolve_alpha` | Low |
| Definition boost | Port regexes from `boosting.py` | Medium |
| Embedded symbol boost | Port `_EMBEDDED_SYMBOL_RE` | Medium |
| File-stem/path coherence | Straightforward | Low |
| Noise penalties | Path pattern matching | Low |
| Incremental (mtime manifest) | `notify` + manifest diff | Medium |
| Multi-repo merge | Prefix paths + merge vectors/BM25 | Medium |
| Session JSONL search | Same pipeline, JSONL message chunker | Low |

---

## 7. Risks & Mitigations

| Risk | Mitigation |
|------|------------|
| Tree-sitter grammar coverage | Start with 6 languages (Rust, Python, TS/JS, Go, Ruby, Elixir); line fallback for rest |
| `model2vec-rs` model compatibility | Verify `potion-code-16M-v2` loads — standard Model2Vec format |
| `arroy` incremental removal / LMDB index lifecycle | Periodic full rebuild on config change (Semble does same) |
| BM25 tokenization drift | **Port Semble's tokenizer exactly** — it's the quality secret |
| Build time (grammars) | Pre-compile in `build.rs` or vendor; one-time cost |

---

## 8. Why This Beats Semble Binary / MCP

| Factor | Semble Binary / MCP | Native Rust Tool |
|--------|---------------------|------------------|
| Latency | ~1ms + 10-20ms MCP overhead | **~1ms total** (in-process) |
| Dependencies | Python + 200+ crates | **~30 crates**, static binary |
| Session integration | Manual separate index | **Unified index**, single call |
| Customization | Fork Python or env vars | **Rust types**, compile-time safety |
| Agent integration | MCP (JSON-RPC) | **Direct `Tool::execute`** |
| Incremental control | Opaque auto-refresh | **Explicit `index.refresh()`** |
| Multi-repo | Merge at query time | **Cached merged index** |

---

## 9. Estimated Effort

| Phase | Lines | Time |
|-------|-------|------|
| Phase 1: Core search | ~1,500 | 1-2 weeks |
| Phase 2: Persistence + incremental | ~800 | 1 week |
| Phase 3: Session search | ~400 | 3-4 days |
| Phase 4: Tool integration | ~300 | 2-3 days |
| **Total** | **~3,000** | **3-4 weeks** |

---

## 10. Next Steps

1. **Prototype** (2 days): `tree-sitter` + `model2vec-rs` + `arroy` pipeline on a real repo
2. **Add BM25 + RRF** (2 days): Port tokenizer + ranking, benchmark vs Semble
3. **Persistence** (2 days): `rkyv` serialization, manifest, incremental
4. **Session index** (1 day): JSONL message chunker, merge
5. **OneLoop tool** (1 day): Register `SearchTool`, wire into `ToolRegistry`