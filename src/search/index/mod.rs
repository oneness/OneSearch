pub mod bm25;
pub mod code;
pub mod codec;
pub mod persist;
pub mod session;
pub mod vectors;

use crate::search::{
    config::Config,
    embed,
    filter::Filter,
    ranking,
    types::{Chunk, ExplainedResult, MatchType, ScoreBreakdown, SearchResult, SourceType},
};
use crate::timing::Timer;
use anyhow::Result;
use bm25::Bm25Index;
use std::time::{Duration, Instant};
use vectors::VectorIndex;

/// Whether two repository paths name the same file, treating `\\` as `/` and
/// comparing without allocating.
fn same_path(left: &str, right: &str) -> bool {
    let normal = |character: char| if character == '\\' { '/' } else { character };
    left.chars().map(normal).eq(right.chars().map(normal))
}

/// Where `add_flat` spends its time, filled only when `ONESEARCH_TIMING` is on.
/// Kept on the index so the caller can report one total instead of one line per
/// file, which on a large repository would be thousands of lines.
#[derive(Default, Clone, Copy)]
pub struct BuildTiming {
    pub lexical: Duration,
    pub vectors: Duration,
    pub calls: usize,
    pub chunks: usize,
}

/// How many workers to use: one per core, but never more than there is work for.
pub(crate) fn worker_count(items: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    cores.min(items).max(1)
}

/// Cut `plan` into at most `workers` contiguous ranges of roughly equal chunk
/// count. Contiguity is required because the merge offsets document ids by the
/// parts before it, and documents are numbered in plan order.
fn balanced_ranges(plan: &[(&str, &[codec::StoredChunk])], workers: usize) -> Vec<(usize, usize)> {
    let total: usize = plan.iter().map(|(_, chunks)| chunks.len()).sum();
    let target = total.div_ceil(workers.max(1)).max(1);
    let mut ranges = Vec::with_capacity(workers);
    let mut start = 0;
    let mut running = 0;
    for (index, (_, chunks)) in plan.iter().enumerate() {
        running += chunks.len();
        if running >= target && ranges.len() + 1 < workers {
            ranges.push((start, index + 1));
            start = index + 1;
            running = 0;
        }
    }
    if start < plan.len() || ranges.is_empty() {
        ranges.push((start, plan.len()));
    }
    ranges
}

/// Threads for the lexical build. Eight matches the encoder's sweet spot and is
/// within noise of sixteen on pydantic (44.5 ms against 39.9 ms), while leaving
/// the rest of the machine to whatever else is running.
const LEXICAL_WORKERS: usize = 8;

/// Split a snapshot key into the chunk identity it encodes. Session entries are
/// stored under a prefix so one map can hold both sources.
pub(crate) fn split_key(key: &str) -> (SourceType, &str) {
    match key.strip_prefix(persist::SESSION_PREFIX) {
        Some(name) => (SourceType::Session, name),
        None => (SourceType::Code, key),
    }
}

pub struct CandidateRank {
    pub id: usize,
    pub semantic: Option<usize>,
    pub lexical: Option<usize>,
}

pub struct SearchIndex {
    pub chunks: Vec<Chunk>,
    lexical: Bm25Index,
    vectors: VectorIndex,
    config: Config,
    build_timing: BuildTiming,
}

impl Default for SearchIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchIndex {
    pub fn new() -> Self {
        Self::with_config(Config::from_env())
    }

    /// Build with an explicit configuration; tests use this instead of
    /// mutating the process environment.
    pub fn with_config(config: Config) -> Self {
        Self {
            chunks: Vec::new(),
            lexical: Bm25Index::with_params(config.bm25),
            vectors: VectorIndex::new(codec::EMBEDDING_DIM),
            config,
            build_timing: BuildTiming::default(),
        }
    }
    /// Build with a lexical index that already describes every chunk. The
    /// caller is responsible for the ordering invariant: document `i` must be
    /// chunk `i` of the index built from the same entries.
    pub fn with_config_and_lexical(config: Config, lexical: Bm25Index) -> Self {
        Self {
            chunks: Vec::new(),
            lexical,
            vectors: VectorIndex::new(codec::EMBEDDING_DIM),
            config,
            build_timing: BuildTiming::default(),
        }
    }

