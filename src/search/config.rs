//! Every tunable in one place.
//!
//! Ranking has several switches that were added to measure a change against
//! the suites. Reading them here means the hot path never touches the
//! environment, and tests can build a configuration instead of mutating the
//! process environment.
//!
//! The variable/default/effect table is in `README.md#configuration` and is
//! deliberately not repeated here: a second hand-typed copy is a second thing
//! to forget. A test parses that table, so a default that drifts from the
//! documentation fails the build. An environment override that is not a valid
//! value for its variable is an error — there is no silent fallback.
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
use anyhow::{bail, Context, Result};
#[cfg(test)]
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::str::FromStr;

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

fn flag(name: &str, raw: Option<&str>, default: bool) -> Result<bool> {
    match raw {
        None => Ok(default),
        Some("0") | Some("false") | Some("no") => Ok(false),
        Some("1") | Some("true") | Some("yes") => Ok(true),
        Some(value) => bail!("{name} must be 1/true/yes or 0/false/no, got {value:?}"),
    }
}

fn number<T>(name: &str, raw: Option<&str>, default: T) -> Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    match raw {
        None => Ok(default),
        Some(value) => value
            .parse()
            .with_context(|| format!("{name} must be a number, got {value:?}")),
    }
}

fn size(name: &str, raw: Option<&str>, default: usize, minimum: usize) -> Result<usize> {
    let value = number(name, raw, default)?;
    if value < minimum {
        bail!("{name} must be at least {minimum}, got {value}");
    }
    Ok(value)
}

fn alpha(name: &str, raw: Option<&str>, default: Option<f32>) -> Result<Option<f32>> {
    let Some(value) = raw else {
        return Ok(default);
    };
    let parsed: f32 = value
        .parse()
        .with_context(|| format!("{name} must be a number between 0 and 1, got {value:?}"))?;
    if !(0.0..=1.0).contains(&parsed) {
        bail!("{name} must be between 0 and 1, got {parsed}");
    }
    Ok(Some(parsed))
}

/// An empty path is unset, the same rule the cache directory follows.
fn path(raw: Option<OsString>) -> Option<PathBuf> {
    raw.filter(|value| !value.is_empty()).map(PathBuf::from)
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let default = Self::default();
        Ok(Self {
            chunk_chars: size(
                "ONESEARCH_CHUNK_CHARS",
                std::env::var("ONESEARCH_CHUNK_CHARS").ok().as_deref(),
                default.chunk_chars,
                200,
            )?,
            model_path: path(std::env::var_os("ONESEARCH_MODEL_PATH")),
            path_terms: flag(
                "ONESEARCH_PATH_TERMS",
                std::env::var("ONESEARCH_PATH_TERMS").ok().as_deref(),
                default.path_terms,
            )?,
            metadata_penalty: flag(
                "ONESEARCH_METADATA_PENALTY",
                std::env::var("ONESEARCH_METADATA_PENALTY").ok().as_deref(),
                default.metadata_penalty,
            )?,
            timing: flag(
                "ONESEARCH_TIMING",
                std::env::var("ONESEARCH_TIMING").ok().as_deref(),
                default.timing,
            )?,
            progress: flag(
                "ONESEARCH_PROGRESS",
                std::env::var("ONESEARCH_PROGRESS").ok().as_deref(),
                default.progress,
            )?,
            min_candidates: number(
                "ONESEARCH_MIN_CANDIDATES",
                std::env::var("ONESEARCH_MIN_CANDIDATES").ok().as_deref(),
                default.min_candidates,
            )?,
            symbol_candidates: number(
                "ONESEARCH_SYMBOL_CANDIDATES",
                std::env::var("ONESEARCH_SYMBOL_CANDIDATES").ok().as_deref(),
                default.symbol_candidates,
            )?,
            bm25: Bm25Params {
                k1: number(
                    "ONESEARCH_BM25_K1",
                    std::env::var("ONESEARCH_BM25_K1").ok().as_deref(),
                    Bm25Params::default().k1,
                )?,
                b: number(
                    "ONESEARCH_BM25_B",
                    std::env::var("ONESEARCH_BM25_B").ok().as_deref(),
                    Bm25Params::default().b,
                )?,
                query_tf: flag(
                    "ONESEARCH_QUERY_TF",
                    std::env::var("ONESEARCH_QUERY_TF").ok().as_deref(),
                    Bm25Params::default().query_tf,
                )?,
                plain_emphasis: number(
                    "ONESEARCH_PLAIN_EMPHASIS",
                    std::env::var("ONESEARCH_PLAIN_EMPHASIS").ok().as_deref(),
                    Bm25Params::default().plain_emphasis,
                )?,
            },
            alpha: alpha(
                "ONESEARCH_ALPHA",
                std::env::var("ONESEARCH_ALPHA").ok().as_deref(),
                default.alpha,
            )?,
        })
    }
}

