//! Warm in-process latency, measured instead of asserted.
//!
//! This is the replacement for the old Python benchmark scripts: it uses the
//! library directly, so it measures the shape a OneLoop tool would have (one
//! process, one index, many queries) rather than process startup. It is
//! `#[ignore]`d because wall-clock numbers are machine-dependent and must never
//! fail a build; run it explicitly and read them against `docs/baseline.md`:
//!
//! ```text
//! cargo test --release --test perf -- --ignored --nocapture
//! ```
//!
//! Quote release numbers only. A debug binary is several times slower and its
//! timings describe the compiler. The corpus is this repository, so the numbers
//! are comparable across runs but not to a large checkout.

// Integration-test helpers intentionally expect: a failed setup or assertion
// should abort with its message rather than hand an Err to a passing test.
#![allow(clippy::expect_used)]

use onesearch::search::{
    config::Config,
    embed,
    filter::Filter,
    index::{persist, SearchIndex},
};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Both query classes: a bare identifier takes the symbol path, the rest take
/// the natural-language path, and the two have different costs.
const QUERIES: &[&str] = &[
    "SnapshotCache",
    "SearchIndex",
    "where is the snapshot cache path computed",
    "how are changed files re-embedded",
    "how is the chunk digest derived",
    "what happens when an unknown tool is executed",
    "how is a judged line resolved to an answer span",
    "where is the lexical index built",
];

const ROUNDS: usize = 5;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let index = ((sorted.len() as f64 - 1.0) * fraction).round() as usize;
    sorted[index]
}

fn measure(index: &SearchIndex, query: &str) -> f64 {
    let started = Instant::now();
    let results = index
        .search(query, 5, Filter::Code)
        .expect("search succeeds");
    assert!(!results.is_empty(), "{query:?} returned nothing");
    started.elapsed().as_secs_f64() * 1000.0
}

#[test]
#[ignore = "wall-clock measurement; run explicitly in release"]
fn warm_query_latency() {
    let cache = tempfile::tempdir().expect("temporary cache directory");
    std::env::set_var("ONELOOP_SEARCH_CACHE_DIR", cache.path());
    let corpus = persist::Corpus::code_only(repo_root());

    // Model load, before the index build hides it behind embedding.
    let started = Instant::now();
    embed::encode(&["warm".to_owned()], None).expect("model loads");
    eprintln!(
        "model load + first encode: {:.1} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );

    // First build embeds every file; second reads the snapshot and rebuilds the
    // lexical index, which is what a warm process actually pays.
    let (index, stats) =
        persist::refresh_with(&corpus, Config::default()).expect("corpus index builds");
    eprintln!(
        "index: {} chunks (rebuilt {}, reused {})",
        index.chunks().len(),
        stats.rebuilt,
        stats.reused
    );
    let started = Instant::now();
    let (_reloaded, warm_stats) =
        persist::refresh_with(&corpus, Config::default()).expect("warm reload builds");
    eprintln!(
        "snapshot reload: {:.1} ms (reused {}, rebuilt {})",
        started.elapsed().as_secs_f64() * 1000.0,
        warm_stats.reused,
        warm_stats.rebuilt
    );

    // The first search after the build pays any remaining lazy setup.
    let first = measure(&index, QUERIES[0]);
    let mut samples = Vec::with_capacity(QUERIES.len() * ROUNDS);
    for _ in 0..ROUNDS {
        for query in QUERIES {
            samples.push(measure(&index, query));
        }
    }
    samples.sort_by(f64::total_cmp);

    eprintln!(
        "first search: {first:.1} ms; warm: median {:.1} ms, p95 {:.1} ms, max {:.1} ms over {} queries",
        percentile(&samples, 0.5),
        percentile(&samples, 0.95),
        samples[samples.len() - 1],
        samples.len()
    );
}