    /// Tokenize every chunk of `files`, in the order they will be added, so the
    /// document ids line up with the chunk ids of the index built from the same
    /// map. This is the expensive part of a cold start, and the only part a
    /// snapshot cannot reconstruct without re-tokenizing.
    pub fn build_lexical(
        files: &std::collections::BTreeMap<String, codec::FileEntry>,
        config: Config,
    ) -> Bm25Index {
        let plan: Vec<(&str, &[codec::StoredChunk])> = files
            .iter()
            .map(|(key, entry)| (key.as_str(), entry.chunks.as_slice()))
            .collect();
        let workers = worker_count(plan.len()).min(LEXICAL_WORKERS);
        if workers <= 1 {
            return Self::build_lexical_serial(&plan, config);
        }
        // Contiguous ranges keep document order, which the merge relies on.
        // They are cut by chunk count rather than file count: a file holds
        // anywhere from one chunk to hundreds, so equal-sized file slices are
        // wildly unequal work — which measured as *slower* than one thread.
        let ranges = balanced_ranges(&plan, workers);
        // Two loops, not one: spawning and joining in the same iterator step
        // runs the workers one after another, which measured three times slower
        // than a single thread. Every handle is spawned before any is joined.
        let mut parts: Vec<Bm25Index> = Vec::with_capacity(ranges.len());
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(ranges.len());
            for (start, end) in &ranges {
                let slice = &plan[*start..*end];
                handles.push(scope.spawn(move || Self::build_lexical_serial(slice, config)));
            }
            // Join only after every handle exists: joining inside the spawn
            // loop runs the workers one at a time, which measured three times
            // slower than a single thread.
            for handle in handles {
                if let Ok(part) = handle.join() {
                    parts.push(part);
                }
            }
        });

        let merged = if parts.len() == ranges.len() {
            Bm25Index::merge(parts, config.bm25).ok()
        } else {
            None
        };
        merged.unwrap_or_else(|| Self::build_lexical_serial(&plan, config))
    }

    /// The serial build, and the unit every worker above builds.
    fn build_lexical_serial(plan: &[(&str, &[codec::StoredChunk])], config: Config) -> Bm25Index {
        let mut lexical = Bm25Index::with_params(config.bm25);
        let mut id = 0;
        for (key, chunks) in plan {
            let (source_type, file_path) = split_key(key);
            for stored in *chunks {
                let text = Self::lexical_text_parts(
                    config.path_terms,
                    file_path,
                    source_type,
                    &stored.content,
                );
                lexical.add(id, &text);
                id += 1;
            }
        }
        lexical
    }

    fn lexical_text(enabled: bool, chunk: &Chunk) -> String {
        Self::lexical_text_parts(enabled, &chunk.file_path, chunk.source_type, &chunk.content)
    }

    /// The same text, from the parts a stored chunk has, so a lexical index can
    /// be built from a snapshot without materializing `Chunk`s.
    fn lexical_text_parts(
        enabled: bool,
        file_path: &str,
        source_type: SourceType,
        content: &str,
    ) -> String {
        if !enabled || source_type == SourceType::Session {
            return content.to_owned();
        }
        let path = std::path::Path::new(file_path);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let parent = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("");
        format!("{content} {stem} {stem} {parent}")
    }

    pub fn add_precomputed(&mut self, chunks: Vec<Chunk>, embeddings: Vec<Vec<f32>>) -> Result<()> {
        anyhow::ensure!(chunks.len() == embeddings.len(), "embedding count mismatch");
        let flat: Vec<f32> = embeddings.into_iter().flatten().collect();
        self.add_flat(chunks, flat)
    }

    /// Fast path for a snapshot: the vectors arrive as one row-major buffer
    /// and are adopted without a copy.
    pub fn add_flat(&mut self, chunks: Vec<Chunk>, flat: Vec<f32>) -> Result<()> {
        self.append(chunks, flat, true)
    }

    /// Add chunks whose postings are already in the lexical index — the path a
    /// restored or freshly built lexical index takes, so the corpus is not
    /// tokenized a second time.
    pub fn add_flat_preserving_lexical(
        &mut self,
        chunks: Vec<Chunk>,
        flat: Vec<f32>,
    ) -> Result<()> {
        self.append(chunks, flat, false)
    }

    fn append(&mut self, chunks: Vec<Chunk>, flat: Vec<f32>, retokenize: bool) -> Result<()> {
        let dim = codec::EMBEDDING_DIM;
        anyhow::ensure!(
            flat.len() == chunks.len() * dim,
            "expected {} embedding values for {} chunks, got {}",
            chunks.len() * dim,
            chunks.len(),
            flat.len()
        );
        let chunk_count = chunks.len();
        let lexical_started = Instant::now();
        for chunk in chunks {
            if retokenize {
                let id = self.chunks.len();
                self.lexical
                    .add(id, &Self::lexical_text(self.config.path_terms, &chunk));
            }
            self.chunks.push(chunk);
        }
        let vector_started = Instant::now();
        self.vectors.extend_flat(flat);
        if self.config.timing {
            self.build_timing.lexical += vector_started.duration_since(lexical_started);
            self.build_timing.vectors += vector_started.elapsed();
            self.build_timing.calls += 1;
            self.build_timing.chunks += chunk_count;
        }
        Ok(())
    }
    /// Where the in-memory build spent its time; zero unless timing is enabled.
    pub fn build_timing(&self) -> BuildTiming {
        self.build_timing
    }

    /// Semantic candidates: a linear cosine scan over every chunk.
    fn semantic_candidates(&self, query: &[f32], k: usize) -> Vec<(usize, f32)> {
        self.vectors.search(query, k)
    }

    /// Raw retrieval ranks before fusion and reranking. None means the chunk
    /// was absent from the requested candidate depth, not absent from the index.
    pub fn candidate_ranks(
        &self,
        query: &str,
        filter: Filter,
        depth: usize,
    ) -> Result<Vec<CandidateRank>> {
        if depth == 0 || self.chunks.is_empty() {
            return Ok(Vec::new());
        }
        let allowed = |id: usize| filter.allows(&self.chunks[id]);
        let vector = embed::encode(&[query.to_owned()])?.remove(0);
        // Fetch all, then filter, so the ranks describe the selected source.
        let semantic = self
            .semantic_candidates(&vector, self.chunks.len())
            .into_iter()
            .filter(|(id, _)| allowed(*id));
        let lexical = self
            .lexical
            .search(query, self.chunks.len())
            .into_iter()
            .filter(|(id, _)| allowed(*id));
        let mut ranks = std::collections::BTreeMap::new();
        for (rank, (id, _)) in semantic.take(depth).enumerate() {
            ranks.insert(id, (Some(rank + 1), None));
        }
        for (rank, (id, _)) in lexical.take(depth).enumerate() {
            ranks.entry(id).or_insert((None, None)).1 = Some(rank + 1);
        }
        Ok(ranks
            .into_iter()
            .map(|(id, (semantic, lexical))| CandidateRank {
                id,
                semantic,
                lexical,
            })
            .collect())
    }

    pub fn search(&self, query: &str, top_k: usize, filter: Filter) -> Result<Vec<SearchResult>> {
        Ok(self
            .search_explained(query, top_k, filter)?
            .into_iter()
            .map(|item| item.result)
            .collect())
    }

    /// Resolve `file_path:line` to the chunk that contains the location.
    ///
    /// A line strictly inside a chunk selects it, while a line equal to a
    /// chunk's last line is kept only as a fallback, because end-of-file
    /// declarations land on that boundary. Returns `None` when no indexed chunk
    /// spans the location.
    pub fn resolve_chunk(&self, file_path: &str, line: u32) -> Option<usize> {
        let mut fallback = None;
        for (id, chunk) in self.chunks.iter().enumerate() {
            // Compared without normalising: this used to build a `String` per
            // chunk per lookup, which on a large corpus is one allocation per
            // stored file for a single `related` call.
            if !same_path(&chunk.file_path, file_path)
                || line < chunk.start_line
                || line > chunk.end_line
            {
                continue;
            }
            if line < chunk.end_line {
                return Some(id);
            }
            if fallback.is_none() {
                fallback = Some(id);
            }
        }
        fallback
    }

    /// Chunks semantically similar to the seed chunk.
    ///
    /// This is the `find_related` operation: the seed's own text is embedded and
    /// compared by cosine similarity against the other chunks. It deliberately
    /// skips the lexical half, the fusion and the reranking that [`Self::search`]
    /// uses — the caller already has a location and wants its neighbours, not a
    /// fresh hybrid ranking. Results are restricted to the seed's language when
    /// it has one.
    pub fn find_related(
        &self,
        seed: usize,
        top_k: usize,
        filter: Filter,
    ) -> Result<Vec<SearchResult>> {
        if top_k == 0 || self.chunks.is_empty() {
            return Ok(Vec::new());
        }
        anyhow::ensure!(seed < self.chunks.len(), "seed chunk {seed} is not indexed");
        let target = &self.chunks[seed];
        let query = embed::encode(std::slice::from_ref(&target.content))?.remove(0);
        let allowed = |id: usize| {
            let same_language = target
                .language
                .as_deref()
                .is_none_or(|language| self.chunks[id].language.as_deref() == Some(language));
            filter.allows(&self.chunks[id]) && same_language
        };
        Ok(self
            .vectors
            .search(&query, self.chunks.len())
            .into_iter()
            // Drop the seed: it is its own nearest neighbour at cosine 1.0.
            .filter(|(id, _)| *id != seed)
            .filter(|(id, _)| allowed(*id))
            .take(top_k)
            .map(|(id, score)| SearchResult {
                chunk: self.chunks[id].clone(),
                score,
                match_type: MatchType::Related,
            })
            .collect())
    }

    pub fn search_explained(
        &self,
        query: &str,
        top_k: usize,
        filter: Filter,
    ) -> Result<Vec<ExplainedResult>> {
        if top_k == 0 || self.chunks.is_empty() {
            return Ok(vec![]);
        }
        // The first encode in a process also loads the model, so on a one-shot
        // invocation this phase is model load plus one query embedding.
        let encode_phase = Timer::new("encode query", self.config.timing);
        let query_vec = embed::encode(&[query.to_owned()])?.remove(0);
        drop(encode_phase);
        let allowed = |id: usize| filter.allows(&self.chunks[id]);
        let limit = self.chunks.len();
        // One decision, four consequences: candidate depth, the declaration
        // scan, the semantic/lexical blend and the noise penalty. Deciding them
        // separately is how a lowercase identifier ended up scored as a symbol
        // for depth and as a question for the blend.
        let class = ranking::classify(query);
        // Candidate depth is a property of the query class, not of how many
        // results the caller asked for: otherwise the same query ranks its
        // answers differently at top_k=1 and top_k=10. Exact identifiers use a
        // shallower pool because a deeper one promotes unrelated declarations
        // over the target.
        //
        // The caller's own request is a floor, though: text output folds repeats
        // of a file away, so asking for 20 files needs more than 20 chunks, and a
        // pool smaller than the request silently under-delivers with no sign that
        // anything was dropped.
        let floor = match class {
            ranking::QueryClass::Symbol => self.config.symbol_candidates,
            ranking::QueryClass::Question => self.config.min_candidates,
        };
        let candidate_limit = limit.min(floor.max(top_k));
        let scan_phase = Timer::new("semantic scan", self.config.timing);
        let sem: Vec<_> = self
            // Select from the whole corpus before truncating, so a filter —
            // source or content — still receives its own top candidates (as
            // BM25 does).
            .semantic_candidates(
                &query_vec,
                if filter.restricts() {
                    limit
                } else {
                    candidate_limit
                },
            )
            .into_iter()
            .filter(|(id, _)| allowed(*id))
            .take(candidate_limit)
            .collect();
        drop(scan_phase);
        let lex_phase = Timer::new("lexical search", self.config.timing);
        let lex: Vec<_> = self
            .lexical
            .search(query, limit)
            .into_iter()
            .filter(|(id, _)| allowed(*id))
            .take(candidate_limit)
            .collect();
        drop(lex_phase);
        let alpha = self.config.alpha.unwrap_or_else(|| ranking::alpha(class));
        let mut scores = std::collections::HashMap::<usize, ScoreBreakdown>::new();
        let initial = || ScoreBreakdown {
            semantic_rank: None,
            lexical_rank: None,
            semantic_rrf: 0.0,
            lexical_rrf: 0.0,
            exact_definition_rrf: 0.0,
            definition_boost: 1.0,
            name_boost: 1.0,
            noise_penalty: 1.0,
            exact_definition: false,
        };
        for (index, (id, _)) in sem.iter().enumerate() {
            let breakdown = scores.entry(*id).or_insert_with(initial);
            breakdown.semantic_rank = Some(index + 1);
            breakdown.semantic_rrf = alpha / (ranking::RRF_K + index as f32 + 1.0);
        }
        for (index, (id, _)) in lex.iter().enumerate() {
            let breakdown = scores.entry(*id).or_insert_with(initial);
            breakdown.lexical_rank = Some(index + 1);
            breakdown.lexical_rrf = (1.0 - alpha) / (ranking::RRF_K + index as f32 + 1.0);
        }
        // Exact declarations may fall outside both candidate lists, especially
        // for short names shared by many files. Admit them at the same
        // rank-fusion scale as a first-ranked lexical hit.
        if class == ranking::QueryClass::Symbol {
            let _declaration_phase = Timer::new("declaration scan", self.config.timing);
            for (id, chunk) in self.chunks.iter().enumerate() {
                if allowed(id)
                    && ranking::boosting::definition_multiplier(query, chunk) > 1.0
                    && !scores.contains_key(&id)
                {
                    let mut breakdown = initial();
                    breakdown.exact_definition_rrf = (1.0 - alpha) / (ranking::RRF_K + 1.0);
                    breakdown.exact_definition = true;
                    scores.insert(id, breakdown);
                }
            }
        }
        let mut results: Vec<_> = scores
            .into_iter()
            .map(|(id, mut breakdown)| {
                let chunk = &self.chunks[id];
                breakdown.definition_boost = ranking::boosting::definition_multiplier(query, chunk);
                breakdown.name_boost = ranking::boosting::name_match_multiplier(query, chunk);
                let natural_language = class == ranking::QueryClass::Question;
                breakdown.noise_penalty = ranking::penalties::noise_multiplier(
                    chunk,
                    natural_language,
                    self.config.metadata_penalty,
                );
                let match_type = match (breakdown.semantic_rank, breakdown.lexical_rank) {
                    (Some(_), Some(_)) => MatchType::Hybrid,
                    (Some(_), None) => MatchType::Semantic,
                    (None, Some(_)) => MatchType::Lexical,
                    (None, None) if breakdown.exact_definition => MatchType::Definition,
                    (None, None) => unreachable!(),
                };
                ExplainedResult {
                    result: SearchResult {
                        chunk: chunk.clone(),
                        score: breakdown.score(),
                        match_type,
                    },
                    breakdown,
                }
            })
            .collect();
        results.sort_by(|a, b| {
            b.result
                .score
                .total_cmp(&a.result.score)
                .then(a.result.chunk.file_path.cmp(&b.result.chunk.file_path))
                .then(a.result.chunk.start_line.cmp(&b.result.chunk.start_line))
        });
        results.truncate(top_k);
        Ok(results)
    }
}

