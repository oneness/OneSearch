//! Every tunable in one place.
//!
//! Ranking has several switches that were added to measure a change against
//! the suites. Reading them here means the hot path never touches the
//! environment, the defaults are visible in one table, and tests can build a
//! configuration instead of mutating the process environment.
//!
//! | variable | default | effect |
//! |---|---|---|
//! | `ONELOOP_SEARCH_CACHE_DIR` | `~/.cache/onesearch` | where the snapshot lives |
//! | `ONESEARCH_MODEL_PATH` | unset (Hub repository) | load a local model directory, e.g. a pinned revision |
//! | `ONESEARCH_PATH_TERMS` | on | index file stem and parent directory too |
//! | `ONESEARCH_CHUNK_CHARS` | 750 | code chunk size; part of the cache identity |
//! | `ONESEARCH_MIN_CANDIDATES` | 50 | candidate depth for natural-language queries |
//! | `ONESEARCH_SYMBOL_CANDIDATES` | 25 | candidate depth for exact identifiers |
//! | `ONESEARCH_BM25_K1` / `ONESEARCH_BM25_B` | 1.2 / 0.9 | BM25 saturation and length norm |
//! | `ONESEARCH_QUERY_TF` | on | weight query terms by their frequency |
//! | `ONESEARCH_PLAIN_EMPHASIS` | 3 | times a plain identifier is counted |
//! | `ONESEARCH_METADATA_PENALTY` | on | damp launch/config metadata in NL search |
//! | `ONESEARCH_ALPHA` | auto | semantic/lexical blend (0.3 symbols, 0.4 NL) |
//! | `ONESEARCH_TIMING` | off | print per-phase timings (walk, read, chunk, embed, cache, query) |
//! | `ONESEARCH_PROGRESS` | on | draw an indexing progress line on stderr |
//!
//! Under the current BM25 defaults, `ONESEARCH_QUERY_TF` and
//! `ONESEARCH_METADATA_PENALTY` both help and are on. The matrix is cheap to
//! repeat, and earlier verdicts on these switches flipped once BM25 changed, so
//! re-measure rather than trust an old conclusion.
//!
//! Four reranking boosts (file coherence, file-stem match, embedded symbol,
//! signature match) and an additive path boost were **removed** rather than
//! kept behind switches: measurement rejected them, file coherence most of all.
//! The reasoning is recorded in `docs/baseline.md`.

use crate::search::chunking;
use crate::search::index::bm25::Bm25Params;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    /// Chunk size for code files, in characters. Part of the cache identity:
    /// it changes every stored chunk, and the digest cannot see it because it is
    /// a number rather than something in the source of the chunker.
    pub chunk_chars: usize,
    /// A local model directory instead of the Hub repository, which is the only
    /// way to actually enforce the pinned revision. Part of the cache identity:
    /// a checkout swapped in place would otherwise reuse the old model's vectors.
    pub model_path: Option<PathBuf>,
    pub path_terms: bool,
    pub metadata_penalty: bool,
    pub timing: bool,
    /// Draw an indexing progress line on stderr.
    pub progress: bool,
    /// Candidate depth for natural-language queries.
    pub min_candidates: usize,
    /// Candidate depth for exact identifier queries.
    pub symbol_candidates: usize,
    pub bm25: Bm25Params,
    /// Overrides the semantic/lexical blend for every query class.
    pub alpha: Option<f32>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            chunk_chars: chunking::MAX_CHARS,
            model_path: None,
            path_terms: true,
            // Re-measured under the current BM25 defaults: dampening launch
            // and config metadata now helps rather than being neutral.
            metadata_penalty: true,
            timing: false,
            progress: true,
            min_candidates: 50,
            symbol_candidates: 25,
            bm25: Bm25Params::default(),
            alpha: None,
        }
    }
}

/// `1/true/yes` and `0/false/no`; anything else keeps the default.
fn flag(name: &str, default: bool) -> bool {
    match std::env::var(name).ok().as_deref() {
        None => default,
        Some("0") | Some("false") | Some("no") => false,
        Some("1") | Some("true") | Some("yes") => true,
        Some(_) => default,
    }
}

fn number<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// A number that is only taken when it is at least `minimum`. A chunk size below
/// it would cut source into fragments too small to rank or read, so a value that
/// low is treated as a typo and the default stands.
fn size(name: &str, default: usize, minimum: usize) -> usize {
    let value = number(name, default);
    if value >= minimum {
        value
    } else {
        default
    }
}

/// A path from the environment, with an empty value treated as unset — the same
/// rule the cache directory follows.
fn path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

impl Config {
    pub fn from_env() -> Self {
        let default = Self::default();
        Self {
            chunk_chars: size("ONESEARCH_CHUNK_CHARS", default.chunk_chars, 200),
            model_path: path("ONESEARCH_MODEL_PATH"),
            path_terms: flag("ONESEARCH_PATH_TERMS", default.path_terms),
            metadata_penalty: flag("ONESEARCH_METADATA_PENALTY", default.metadata_penalty),
            timing: flag("ONESEARCH_TIMING", default.timing),
            progress: flag("ONESEARCH_PROGRESS", default.progress),
            min_candidates: number("ONESEARCH_MIN_CANDIDATES", default.min_candidates),
            symbol_candidates: number("ONESEARCH_SYMBOL_CANDIDATES", default.symbol_candidates),
            bm25: Bm25Params {
                k1: number("ONESEARCH_BM25_K1", Bm25Params::default().k1),
                b: number("ONESEARCH_BM25_B", Bm25Params::default().b),
                query_tf: flag("ONESEARCH_QUERY_TF", Bm25Params::default().query_tf),
                plain_emphasis: number(
                    "ONESEARCH_PLAIN_EMPHASIS",
                    Bm25Params::default().plain_emphasis,
                ),
            },
            alpha: std::env::var("ONESEARCH_ALPHA")
                .ok()
                .and_then(|value| value.parse().ok()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_documented_table() {
        let config = Config::default();
        assert_eq!(config.chunk_chars, crate::search::chunking::MAX_CHARS);
        assert!(config.model_path.is_none());
        assert!(config.path_terms);
        assert!(config.metadata_penalty && config.bm25.query_tf);
        assert!(config.progress);
        assert_eq!(config.min_candidates, 50);
        assert_eq!(config.symbol_candidates, 25);
        assert_eq!(config.bm25.k1, 1.2);
        assert_eq!(config.bm25.b, 0.9);
        assert_eq!(config.bm25.plain_emphasis, 3);
    }
}
