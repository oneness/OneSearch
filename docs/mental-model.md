# OneSearch — mental model

OneSearch is a snapshot and a query over it. `index` walks the tracked files,
chunks and embeds them, records what each chunk declares, and folds two
retrievers into one `.osb` file; `search` loads that file, asks cosine, BM25 and
code-shaped query anchors for candidates, and fuses their ranks into one order.
<!-- module: search --> <!-- module: search::index --> <!-- module: search::ranking -->
<!-- module: search::ranking::anchors -->
<!-- module: search::chunking::declarations -->

## The flow

```text
 tracked files (git ls-files --cached)
                                   |
                                   v
+--------------------------------------------------------------------+
| code      tracked paths, .oneloop skipped, sorted                  |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| chunk     tree-sitter top-level blocks, else byte-safe lines       |
|           declarations from the parse tree; 750 chars;             |
|           Rust Python JS TS Go Swift; sessions 500                 |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| embed     potion-code-16M-v2, 256 dimensions, one pass per file    |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| store     vectors: exact cosine over flat f32 rows                 |
|           bm25: interned terms, k1 1.2, b 0.9                      |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| codec     .osb: magic ONSEARCH, format 5, blake3, atomic write     |
+--------------------------------------------------------------------+
                                   |  query: encode once; names as anchors
                                   |
                +------------------+----------------+
                |                                   |
                v                                   v
+--------------------------------+  +--------------------------------+
| cosine candidates              |  | lexical candidates             |
| exact scan over f32 rows       |  | bm25 + code anchors            |
+--------------------------------+  +--------------------------------+
                |                                   |
                +------------------+----------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| fusion    RRF k=60, alpha 0.3 / 0.4                                |
|           def 3/2, name 1+0.25, noise 0.3 (x0.5 docs/config)       |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| output    read plan: ranges + matched block                         |
+--------------------------------------------------------------------+
```

A snapshot is keyed by corpus and configuration, so deleting it costs a rebuild
and nothing else. A symbol query's definition boost reads the declarations
stored on each chunk, not the words inside it. `related` skips the two halves
and returns cosine neighbours of a seed chunk; session logs — OneLoop, Codex,
Claude Code and Antigravity — are indexed the same way, one record per chunk.
`--rank lexical` skips the embedding, `--rank semantic` skips BM25, and hybrid
is the default; the choice never rebuilds the snapshot.
<!-- module: search::index::code --> <!-- module: search::chunking --> <!-- module: search::embed -->
<!-- module: search::index::vectors --> <!-- module: search::index::bm25 -->
<!-- module: search::index::codec --> <!-- module: search::index::session -->
<!-- module: search::index::session::agents --> <!-- module: search::ranking::fusion -->
<!-- module: search::ranking::boosting --> <!-- module: output --> <!-- module: main -->
<!-- fact: search::chunking::MAX_CHARS = 750 --> <!-- fact: search::index::session::MAX_CHARS = 500 -->
<!-- fact: search::embed::MODEL_NAME = minishlab/potion-code-16M-v2 -->
<!-- fact: search::index::codec::EMBEDDING_DIM = 256 --> <!-- fact: search::index::codec::MAGIC = ONSEARCH -->
<!-- fact: search::index::codec::FORMAT_VERSION = 5 --> <!-- fact: search::ranking::RRF_K = 60 -->
<!-- fact: search::ranking::ALPHA_SYMBOL = 0.3 --> <!-- fact: search::ranking::ALPHA_NATURAL_LANGUAGE = 0.4 -->
<!-- fact: search::index::bm25::DEFAULT_B = 0.9 -->
<!-- edge: search::index>search::embed --> <!-- edge: search::index>search::ranking -->
<!-- edge: search::index::lexical>search::index::bm25 --> <!-- edge: search::index::persist>search::index::codec -->
<!-- edge: search::index::session>search::index::session::agents -->
<!-- edge: search::ranking::fusion>search::ranking::boosting -->
<!-- edge: search::chunking>search::chunking::declarations -->
<!-- edge: search::chunking::tree_sitter>search::chunking::declarations -->
<!-- edge: search::ranking::boosting>search::chunking::declarations -->
<!-- edge: search::ranking::penalties>search::content -->

## Where to start reading

`src/search/index/mod.rs` → `persist/` → `lexical.rs`, then `ranking/fusion.rs`,
and explore from there.
<!-- module: search::index --> <!-- module: search::index::persist -->
<!-- module: search::index::lexical --> <!-- module: search::ranking::fusion -->