#[cfg(test)]
mod related_tests {
    use super::*;

    /// A unit vector on one axis.
    fn axis(index: usize) -> Vec<f32> {
        let mut vector = vec![0.0f32; codec::EMBEDDING_DIM];
        vector[index] = 1.0;
        vector
    }

    /// A vector a hair off `axis(index)`, so its cosine with the seed is just
    /// below 1.0 but still the nearest neighbour.
    fn near(index: usize) -> Vec<f32> {
        let mut vector = axis(index);
        vector[(index + 1) % codec::EMBEDDING_DIM] = 0.02;
        vector
    }

    fn spanning(path: &str, start: u32, end: u32) -> Chunk {
        Chunk {
            content: format!("{path}:{start}-{end}"),
            file_path: path.into(),
            source_type: SourceType::Code,
            start_line: start,
            end_line: end,
            language: Some("rs".into()),
            is_test: false,
        }
    }

    fn build(chunks: Vec<Chunk>, embeddings: Vec<Vec<f32>>) -> SearchIndex {
        let mut index = SearchIndex::with_config(Config::default());
        index.add_precomputed(chunks, embeddings).unwrap();
        index
    }

    #[test]
    fn resolve_chunk_prefers_an_interior_line_and_falls_back_at_the_edge() {
        let index = build(
            vec![spanning("a.rs", 1, 5), spanning("a.rs", 5, 10)],
            vec![axis(0), axis(1)],
        );
        assert_eq!(
            index.resolve_chunk("a.rs", 3),
            Some(0),
            "interior of the first"
        );
        assert_eq!(
            index.resolve_chunk("a.rs", 5),
            Some(1),
            "shared boundary takes the later chunk"
        );
        assert_eq!(
            index.resolve_chunk("a.rs", 10),
            Some(1),
            "line == end_line is a fallback"
        );
        assert_eq!(index.resolve_chunk("a.rs", 11), None, "past the last chunk");
        assert_eq!(index.resolve_chunk("b.rs", 1), None, "unknown file");
        // A separator from the other platform names the same file, and the
        // comparison must not depend on which one was stored.
        assert_eq!(index.resolve_chunk("sub\\a.rs", 50), None, "different file");
        let mixed = build(vec![spanning("sub/a.rs", 1, 5)], vec![axis(0)]);
        assert_eq!(mixed.resolve_chunk("sub\\a.rs", 3), Some(0));
        assert_eq!(mixed.resolve_chunk("sub/a.rs", 3), Some(0));
    }

