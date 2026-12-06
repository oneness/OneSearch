//! Score and order the candidates a query retrieved.
//!
//! Which chunks retrieval returned, and in what order, is decided in
//! [`crate::search::index`]. What happens *after* is here: reciprocal-rank
//! scoring of the lexical list, admission of exact declarations it missed, the
//! multipliers that re-weigh a chunk, and the final sort. It is a pure function
//! of the candidates and the corpus so its arithmetic can be asserted directly,
//! instead of only through an end-to-end ranking.

use super::{boosting, penalties, QueryClass, RRF_K};
use crate::search::config::Config;
use crate::search::filter::Filter;
use crate::search::types::{Chunk, ExplainedResult, MatchType, ScoreBreakdown, SearchResult};
use crate::timing::Timer;
use std::collections::HashMap;

/// Rank-score the candidates, apply the boosts, and return the top `top_k` as
/// explained results.
///
/// `class` and `config` decide the declaration admission and the noise penalty,
/// all from one place so they cannot disagree (see [`QueryClass`]).
pub(crate) fn fuse(
    query: &str,
    candidates: &[(usize, f32)],
    chunks: &[Chunk],
    class: QueryClass,
    config: &Config,
    filter: Filter,
    top_k: usize,
) -> Vec<ExplainedResult> {
    let mut scores = HashMap::<usize, ScoreBreakdown>::new();
    let initial = ScoreBreakdown::default;
    for (index, (id, _)) in candidates.iter().enumerate() {
        let breakdown = scores.entry(*id).or_insert_with(initial);
        breakdown.lexical_rank = Some(index + 1);
        breakdown.lexical_rrf = 1.0 / (RRF_K + index as f32 + 1.0);
    }
    // Exact declarations may fall outside the candidate list, especially for
    // short names shared by many files. Admit them at the same rank-fusion scale
    // as a first-ranked lexical hit.
    if class == QueryClass::Symbol {
        let _declaration_phase = Timer::new("declaration scan", config.timing);
        for (id, chunk) in chunks.iter().enumerate() {
            if filter.allows(chunk)
                && boosting::definition_multiplier(query, chunk) > 1.0
                && !scores.contains_key(&id)
            {
                let mut breakdown = initial();
                breakdown.exact_definition_rrf = 1.0 / (RRF_K + 1.0);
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
            let match_type = if breakdown.exact_definition {
                MatchType::Definition
            } else {
                MatchType::Lexical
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

    /// A chunk's score is its reciprocal rank on the RRF scale times its boosts;
    /// the numbers are a scale, nothing calibrated.
    #[test]
    fn the_first_candidate_scores_one_over_k_plus_one() {
        let chunks = vec![
            chunk("src/a.rs", "let x = 1;"),
            chunk("src/b.rs", "let y = 2;"),
        ];
        let candidates = vec![(0usize, 5.0f32), (1usize, 4.0f32)];
        let results = fuse(
            "how does the thing work",
            &candidates,
            &chunks,
            QueryClass::Question,
            &Config::default(),
            Filter::Code,
            10,
        );

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].result.chunk.file_path, "src/a.rs");
        assert_eq!(results[0].result.match_type, MatchType::Lexical);
        assert!((results[0].result.score - 1.0 / (RRF_K + 1.0)).abs() < 1e-6);
        assert!((results[1].result.score - 1.0 / (RRF_K + 2.0)).abs() < 1e-6);
    }

    /// A symbol query admits a declaration the candidate list missed, at
    /// first-rank weight, and names it `Definition`.
    #[test]
    fn a_declaration_outside_the_candidates_is_admitted_for_a_symbol() {
        let chunks = vec![chunk("src/a.rs", "pub fn Foo() {}\n")];
        let results = fuse(
            "Foo",
            &[],
            &chunks,
            QueryClass::Symbol,
            &Config::default(),
            Filter::Code,
            10,
        );

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].result.match_type, MatchType::Definition);
        assert!(results[0].breakdown.exact_definition);
        // First-rank weight, times the exported-declaration 3.0.
        let expected = 3.0 / (RRF_K + 1.0);
        assert!((results[0].result.score - expected).abs() < 1e-6);
    }

    /// A question does not get the declaration admission: a sentence naming a
    /// symbol must be ranked on its words, not on the declaration scan.
    #[test]
    fn a_question_does_not_admit_declarations() {
        let chunks = vec![chunk("src/a.rs", "pub fn Foo() {}\n")];
        let results = fuse(
            "where is Foo declared",
            &[],
            &chunks,
            QueryClass::Question,
            &Config::default(),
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
            &[],
            &chunks,
            QueryClass::Symbol,
            &Config::default(),
            Filter::Code,
            10,
        );
        assert_eq!(admitted.len(), 1);

        let excluded = fuse(
            "Foo",
            &[],
            &chunks,
            QueryClass::Symbol,
            &Config::default(),
            Filter::Docs,
            10,
        );
        assert!(excluded.is_empty(), "a code chunk is not a Docs result");
    }

    /// The result is capped at `top_k`, best first.
    #[test]
    fn results_are_capped_and_ordered_best_first() {
        let chunks = vec![
            chunk("a.rs", "let a = 1;"),
            chunk("b.rs", "let b = 2;"),
            chunk("c.rs", "let c = 3;"),
        ];
        let candidates = vec![(0usize, 3.0f32), (1usize, 2.0f32), (2usize, 1.0f32)];
        let results = fuse(
            "query text here",
            &candidates,
            &chunks,
            QueryClass::Question,
            &Config::default(),
            Filter::Code,
            2,
        );

        assert_eq!(results.len(), 2, "capped at top_k");
        assert_eq!(results[0].result.chunk.file_path, "a.rs");
        assert_eq!(results[1].result.chunk.file_path, "b.rs");
        let expected = 1.0 / (RRF_K + 1.0);
        assert!((results[0].result.score - expected).abs() < 1e-6);
    }
}
