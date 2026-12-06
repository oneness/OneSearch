//! `find_related`: neighbours of a known location, found by the seed's own words.
//!
//! Each judgment is a seed (`file_path` + `line`) plus the files a reader would
//! call "related". The corpus is checked in under `tests/fixtures/find-related`,
//! so the judgments cannot drift with someone else's checkout. The expectations
//! are properties — the expected neighbours appear within `top_k`, scores
//! descend, the seed is excluded — rather than an exact ordering, so they do not
//! depend on chunk ids.
// Integration-test helpers intentionally expect: a failed setup or assertion
// should abort with its message rather than hand an Err to a passing test.
#![allow(clippy::expect_used)]

use onesearch::search::{
    filter::Filter,
    index::persist,
    types::{Chunk, SourceType},
};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Judgment {
    file_path: String,
    line: u32,
    /// Substring that must appear on the judged line, so a moved line fails
    /// loudly instead of silently resolving to a different chunk.
    anchor: String,
    top_k: usize,
    kind: String,
    /// Every listed file must appear among the top `top_k` related chunks.
    expect: Vec<String>,
    /// Files that must **not** appear: a neighbour in another language, or one
    /// that only repeats the seed's words. Absent means nothing is forbidden.
    #[serde(default)]
    forbid: Vec<String>,
}

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/find-related")
}

fn judgments() -> Vec<Judgment> {
    serde_json::from_str(include_str!("find-related-fixtures.json"))
        .expect("checked-in find-related fixture JSON must be valid")
}

/// The seed line must exist and still hold its anchor, and every expected
/// neighbour must be a real file, or the judgment is meaningless.
#[test]
fn find_related_judgments_are_truthful() {
    let root = fixture_root();
    for judgment in judgments() {
        let file = root.join(&judgment.file_path);
        let content =
            std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let line = content
            .lines()
            .nth(judgment.line.checked_sub(1).expect("lines start at 1") as usize)
            .unwrap_or_else(|| panic!("{}:{} missing", file.display(), judgment.line));
        assert!(
            line.contains(&judgment.anchor),
            "{}:{} does not contain anchor {:?}",
            file.display(),
            judgment.line,
            judgment.anchor
        );
        assert!(
            !judgment.expect.is_empty(),
            "{}:{} has no expected neighbour",
            judgment.file_path,
            judgment.line
        );
        for expected in &judgment.expect {
            assert!(
                root.join(expected).is_file(),
                "expected neighbour {expected} is not a fixture file"
            );
        }
        for forbidden in &judgment.forbid {
            assert!(
                root.join(forbidden).is_file(),
                "forbidden file {forbidden} is not a fixture file"
            );
        }
    }
}

#[test]
fn find_related_resolves_bad_locations_to_nothing() {
    let (index, _) = persist::refresh(&persist::Corpus::code_only(fixture_root())).unwrap();
    assert!(
        index.resolve_chunk("src/tools/mod.rs", 0).is_none(),
        "line 0"
    );
    assert!(
        index.resolve_chunk("src/tools/mod.rs", 10_000).is_none(),
        "past the file"
    );
    assert!(
        index.resolve_chunk("src/does/not/exist.rs", 1).is_none(),
        "unknown file"
    );
}

#[test]
fn find_related_returns_the_expected_neighbours() {
    let (index, _) = persist::refresh(&persist::Corpus::code_only(fixture_root())).unwrap();
    for judgment in judgments() {
        let seed = index
            .resolve_chunk(&judgment.file_path, judgment.line)
            .unwrap_or_else(|| {
                panic!(
                    "{}:{} resolved to no chunk",
                    judgment.file_path, judgment.line
                )
            });
        let seed_chunk = &index.chunks()[seed];
        let results = index
            .find_related(seed, judgment.top_k, Filter::Code)
            .unwrap();

        // Invariants independent of the fixture's content.
        assert!(
            !results.is_empty(),
            "{}:{} returned no neighbours",
            judgment.file_path,
            judgment.line
        );
        assert!(
            results
                .iter()
                .all(|r| r.chunk.source_type == SourceType::Code),
            "a non-code chunk leaked into a code-only find_related"
        );
        assert!(
            results
                .windows(2)
                .all(|pair| pair[0].score >= pair[1].score),
            "scores must be descending"
        );
        assert!(
            results.iter().all(|result| {
                (result.chunk.file_path.as_str(), result.chunk.start_line)
                    != (seed_chunk.file_path.as_str(), seed_chunk.start_line)
            }),
            "the seed chunk must not appear in its own neighbours"
        );

        let paths: Vec<&str> = results.iter().map(|r| r.chunk.file_path.as_str()).collect();
        for expected in &judgment.expect {
            assert!(
                paths.iter().any(|path| path == expected),
                "{} {}:{}: expected {expected} within top {}, got {paths:?}",
                judgment.kind,
                judgment.file_path,
                judgment.line,
                judgment.top_k,
            );
        }
        for forbidden in &judgment.forbid {
            assert!(
                !paths.iter().any(|path| path == forbidden),
                "{} {}:{}: {forbidden} is not a neighbour but appeared in {paths:?}",
                judgment.kind,
                judgment.file_path,
                judgment.line,
            );
        }
    }
}

/// The CLI entry point resolves the same way the library does: the seed chunk
/// is the one whose span contains the line.
#[test]
fn resolved_seed_contains_the_judged_line() {
    let (index, _) = persist::refresh(&persist::Corpus::code_only(fixture_root())).unwrap();
    for judgment in judgments() {
        let id = index
            .resolve_chunk(&judgment.file_path, judgment.line)
            .unwrap();
        let chunk: &Chunk = &index.chunks()[id];
        assert_eq!(chunk.file_path, judgment.file_path);
        assert!(
            chunk.start_line <= judgment.line && judgment.line <= chunk.end_line,
            "{}:{} outside resolved span {}-{}",
            judgment.file_path,
            judgment.line,
            chunk.start_line,
            chunk.end_line
        );
    }
}