    #[test]
    fn find_related_excludes_the_seed_and_respects_language() {
        // `d.py` is exactly aligned with the seed but a different language, so
        // it must not appear even though it is the closest vector.
        let index = build(
            vec![
                Chunk {
                    content: "trait Tool".into(),
                    file_path: "a.rs".into(),
                    source_type: SourceType::Code,
                    start_line: 1,
                    end_line: 1,
                    language: Some("rs".into()),
                    is_test: false,
                },
                Chunk {
                    content: "impl Tool for Bash".into(),
                    file_path: "b.rs".into(),
                    source_type: SourceType::Code,
                    start_line: 1,
                    end_line: 1,
                    language: Some("rs".into()),
                    is_test: false,
                },
                Chunk {
                    content: "fn unrelated".into(),
                    file_path: "c.rs".into(),
                    source_type: SourceType::Code,
                    start_line: 1,
                    end_line: 1,
                    language: Some("rs".into()),
                    is_test: false,
                },
                Chunk {
                    content: "def tool".into(),
                    file_path: "d.py".into(),
                    source_type: SourceType::Code,
                    start_line: 1,
                    end_line: 1,
                    language: Some("py".into()),
                    is_test: false,
                },
            ],
            vec![axis(0), near(0), axis(9), axis(0)],
        );
        let results = index.find_related(0, 10, Filter::Code).unwrap();
        let paths: Vec<&str> = results.iter().map(|r| r.chunk.file_path.as_str()).collect();
        assert_eq!(paths, vec!["b.rs", "c.rs"]);
        assert!(results.iter().all(|r| r.match_type == MatchType::Related));
        assert!(
            results.iter().all(|r| r.chunk.file_path != "a.rs"),
            "seed dropped"
        );
        assert!(
            results
                .windows(2)
                .all(|pair| pair[0].score >= pair[1].score),
            "scores must be descending"
        );
    }

