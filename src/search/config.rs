//! Every tunable in one place.
//!
//! Ranking has several switches that were added to measure a change against
//! the suites. Reading them here means the hot path never touches the
//! environment, and tests can build a configuration without mutating the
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

/// File-name conventions used by the path penalty to recognise a test.
///
/// Fixed ranking policy, not environment knobs. They live in the configuration
/// module rather than in `languages` because `languages` is hashed into the
/// snapshot identity: changing a test-name heuristic must not discard every
/// stored chunk and vector.
pub const TEST_FILE_PREFIXES: &[&str] = &["test_", "tests_"];
pub const TEST_FILE_INFIXES: &[&str] = &[".test.", ".spec.", ".stories."];
pub const TEST_FILE_SUFFIXES: &[&str] = &[
    "_test.py",
    "_test.go",
    "_test.rb",
    "_test.c",
    "_test.cpp",
    "_test.lua",
    "_test.dart",
    "_spec.rb",
    "_spec.lua",
    "_spec.rs",
];
/// Extensions using class-based test names like `FooTest`.
pub const CLASS_TEST_EXTENSIONS: &[&str] = &["java", "kt", "swift", "cs", "scala", "dart", "php"];
pub const CLASS_TEST_SUFFIXES: &[&str] = &["Test", "Tests", "Spec", "Specs", "Suite", "Suites"];

fn text<F: Fn(&str) -> Option<OsString>>(get: &F, name: &str) -> Option<String> {
    get(name).map(|value| value.to_string_lossy().into_owned())
}

fn flag<F: Fn(&str) -> Option<OsString>>(get: &F, name: &str, default: bool) -> Result<bool> {
    match text(get, name).as_deref() {
        None => Ok(default),
        Some("0") | Some("false") | Some("no") => Ok(false),
        Some("1") | Some("true") | Some("yes") => Ok(true),
        Some(value) => bail!("{name} must be 1/true/yes or 0/false/no, got {value:?}"),
    }
}

fn number<T, F>(get: &F, name: &str, default: T) -> Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
    F: Fn(&str) -> Option<OsString>,
{
    match text(get, name) {
        None => Ok(default),
        Some(value) => value
            .parse()
            .with_context(|| format!("{name} must be a number, got {value:?}")),
    }
}

fn size<F: Fn(&str) -> Option<OsString>>(
    get: &F,
    name: &str,
    default: usize,
    minimum: usize,
) -> Result<usize> {
    let value = number(get, name, default)?;
    if value < minimum {
        bail!("{name} must be at least {minimum}, got {value}");
    }
    Ok(value)
}

fn positive<F: Fn(&str) -> Option<OsString>>(get: &F, name: &str, default: f32) -> Result<f32> {
    let value = number(get, name, default)?;
    if !value.is_finite() || value <= 0.0 {
        bail!("{name} must be a finite number above 0, got {value}");
    }
    Ok(value)
}

fn unit<F: Fn(&str) -> Option<OsString>>(get: &F, name: &str, default: f32) -> Result<f32> {
    let value = number(get, name, default)?;
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        bail!("{name} must be a number between 0 and 1, got {value}");
    }
    Ok(value)
}

fn alpha<F: Fn(&str) -> Option<OsString>>(
    get: &F,
    name: &str,
    default: Option<f32>,
) -> Result<Option<f32>> {
    let Some(value) = text(get, name) else {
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
fn path<F: Fn(&str) -> Option<OsString>>(get: &F, name: &str) -> Option<PathBuf> {
    get(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var_os(name))
    }

    /// Parse from any lookup, so a test can supply overrides without touching
    /// the process environment that every other test shares.
    pub fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> Result<Self> {
        let get = &get;
        let default = Self::default();
        Ok(Self {
            chunk_chars: size(get, "ONESEARCH_CHUNK_CHARS", default.chunk_chars, 200)?,
            model_path: path(get, "ONESEARCH_MODEL_PATH"),
            path_terms: flag(get, "ONESEARCH_PATH_TERMS", default.path_terms)?,
            metadata_penalty: flag(get, "ONESEARCH_METADATA_PENALTY", default.metadata_penalty)?,
            timing: flag(get, "ONESEARCH_TIMING", default.timing)?,
            progress: flag(get, "ONESEARCH_PROGRESS", default.progress)?,
            min_candidates: size(get, "ONESEARCH_MIN_CANDIDATES", default.min_candidates, 1)?,
            symbol_candidates: size(
                get,
                "ONESEARCH_SYMBOL_CANDIDATES",
                default.symbol_candidates,
                1,
            )?,
            bm25: Bm25Params {
                k1: positive(get, "ONESEARCH_BM25_K1", Bm25Params::default().k1)?,
                b: unit(get, "ONESEARCH_BM25_B", Bm25Params::default().b)?,
                query_tf: flag(get, "ONESEARCH_QUERY_TF", Bm25Params::default().query_tf)?,
                plain_emphasis: size(
                    get,
                    "ONESEARCH_PLAIN_EMPHASIS",
                    Bm25Params::default().plain_emphasis,
                    1,
                )?,
            },
            alpha: alpha(get, "ONESEARCH_ALPHA", default.alpha)?,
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
        let overrides = [
            ("ONESEARCH_CHUNK_CHARS", "750"),
            ("ONESEARCH_TIMING", "yes"),
            ("ONESEARCH_PROGRESS", "0"),
            ("ONESEARCH_BM25_K1", "1.5"),
            ("ONESEARCH_ALPHA", "0.4"),
            ("ONESEARCH_MODEL_PATH", "/models/potion"),
        ];
        let config = Config::from_lookup(|name| {
            overrides
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        })
        .unwrap();
        assert_eq!(config.chunk_chars, 750);
        assert!(config.timing);
        assert!(!config.progress);
        assert_eq!(config.bm25.k1, 1.5);
        assert_eq!(config.alpha, Some(0.4));
        assert_eq!(config.model_path, Some(PathBuf::from("/models/potion")));
    }

    #[test]
    fn invalid_overrides_are_errors() {
        for value in ["maybe", "2", ""] {
            let error = Config::from_lookup(|name| {
                (name == "ONESEARCH_TIMING").then(|| OsString::from(value))
            })
            .unwrap_err();
            assert!(
                error.to_string().contains("ONESEARCH_TIMING"),
                "{value}: {error}"
            );
        }
        for value in ["nope", "100", "1.5", "fast"] {
            assert!(Config::from_lookup(|name| {
                (name == "ONESEARCH_ALPHA").then(|| OsString::from(value))
            })
            .is_err());
        }
        // A number is not necessarily a valid setting: depths and BM25
        // parameters have ranges, and a bad one would silently change ranking.
        for (name, value) in [
            ("ONESEARCH_MIN_CANDIDATES", "0"),
            ("ONESEARCH_SYMBOL_CANDIDATES", "0"),
            ("ONESEARCH_BM25_K1", "0"),
            ("ONESEARCH_BM25_K1", "-1"),
            ("ONESEARCH_BM25_K1", "NaN"),
            ("ONESEARCH_BM25_B", "-0.1"),
            ("ONESEARCH_BM25_B", "1.5"),
            ("ONESEARCH_PLAIN_EMPHASIS", "0"),
        ] {
            let error = Config::from_lookup(|key| (key == name).then(|| OsString::from(value)))
                .unwrap_err();
            assert!(error.to_string().contains(name), "{name}={value}: {error}");
        }
    }
}
