//! Fuse two ranked halves into scored, ordered results.
//!
//! The retrieval half of a query — which chunks the semantic scan and the
//! lexical search each returned, and in what order — is decided in
//! [`crate::search::index`]. What happens *after* is here: reciprocal-rank
//! fusion of the two lists, admission of exact declarations the candidate pools
//! missed, the multipliers that re-weigh a chunk, and the final sort. It is a
//! pure function of the candidates and the corpus so its arithmetic can be
//! asserted directly, instead of only through an end-to-end ranking.

use super::{alpha, boosting, penalties, QueryClass, RankMode, RRF_K};
use crate::search::config::Config;
use crate::search::filter::Filter;
use crate::search::types::{Chunk, ExplainedResult, MatchType, ScoreBreakdown, SearchResult};
use crate::timing::Timer;
use std::collections::HashMap;

/// The two ranked halves a query is answered from, as fusion consumes them.
///
/// Each list is `(chunk id, raw score)` in rank order; only the order and the
/// ids are read, because the fused score is relative — see [`RRF_K`].
#[derive(Clone, Copy)]
pub(crate) struct Candidates<'a> {
    pub(crate) semantic: &'a [(usize, f32)],
    pub(crate) lexical: &'a [(usize, f32)],
}

/// Rank-fuse the two halves, apply the boosts, and return the top `top_k` as
/// explained results.
///
/// `class` and `config` decide the blend, the declaration admission and the noise
/// penalty, all from one place so they cannot disagree (see [`QueryClass`]).
pub(crate) fn fuse(
    query: &str,
    candidates: Candidates<'_>,
    chunks: &[Chunk],
    class: QueryClass,
    config: &Config,
    filter: Filter,
    top_k: usize,
) -> Vec<ExplainedResult> {
    let Candidates { semantic, lexical } = candidates;
    let blend = match config.rank {
        // A skipped half contributes nothing. The class defaults apply only to
        // hybrid, whose two halves both ran.
        RankMode::Lexical => 0.0,
        RankMode::Semantic => 1.0,
        RankMode::Hybrid => config.alpha.unwrap_or_else(|| alpha(class)),
    };
    let mut scores = HashMap::<usize, ScoreBreakdown>::new();
    let initial = ScoreBreakdown::default;
    for (index, (id, _)) in semantic.iter().enumerate() {
        let breakdown = scores.entry(*id).or_insert_with(initial);
        breakdown.semantic_rank = Some(index + 1);
        breakdown.semantic_rrf = blend / (RRF_K + index as f32 + 1.0);
    }
    for (index, (id, _)) in lexical.iter().enumerate() {
        let breakdown = scores.entry(*id).or_insert_with(initial);
        breakdown.lexical_rank = Some(index + 1);
        breakdown.lexical_rrf = (1.0 - blend) / (RRF_K + index as f32 + 1.0);
    }
    // Exact declarations may fall outside both candidate lists, especially for
    // short names shared by many files. Admit them at the same rank-fusion scale
    // as a first-ranked lexical hit. Semantic mode has no lexical scale to
    // admit them at, so it stays pure cosine.
    if class == QueryClass::Symbol && config.rank.runs_lexical() {
        let _declaration_phase = Timer::new("declaration scan", config.timing);
        for (id, chunk) in chunks.iter().enumerate() {
            if filter.allows(chunk)
                && boosting::definition_multiplier(query, chunk) > 1.0
                && !scores.contains_key(&id)
            {
                let mut breakdown = initial();
                breakdown.exact_definition_rrf = (1.0 - blend) / (RRF_K + 1.0);
                breakdown.exact_definition = true;
                scores.insert(id, breakdown);
            }
        }
    }
    let natural_language = class == QueryClass::Question;
    let mut results: Vec<_> = scores
        .into_iter()
        .map(|(id, mut breakdown)| {
            let chunk = &chunks[id];
            breakdown.definition_boost = boosting::definition_multiplier(query, chunk);
            breakdown.name_boost = boosting::name_match_multiplier(query, chunk);
            breakdown.noise_penalty =
                penalties::noise_multiplier(chunk, natural_language, config.metadata_penalty);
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
    results
}

#[cfg(test)]
mod tests {
    use super::super::{ALPHA_NATURAL_LANGUAGE, ALPHA_SYMBOL};
    use super::*;
    use crate::search::chunking::declarations;
    use crate::search::types::SourceType;

    fn chunk(path: &str, content: &str) -> Chunk {
        Chunk {
            content: content.into(),
            file_path: path.into(),
            source_type: SourceType::Code,
            start_line: 1,
            end_line: 1,
            language: Some("rs".into()),
            is_test: false,
            declarations: declarations::from_text(content),
        }
    }

    /// A chunk in both halves is one result, fused at the sum of its two
    /// reciprocal ranks, and named `Hybrid`; one in a single half keeps only
    /// that half's rank. The numbers are the RRF scale, nothing calibrated.
    #[test]
    fn both_halves_fuse_once_and_named_by_where_the_chunk_matched() {
        let chunks = vec![
            chunk("src/a.rs", "let x = 1;"),
            chunk("src/b.rs", "let y = 2;"),
        ];
        let semantic = vec![(0usize, 0.9f32)];
        let lexical = vec![(0usize, 0.5f32), (1usize, 0.4f32)];

        let results = fuse(
            "how does the thing work",
            Candidates {
                semantic: &semantic,
                lexical: &lexical,
            },
            &chunks,
            QueryClass::Question,
            &Config::default(),
            Filter::Code,
            10,
        );

        assert_eq!(results.len(), 2, "the shared chunk appears once");
        assert_eq!(results[0].result.chunk.file_path, "src/a.rs");
        assert_eq!(results[0].result.match_type, MatchType::Hybrid);
        assert_eq!(results[1].result.match_type, MatchType::Lexical);
        // Rank 1 in both halves: blend/61 + (1 - blend)/61 = 1/61.
        assert!((results[0].result.score - 1.0 / (RRF_K + 1.0)).abs() < 1e-6);
    }

    /// A symbol query admits a declaration that neither candidate list returned,
    /// at first-rank lexical weight, and names it `Definition`.
    #[test]
    fn a_declaration_outside_both_lists_is_admitted_for_a_symbol() {
        let chunks = vec![chunk("src/a.rs", "pub fn Foo() {}\n")];
        let results = fuse(
            "Foo",
            Candidates {
                semantic: &[],
                lexical: &[],
            },
            &chunks,
            QueryClass::Symbol,
            &Config::default(),
            Filter::Code,
            10,
        );

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].result.match_type, MatchType::Definition);
        assert!(results[0].breakdown.exact_definition);
        // (1 - alpha) / (k + 1) at first rank, times the exported-declaration 3.0.
        let expected = (1.0 - ALPHA_SYMBOL) / (RRF_K + 1.0) * 3.0;
        assert!((results[0].result.score - expected).abs() < 1e-6);
    }

    /// In lexical mode the exact-declaration scan gets the whole first-rank
    /// lexical weight, which is what makes a bare identifier a grep-like lookup.
    #[test]
    fn lexical_mode_admits_a_declaration_at_full_lexical_weight() {
        let chunks = vec![chunk("src/a.rs", "pub fn Foo() {}\n")];
        let config = Config {
            rank: RankMode::Lexical,
            ..Config::default()
        };
        let results = fuse(
            "Foo",
            Candidates {
                semantic: &[],
                lexical: &[],
            },
            &chunks,
            QueryClass::Symbol,
            &config,
            Filter::Code,
            10,
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].result.match_type, MatchType::Definition);
        let expected = 3.0 / (RRF_K + 1.0);
        assert!((results[0].result.score - expected).abs() < 1e-6);
    }

    /// Semantic mode has no lexical scale to admit declarations at, so it stays
    /// pure cosine even for a symbol-shaped query.
    #[test]
    fn semantic_mode_does_not_admit_exact_declarations() {
        let chunks = vec![chunk("src/a.rs", "pub fn Foo() {}\n")];
        let config = Config {
            rank: RankMode::Semantic,
            ..Config::default()
        };
        let results = fuse(
            "Foo",
            Candidates {
                semantic: &[],
                lexical: &[],
            },
            &chunks,
            QueryClass::Symbol,
            &config,
            Filter::Code,
            10,
        );
        assert!(results.is_empty());
    }

    /// The declaration admission obeys the filter: a chunk the query may not
    /// return cannot enter through the back door.
    #[test]
    fn the_declaration_scan_respects_the_filter() {
        let chunks = vec![chunk("src/a.rs", "pub fn Foo() {}\n")];
        let admitted = fuse(
            "Foo",
            Candidates {
                semantic: &[],
                lexical: &[],
            },
            &chunks,
            QueryClass::Symbol,
            &Config::default(),
            Filter::Code,
            10,
        );
        assert_eq!(admitted.len(), 1);

        let excluded = fuse(
            "Foo",
            Candidates {
                semantic: &[],
                lexical: &[],
            },
            &chunks,
            QueryClass::Symbol,
            &Config::default(),
            Filter::Docs,
            10,
        );
        assert!(excluded.is_empty(), "a code chunk is not a Docs result");
    }

    /// The result is capped at `top_k`, best first; the question blend weights
    /// the two halves by [`ALPHA_NATURAL_LANGUAGE`], not by the symbol value.
    #[test]
    fn results_are_capped_and_ordered_best_first() {
        let chunks = vec![
            chunk("a.rs", "let a = 1;"),
            chunk("b.rs", "let b = 2;"),
            chunk("c.rs", "let c = 3;"),
        ];
        let semantic = vec![(0usize, 1.0f32), (1usize, 0.9f32), (2usize, 0.8f32)];
        let results = fuse(
            "query text here",
            Candidates {
                semantic: &semantic,
                lexical: &[],
            },
            &chunks,
            QueryClass::Question,
            &Config::default(),
            Filter::Code,
            2,
        );

        assert_eq!(results.len(), 2, "capped at top_k");
        assert_eq!(results[0].result.chunk.file_path, "a.rs");
        assert_eq!(results[1].result.chunk.file_path, "b.rs");
        // Semantic-only, so the blend is the semantic share of the first rank.
        let expected = ALPHA_NATURAL_LANGUAGE / (RRF_K + 1.0);
        assert!((results[0].result.score - expected).abs() < 1e-6);
    }
}
