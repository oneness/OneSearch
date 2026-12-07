# OneSearch — mental model

OneSearch is a snapshot and a query over it. `index` walks the tracked files,
chunks them, builds a BM25 index over the chunks, and folds both into one `.osb`
file; `search` loads that file, asks BM25 — widened by the code-shaped names it
finds in the query — for candidates, and scores their ranks into one order.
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
| store     bm25: interned terms, k1 1.2, b 0.9                      |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| codec     .osb: magic ONSEARCH, format 6, blake3, atomic write     |
+--------------------------------------------------------------------+
                                   |  query: tokenize once; code-shaped
                                   |  names searched as their own lists
                                   v
+--------------------------------------------------------------------+
| lexical   bm25 over the query, merged with one list per anchor     |
|           by RRF; unmerged when the query names no code            |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| ranking   RRF k=60; declaration admission for a symbol             |
|           def 3/2, name 1+0.25, noise 0.3 (x0.5 docs/config)       |
+--------------------------------------------------------------------+
                                   |
                                   v
+--------------------------------------------------------------------+
| output    names + purpose; numbered block; also; next              |
+--------------------------------------------------------------------+
```

A snapshot is keyed by corpus and configuration, so deleting it costs a rebuild
and nothing else. A symbol query's definition boost reads the declarations
stored on each chunk, not the words inside it. `related` runs no query at all:
the seed chunk's own text is the query, and its neighbours are the chunks that
share that vocabulary. A text result names each hit's declarations, its file's
purpose and the declaration a hit belongs to — a chunk the size limit cut out of
a longer block is put back together from its file's other chunks — so the span it
prints is the answer, not the lines that matched, and one block rather than ten
carries it. Session logs — OneLoop, Codex, Claude Code and Antigravity — are
indexed the same way, one record per chunk.
<!-- module: search::index::code --> <!-- module: search::chunking --> <!-- module: search::answer -->
<!-- module: search::index::lexical --> <!-- module: search::index::bm25 -->
<!-- module: search::index::codec --> <!-- module: search::index::session -->
<!-- module: search::index::session::agents --> <!-- module: search::ranking::fusion -->
<!-- module: search::ranking::boosting --> <!-- module: search::ranking::penalties -->
<!-- module: search::expand -->
<!-- module: search::index::persist --> <!-- module: search::index::persist::build -->
<!-- module: search::index::persist::snapshot --> <!-- module: search::index::persist::corpus -->
<!-- module: search::index::codec::io --> <!-- module: search::config --> <!-- module: search::filter -->
<!-- module: search::content --> <!-- module: search::languages --> <!-- module: search::types -->
<!-- module: search::chunking::tree_sitter --> <!-- module: search::chunking::line_fallback -->
<!-- module: search::index::entry_key --> <!-- module: search::index::parallel -->
<!-- module: search::index::bm25::tokenize --> <!-- module: search::ranking -->
<!-- module: output --> <!-- module: main -->
<!-- fact: search::chunking::MAX_CHARS = 750 --> <!-- fact: search::index::session::MAX_CHARS = 500 -->
<!-- fact: search::index::codec::MAGIC = ONSEARCH -->
<!-- fact: search::index::codec::FORMAT_VERSION = 6 --> <!-- fact: search::ranking::RRF_K = 60 -->
<!-- fact: search::index::bm25::DEFAULT_B = 0.9 --> <!-- fact: search::index::persist::MAX_FILE_BYTES -->
<!-- edge: search::index>search::ranking --> <!-- edge: search::index>search::index::bm25 -->
<!-- edge: search::index::lexical>search::index::bm25 --> <!-- edge: search::index::persist>search::index::codec -->
<!-- edge: search::index::session>search::index::session::agents -->
<!-- edge: search::ranking::fusion>search::ranking::boosting -->
<!-- edge: search::chunking>search::chunking::declarations -->
<!-- edge: search::chunking::tree_sitter>search::chunking::declarations -->
<!-- edge: search::ranking::boosting>search::chunking::declarations -->
<!-- edge: search::ranking::penalties>search::content -->
<!-- edge: output>search::expand --> <!-- edge: search::expand>search::index -->
<!-- edge: search::expand>search::chunking -->
<!-- edge: search::index::persist::build>search::chunking -->

## Where to start reading

`src/search/index/mod.rs` → `persist/` → `lexical.rs`, then `ranking/fusion.rs`,
and explore from there.
<!-- module: search::index --> <!-- module: search::index::persist -->
<!-- module: search::index::lexical --> <!-- module: search::ranking::fusion -->
