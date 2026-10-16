pub mod bm25;
pub mod code;
pub mod codec;
pub mod persist;
pub mod session;
pub mod vectors;

use crate::search::{
    config::Config,
    embed, ranking,
    types::{Chunk, ExplainedResult, MatchType, ScoreBreakdown, SearchResult, SourceType},
};
use anyhow::Result;
use bm25::Bm25Index;
use vectors::VectorIndex;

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
        }
    }
    /// Rebuild the lexical index with file stem and parent directory terms.
    /// This changes retrieval only, never the text used for embeddings or display.
    pub fn set_path_terms(&mut self, enabled: bool) {
        if self.config.path_terms == enabled {
            return;
        }
        self.config.path_terms = enabled;
        self.lexical = Bm25Index::with_params(self.config.bm25);
        for (id, chunk) in self.chunks.iter().enumerate() {
            self.lexical.add(id, &Self::lexical_text(enabled, chunk));
        }
    }

    fn lexical_text(enabled: bool, chunk: &Chunk) -> String {
        if !enabled || chunk.source_type == SourceType::Session {
            return chunk.content.clone();
        }
        let path = std::path::Path::new(&chunk.file_path);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let parent = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("");
        format!("{} {stem} {stem} {parent}", chunk.content)
    }

    pub fn add(&mut self, chunks: Vec<Chunk>) -> Result<()> {
        if chunks.is_empty() {
            return Ok(());
        }
        let texts: Vec<_> = chunks.iter().map(|c| c.content.clone()).collect();
        let embeddings = embed::encode(&texts)?;
        self.add_precomputed(chunks, embeddings)
    }
    pub fn add_precomputed(&mut self, chunks: Vec<Chunk>, embeddings: Vec<Vec<f32>>) -> Result<()> {
        anyhow::ensure!(chunks.len() == embeddings.len(), "embedding count mismatch");
        let flat: Vec<f32> = embeddings.into_iter().flatten().collect();
        self.add_flat(chunks, flat)
    }

    /// Fast path for a snapshot: the vectors arrive as one row-major buffer
    /// and are adopted without a copy.
    pub fn add_flat(&mut self, chunks: Vec<Chunk>, flat: Vec<f32>) -> Result<()> {
        let dim = codec::EMBEDDING_DIM;
        anyhow::ensure!(
            flat.len() == chunks.len() * dim,
            "expected {} embedding values for {} chunks, got {}",
            chunks.len() * dim,
            chunks.len(),
            flat.len()
        );
        for chunk in chunks {
            let id = self.chunks.len();
            self.lexical
                .add(id, &Self::lexical_text(self.config.path_terms, &chunk));
            self.chunks.push(chunk);
        }
        self.vectors.extend_flat(flat);
        Ok(())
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
        filter: Option<SourceType>,
        depth: usize,
    ) -> Result<Vec<CandidateRank>> {
        if depth == 0 || self.chunks.is_empty() {
            return Ok(Vec::new());
        }
        let allowed = |id: usize| match filter {
            None => true,
            Some(SourceType::Code) => self.chunks[id].source_type == SourceType::Code,
            Some(SourceType::Session) => self.chunks[id].source_type == SourceType::Session,
        };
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

    pub fn search(
        &self,
        query: &str,
        top_k: usize,
        filter: Option<SourceType>,
    ) -> Result<Vec<SearchResult>> {
        Ok(self
            .search_explained(query, top_k, filter)?
            .into_iter()
            .map(|item| item.result)
            .collect())
    }

    /// Resolve `file_path:line` to the chunk that contains the location.
    ///
    /// Mirrors Semble's `resolve_chunk`: a line strictly inside a chunk selects
    /// it, while a line equal to a chunk's last line is kept only as a fallback,
    /// because end-of-file declarations land on that boundary. Returns `None`
    /// when no indexed chunk spans the location.
    pub fn resolve_chunk(&self, file_path: &str, line: u32) -> Option<usize> {
        let wanted = file_path.replace('\\', "/");
        let mut fallback = None;
        for (id, chunk) in self.chunks.iter().enumerate() {
            if chunk.file_path.replace('\\', "/") != wanted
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
    /// it has one, matching Semble.
    pub fn find_related(
        &self,
        seed: usize,
        top_k: usize,
        filter: Option<SourceType>,
    ) -> Result<Vec<SearchResult>> {
        if top_k == 0 || self.chunks.is_empty() {
            return Ok(Vec::new());
        }
        anyhow::ensure!(seed < self.chunks.len(), "seed chunk {seed} is not indexed");
        let target = &self.chunks[seed];
        let query = embed::encode(std::slice::from_ref(&target.content))?.remove(0);
        let allowed = |id: usize| {
            let same_source = match filter {
                None => true,
                Some(SourceType::Code) => self.chunks[id].source_type == SourceType::Code,
                Some(SourceType::Session) => self.chunks[id].source_type == SourceType::Session,
            };
            let same_language = target
                .language
                .as_deref()
                .is_none_or(|language| self.chunks[id].language.as_deref() == Some(language));
            same_source && same_language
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
        filter: Option<SourceType>,
    ) -> Result<Vec<ExplainedResult>> {
        if top_k == 0 || self.chunks.is_empty() {
            return Ok(vec![]);
        }
        let query_vec = embed::encode(&[query.to_owned()])?.remove(0);
        let allowed = |id: usize| match filter {
            None => true,
            Some(SourceType::Code) => self.chunks[id].source_type == SourceType::Code,
            Some(SourceType::Session) => self.chunks[id].source_type == SourceType::Session,
        };
        let limit = self.chunks.len();
        // Candidate depth is a property of the query class, not of how many
        // results the caller asked for: otherwise the same query ranks its
        // answers differently at top_k=1 and top_k=10. Exact identifiers use a
        // shallower pool because a deeper one promotes unrelated declarations
        // over the target.
        let candidate_limit =
            limit.min(if ranking::boosting::exact_symbol_query(query).is_some() {
                self.config.symbol_candidates
            } else {
                self.config.min_candidates
            });
        let sem: Vec<_> = self
            // Select from the whole corpus before truncating, so a source
            // filter still receives its own top candidates (as BM25 does).
            .semantic_candidates(
                &query_vec,
                if filter.is_some() {
                    limit
                } else {
                    candidate_limit
                },
            )
            .into_iter()
            .filter(|(id, _)| allowed(*id))
            .take(candidate_limit)
            .collect();
        let lex: Vec<_> = self
            .lexical
            .search(query, limit)
            .into_iter()
            .filter(|(id, _)| allowed(*id))
            .take(candidate_limit)
            .collect();
        let alpha = self.config.alpha.unwrap_or_else(|| ranking::alpha(query));
        let mut scores = std::collections::HashMap::<usize, ScoreBreakdown>::new();
        let initial = || ScoreBreakdown {
            semantic_rank: None,
            lexical_rank: None,
            semantic_rrf: 0.0,
            lexical_rrf: 0.0,
            exact_definition_rrf: 0.0,
            definition_boost: 1.0,
            noise_penalty: 1.0,
            exact_definition: false,
        };
        for (index, (id, _)) in sem.iter().enumerate() {
            let breakdown = scores.entry(*id).or_insert_with(initial);
            breakdown.semantic_rank = Some(index + 1);
            breakdown.semantic_rrf = alpha / (60.0 + index as f32 + 1.0);
        }
        for (index, (id, _)) in lex.iter().enumerate() {
            let breakdown = scores.entry(*id).or_insert_with(initial);
            breakdown.lexical_rank = Some(index + 1);
            breakdown.lexical_rrf = (1.0 - alpha) / (60.0 + index as f32 + 1.0);
        }
        // Exact declarations may fall outside both candidate lists, especially
        // for short names shared by many files. Admit them at the same
        // rank-fusion scale as a first-ranked lexical hit.
        if ranking::boosting::exact_symbol_query(query).is_some() {
            for (id, chunk) in self.chunks.iter().enumerate() {
                if allowed(id)
                    && ranking::boosting::definition_multiplier(query, chunk) > 1.0
                    && !scores.contains_key(&id)
                {
                    let mut breakdown = initial();
                    breakdown.exact_definition_rrf = (1.0 - alpha) / 61.0;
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
                let natural_language = query.split_whitespace().count() > 1;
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
                },
                Chunk {
                    content: "impl Tool for Bash".into(),
                    file_path: "b.rs".into(),
                    source_type: SourceType::Code,
                    start_line: 1,
                    end_line: 1,
                    language: Some("rs".into()),
                },
                Chunk {
                    content: "fn unrelated".into(),
                    file_path: "c.rs".into(),
                    source_type: SourceType::Code,
                    start_line: 1,
                    end_line: 1,
                    language: Some("rs".into()),
                },
                Chunk {
                    content: "def tool".into(),
                    file_path: "d.py".into(),
                    source_type: SourceType::Code,
                    start_line: 1,
                    end_line: 1,
                    language: Some("py".into()),
                },
            ],
            vec![axis(0), near(0), axis(9), axis(0)],
        );
        let results = index.find_related(0, 10, Some(SourceType::Code)).unwrap();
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
        };
        let index = build(
            vec![
                chunk("day.jsonl", SourceType::Session),
                chunk("a.rs", SourceType::Code),
                chunk("other.jsonl", SourceType::Session),
            ],
            vec![axis(0), near(0), near(1)],
        );
        let sessions = index
            .find_related(0, 10, Some(SourceType::Session))
            .unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].chunk.file_path, "other.jsonl");
        let code = index.find_related(0, 10, Some(SourceType::Code)).unwrap();
        assert_eq!(code.len(), 1);
        assert_eq!(code[0].chunk.file_path, "a.rs");
    }

    #[test]
    fn find_related_handles_empty_and_out_of_range_seeds() {
        let index = build(vec![spanning("a.rs", 1, 1)], vec![axis(0)]);
        assert!(
            index.find_related(0, 0, None).unwrap().is_empty(),
            "top_k 0"
        );
        assert!(index.find_related(7, 5, None).is_err(), "seed out of range");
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

    #[test]
    fn path_terms_affect_lexical_candidates_not_embeddings_or_sessions() {
        // Explicit configuration: this test is about the switch, not the
        // process environment.
        let mut index = SearchIndex::with_config(Config {
            path_terms: false,
            ..Config::default()
        });
        let chunks = vec![
            Chunk {
                content: "fn execute() {}".into(),
                file_path: "src/audio/player.rs".into(),
                source_type: SourceType::Code,
                start_line: 1,
                end_line: 1,
                language: Some("rs".into()),
            },
            Chunk {
                content: "User: talked about recording".into(),
                file_path: "day.jsonl".into(),
                source_type: SourceType::Session,
                start_line: 1,
                end_line: 1,
                language: None,
            },
        ];
        index
            .add_precomputed(chunks.clone(), vec![vec![1.0; 256], vec![1.0; 256]])
            .unwrap();
        assert!(index.lexical.search("audio", 10).is_empty());
        index.set_path_terms(true);
        assert_eq!(
            index
                .lexical
                .search("audio", 10)
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![0]
        );
        assert_eq!(index.chunks, chunks);
        index.set_path_terms(false);
        assert!(index.lexical.search("audio", 10).is_empty());
    }
}