/// The `## Configuration` table, as variable -> documented default.
#[cfg(test)]
fn documented_defaults() -> BTreeMap<String, String> {
    let doc = include_str!("../../README.md");
    let section = doc
        .split("## Configuration")
        .nth(1)
        .expect("README.md has a `## Configuration` section");
    let section = section.split("\n## ").next().unwrap_or(section);
    let mut map = BTreeMap::new();
    for line in section.lines().map(str::trim) {
        if !line.starts_with('|') {
            continue;
        }
        let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() < 2 {
            continue;
        }
        let names = cells[0]
            .split(',')
            .map(|cell| cell.trim().trim_matches('`'));
        let values = cells[1].split(',').map(str::trim);
        for (name, value) in names.zip(values) {
            if name.starts_with("ONESEARCH_") || name.starts_with("ONELOOP_") {
                map.insert(name.to_owned(), value.to_owned());
            }
        }
    }
    map
}

#[cfg(test)]
fn on_off(value: bool) -> String {
    if value {
        "on".to_owned()
    } else {
        "off".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_documented_table() {
        let doc = documented_defaults();
        let config = Config::default();
        let expected = [
            ("ONESEARCH_PATH_TERMS", on_off(config.path_terms)),
            ("ONESEARCH_ALPHA", "auto".to_owned()),
            (
                "ONESEARCH_MIN_CANDIDATES",
                config.min_candidates.to_string(),
            ),
            (
                "ONESEARCH_SYMBOL_CANDIDATES",
                config.symbol_candidates.to_string(),
            ),
            ("ONESEARCH_CHUNK_CHARS", config.chunk_chars.to_string()),
            ("ONESEARCH_BM25_K1", config.bm25.k1.to_string()),
            ("ONESEARCH_BM25_B", config.bm25.b.to_string()),
            (
                "ONESEARCH_PLAIN_EMPHASIS",
                config.bm25.plain_emphasis.to_string(),
            ),
            ("ONESEARCH_QUERY_TF", on_off(config.bm25.query_tf)),
            (
                "ONESEARCH_METADATA_PENALTY",
                on_off(config.metadata_penalty),
            ),
            ("ONESEARCH_PROGRESS", on_off(config.progress)),
            ("ONESEARCH_TIMING", on_off(config.timing)),
        ];
        for (name, value) in expected {
            assert_eq!(
                doc.get(name).map(String::as_str),
                Some(value.as_str()),
                "{name}"
            );
        }
        let model = doc
            .get("ONESEARCH_MODEL_PATH")
            .expect("README documents the model override");
        assert!(model.starts_with("unset"), "ONESEARCH_MODEL_PATH: {model}");
    }

    #[test]
    fn valid_overrides_are_accepted() {
        assert!(flag("X", Some("yes"), false).unwrap());
        assert!(!flag("X", Some("0"), true).unwrap());
        assert_eq!(number("X", Some("42"), 1).unwrap(), 42);
        assert_eq!(size("X", Some("750"), 1, 200).unwrap(), 750);
        assert_eq!(alpha("X", Some("0.4"), None).unwrap(), Some(0.4));
        assert_eq!(path(Some(OsString::new())), None);
    }

    #[test]
    fn invalid_overrides_are_errors() {
        assert!(flag("X", Some("maybe"), true).is_err());
        assert!(number::<usize>("X", Some("nope"), 1).is_err());
        assert!(size("X", Some("100"), 750, 200).is_err());
        assert!(alpha("X", Some("1.5"), None).is_err());
        assert!(alpha("X", Some("fast"), None).is_err());

        let err = flag("ONESEARCH_TIMING", Some("maybe"), true).unwrap_err();
        assert!(err.to_string().contains("ONESEARCH_TIMING"));
    }
}