    #[test]
    fn find_related_respects_the_source_filter() {
        // A session seed has no language, so the language selector is inert and
        // only the source filter separates codefrom session neighbours.
        let chunk = |path: &str, source: SourceType| Chunk {
            content: path.into(),
            file_path: path.into(),
            source_type: source,
            start_line: 1,
            end_line: 1,
            language: None,
            is_test: false,
        };
        let index = build(
            vec![
                chunk("day.jsonl", SourceType::Session),
                chunk("a.rs", SourceType::Code),
                chunk("other.jsonl", SourceType::Session),
            ],
            vec![axis(0), near(0), near(1)],
        );
        let sessions = index.find_related(0, 10, Filter::Session).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].chunk.file_path, "other.jsonl");
        let code = index.find_related(0, 10, Filter::Code).unwrap();
        assert_eq!(code.len(), 1);
        assert_eq!(code[0].chunk.file_path, "a.rs");
    }

    #[test]
    fn find_related_handles_empty_and_out_of_range_seeds() {
        let index = build(vec![spanning("a.rs", 1, 1)], vec![axis(0)]);
        assert!(
            index.find_related(0, 0, Filter::All).unwrap().is_empty(),
            "top_k 0"
        );
        assert!(
            index.find_related(7, 5, Filter::All).is_err(),
            "seed out of range"
        );
    }
}

