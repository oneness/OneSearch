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