#[cfg(test)]
mod path_term_tests {
    use super::*;
    #[test]
    fn code_results_keep_repository_relative_paths() {
        let content = "pub fn example() {}\n";
        let chunks = crate::search::chunking::chunk(content, "src/example.rs").unwrap();
        assert_eq!(chunks[0].file_path, "src/example.rs");
    }

    /// Path terms change the lexical index and nothing else: the same chunks and
    /// the same embeddings must come back either way. Session chunks are exempt
    /// from the term injection, because a session log has no meaningful parent
    /// directory.
    #[test]
    fn path_terms_affect_lexical_candidates_not_embeddings_or_sessions() {
        let chunks = vec![
            Chunk {
                content: "fn execute() {}".into(),
                file_path: "src/audio/player.rs".into(),
                source_type: SourceType::Code,
                start_line: 1,
                end_line: 1,
                language: Some("rs".into()),
                is_test: false,
            },
            Chunk {
                content: "User: talked about recording".into(),
                file_path: "day.jsonl".into(),
                source_type: SourceType::Session,
                start_line: 1,
                end_line: 1,
                language: None,
                is_test: false,
            },
        ];
        let build = |path_terms: bool| {
            let mut index = SearchIndex::with_config(Config {
                path_terms,
                ..Config::default()
            });
            index
                .add_precomputed(chunks.clone(), vec![vec![1.0; 256], vec![1.0; 256]])
                .unwrap();
            index
        };
        let without = build(false);
        assert!(without.lexical.search("audio", 10).is_empty());
        assert_eq!(without.chunks, chunks);

        let with = build(true);
        assert_eq!(
            with.lexical
                .search("audio", 10)
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![0]
        );
        // The session chunk is still not found by its directory-less path.
        assert_eq!(with.chunks, chunks);
    }
}
