//! Relevance suites.
//!
//! Every judgment is a query plus one or more answer locations ("the loader")
//! in a corpus that is checked into this repository. There is deliberately no
//! way to point the suites at a live checkout and no environment variable to
//! select one: a suite that measures someone else's working tree stops being a
//! test and becomes a measurement of whatever that tree happens to be today.
//!
//! Each location is resolved to its **full answer span** — the enclosing
//! definition together with the documentation comment attached to it — because
//! a result that returns the documented declaration, documentation included, is
//! a correct answer even when it does not touch the exact judged line. The same
//! rule is used by the mechanically derived benchmark, so the numbers are
//! comparable.
//!
//! Three modules, selected by the `cargo test` filter:
//!
//! | module     | runs                                              |
//! |------------|---------------------------------------------------|
//! | `code`     | every code corpus                                 |
//! | `sessions` | the session-log corpus                            |
//! | `all`      | every corpus                                      |
//!
//! ```text
//! cargo test --test baseline            # all three modules
//! cargo test --test baseline code       # one module
//! cargo test --test baseline -- --nocapture   # with per-case metrics
//! ```
//!
//! The corpora those modules run:
//!
//! | corpus           | fixtures               | judgments                      |
//! |------------------|------------------------|--------------------------------|
//! | `hermetic`       | `code/hermetic/`       | `baseline-hermetic.json`       |
//! | `rust`           | `code/rust/`           | `baseline-rust.json`           |
//! | `swift-js`       | `code/swift-js/`       | `baseline-swift-js.json`       |
//! | `cross-platform` | `code/cross-platform/` | `baseline-cross-platform.json` |
//! | `sessions`       | `sessions/`            | `baseline-sessions.json`       |
//!
//! Each corpus is indexed on its own, never merged with another. Judgments in
//! different corpora legitimately name the same query with different answers
//! (`Config` is a different declaration in `rust` and `cross-platform`), so one
//! shared index would make the suites contradict each other.
//!
//! Where the frozen corpora came from — they are copies of the files the
//! judgments name, taken from a working tree and committed here, so a suite
//! keeps measuring the revision it was judged on:
//!
//! | corpus           | source                     | frozen at |
//! |------------------|----------------------------|-----------|
//! | `hermetic`       | written for these suites   | —         |
//! | `rust`           | OneLoop                    | `d266763` |
//! | `swift-js`       | OneSwitch                  | `fb00db9` |
//! | `cross-platform` | OneScribe                  | `80e3953` |
//! | `sessions`       | written for these suites   | —         |
//!
//! Adding a corpus means adding a directory under `tests/fixtures/code`, a
//! `baseline-*.json` beside this file, and one `static Corpus` below.

use onesearch::search::{
    answer,
    index::{persist, SearchIndex},
    types::{Chunk, SearchResult, SourceType},
};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Deserialize, Clone)]
struct Alternative {
    expected_path: String,
    line: u32,
    anchor: String,
    reason: String,
}

#[derive(Deserialize)]
struct Case {
    query: String,
    source: String,
    expected_path: String,
    line: u32,
    #[serde(default)]
    expected_content: Option<String>,
    top_k: usize,
    kind: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    alternatives: Vec<Alternative>,
}

/// Whether a corpus is indexed as code or as session logs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Code,
    Sessions,
}

struct Corpus {
    name: &'static str,
    /// Directory under `tests/fixtures`.
    root: &'static str,
    judgments: &'static str,
    kind: Kind,
}

static HERMETIC: Corpus = Corpus {
    name: "hermetic",
    root: "code/hermetic",
    judgments: include_str!("baseline-hermetic.json"),
    kind: Kind::Code,
};

static RUST: Corpus = Corpus {
    name: "rust",
    root: "code/rust",
    judgments: include_str!("baseline-rust.json"),
    kind: Kind::Code,
};

static SWIFT_JS: Corpus = Corpus {
    name: "swift-js",
    root: "code/swift-js",
    judgments: include_str!("baseline-swift-js.json"),
    kind: Kind::Code,
};

static CROSS_PLATFORM: Corpus = Corpus {
    name: "cross-platform",
    root: "code/cross-platform",
    judgments: include_str!("baseline-cross-platform.json"),
    kind: Kind::Code,
};

static SESSIONS: Corpus = Corpus {
    name: "sessions",
    root: "sessions",
    judgments: include_str!("baseline-sessions.json"),
    kind: Kind::Sessions,
};

static CODE_CORPORA: &[&Corpus] = &[&HERMETIC, &RUST, &SWIFT_JS, &CROSS_PLATFORM];
static SESSION_CORPORA: &[&Corpus] = &[&SESSIONS];
static ALL_CORPORA: &[&Corpus] = &[&HERMETIC, &RUST, &SWIFT_JS, &CROSS_PLATFORM, &SESSIONS];

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

impl Corpus {
    fn root(&self) -> PathBuf {
        fixtures_root().join(self.root)
    }

    /// The corpus to index. A code corpus is tracked files only; a session
    /// corpus is a directory of `.jsonl` logs, and needs no Git checkout.
    fn sources(&self) -> persist::Corpus {
        let root = self.root();
        match self.kind {
            Kind::Code => persist::Corpus::code_only(root),
            Kind::Sessions => persist::Corpus::sessions_only(root),
        }
    }

    fn cases(&self) -> Vec<Case> {
        serde_json::from_str(self.judgments).expect("checked-in relevance suite JSON must be valid")
    }
}

/// Build (or reuse) the index of one corpus.
fn build(corpus: &Corpus) -> (SearchIndex, persist::Stats) {
    let started = Instant::now();
    let (index, stats) = persist::refresh(&corpus.sources()).expect("corpus index builds");
    eprintln!(
        "corpus {}: {} chunks in {:.2?} (reused {} rebuilt {} deleted {})",
        corpus.name,
        index.chunks.len(),
        started.elapsed(),
        stats.reused,
        stats.rebuilt,
        stats.deleted
    );
    (index, stats)
}

/// One answer location, resolved to inclusive 1-based lines.
#[derive(Clone, Debug)]
struct Target {
    file_path: String,
    start: u32,
    end: u32,
    role: Option<String>,
}

fn resolve(root: &Path, source: &str, path: &str, line: u32, role: Option<&str>) -> Target {
    let file = root.join(path);
    let (start, end) = answer::span_in_file(&file, line as usize, true)
        .map(|(start, end)| (start as u32, end as u32))
        .unwrap_or((line, line));
    Target {
        file_path: if source == "session" {
            format!("session:{path}")
        } else {
            path.to_owned()
        },
        start,
        end,
        role: role.map(str::to_owned),
    }
}

fn hit(chunk: &Chunk, target: &Target) -> bool {
    let expected_path = target
        .file_path
        .strip_prefix("session:")
        .unwrap_or(&target.file_path);
    chunk.file_path == expected_path
        && chunk.source_type
            == if target.file_path.starts_with("session:") {
                SourceType::Session
            } else {
                SourceType::Code
            }
        && chunk.start_line <= target.end
        && chunk.end_line >= target.start
        && target
            .role
            .as_deref()
            .is_none_or(|role| chunk.content.starts_with(role))
}

fn rank_in(results: &[SearchResult], targets: &[Target]) -> Option<usize> {
    results
        .iter()
        .position(|result| targets.iter().any(|target| hit(&result.chunk, target)))
        .map(|position| position + 1)
}

struct Judgment {
    case: Case,
    primary: Vec<Target>,
    acceptable: Vec<Target>,
}

impl Judgment {
    fn primary_rank(&self, results: &[SearchResult]) -> Option<usize> {
        rank_in(results, &self.primary)
    }

    /// Primary target or any reviewed alternative location.
    fn acceptable_rank(&self, results: &[SearchResult]) -> Option<usize> {
        rank_in(results, &self.acceptable)
    }

    fn contains(&self, chunk: &Chunk, primary_only: bool) -> bool {
        let targets = if primary_only {
            &self.primary
        } else {
            &self.acceptable
        };
        targets.iter().any(|target| hit(chunk, target))
    }
}

fn judgments(corpus: &Corpus, root: &Path) -> Vec<Judgment> {
    corpus
        .cases()
        .into_iter()
        .map(|case| {
            let primary = resolve(
                root,
                &case.source,
                &case.expected_path,
                case.line,
                case.role.as_deref(),
            );
            let mut acceptable = vec![primary.clone()];
            if case.kind == "natural-language" {
                acceptable.extend(
                    case.alternatives
                        .iter()
                        .map(|alt| resolve(root, &case.source, &alt.expected_path, alt.line, None)),
                );
            }
            Judgment {
                case,
                primary: vec![primary],
                acceptable,
            }
        })
        .collect()
}

/// Every judged file and line must still exist and still hold the text the
/// judgment is about, or the suite is measuring something else.
fn check_judgments(corpus: &Corpus) {
    let root = corpus.root();
    let root = root.as_path();
    let cases = corpus.cases();
    for case in &cases {
        let file = root.join(&case.expected_path);
        let content =
            std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let line = content
            .lines()
            .nth(case.line.checked_sub(1).expect("line numbers start at 1") as usize)
            .unwrap_or_else(|| panic!("{}:{} missing", file.display(), case.line));
        if let Some(role) = &case.role {
            let entry: serde_json::Value =
                serde_json::from_str(line).expect("judged line is a JSONL record");
            let name = role.trim_end_matches(':');
            let text = entry["message"][name]["content"]
                .as_str()
                .unwrap_or_else(|| {
                    panic!("{}:{} is not a {name} message", file.display(), case.line)
                });
            if let Some(expected) = &case.expected_content {
                assert!(
                    text.contains(expected),
                    "{}:{} no longer contains expected text",
                    file.display(),
                    case.line
                );
            }
        } else if case.kind == "symbol" {
            assert!(
                line.contains(&case.query),
                "{}:{} does not contain symbol {}",
                file.display(),
                case.line,
                case.query
            );
        }
        assert!(
            case.kind == "natural-language" || case.alternatives.is_empty(),
            "alternatives only for NL queries"
        );
        for alt in &case.alternatives {
            assert!(
                !alt.reason.trim().is_empty() && !alt.anchor.trim().is_empty(),
                "missing rationale/anchor for {}",
                case.query
            );
            let file = root.join(&alt.expected_path);
            let content = std::fs::read_to_string(&file)
                .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            let line = content
                .lines()
                .nth(alt.line.checked_sub(1).expect("line numbers start at 1") as usize)
                .unwrap_or_else(|| panic!("{}:{} missing", file.display(), alt.line));
            assert!(
                line.contains(&alt.anchor),
                "{}:{} does not contain anchor {:?}",
                file.display(),
                alt.line,
                alt.anchor
            );
        }
    }

    // The resolved answer span must contain its judged line, otherwise the
    // judgment and the rule disagree about what the answer is.
    for case in &cases {
        let locations = std::iter::once((case.expected_path.clone(), case.line)).chain(
            case.alternatives
                .iter()
                .map(|alternative| (alternative.expected_path.clone(), alternative.line)),
        );
        for (path, line) in locations {
            let target = resolve(root, &case.source, &path, line, None);
            assert!(
                target.start <= line && line <= target.end,
                "{}: span {}-{} excludes judged line {line}",
                target.file_path,
                target.start,
                target.end
            );
        }
    }
}

/// Reports metrics; does not assert a threshold. A baseline records failures
/// before we tune them away.
fn report_metrics(corpus: &Corpus, index: &SearchIndex, root: &Path) {
    let mut at1 = 0;
    let mut at5 = 0;
    let mut acceptable1 = 0;
    let mut acceptable5 = 0;
    let judgments = judgments(corpus, root);
    let mut by_kind = std::collections::BTreeMap::<String, (usize, usize, usize)>::new();
    for judgment in &judgments {
        let case = &judgment.case;
        let filter = match case.source.as_str() {
            "code" => Some(SourceType::Code),
            "session" => Some(SourceType::Session),
            other => panic!("unknown source {other}"),
        };
        let results = index
            .search(&case.query, case.top_k.max(5), filter)
            .expect("search succeeds");
        let rank = judgment.primary_rank(&results);
        let any_rank = judgment.acceptable_rank(&results);
        at1 += usize::from(rank == Some(1));
        at5 += usize::from(rank.is_some_and(|r| r <= 5));
        acceptable1 += usize::from(any_rank == Some(1));
        acceptable5 += usize::from(any_rank.is_some_and(|r| r <= 5));
        let metrics = by_kind.entry(case.kind.clone()).or_default();
        metrics.0 += 1;
        metrics.1 += usize::from(rank == Some(1));
        metrics.2 += usize::from(rank.is_some_and(|r| r <= 5));
        eprintln!(
            "corpus {:<15} {:<42} {}:{} span {}-{} primary {:?} acceptable {:?}",
            corpus.name,
            case.query,
            case.expected_path,
            case.line,
            judgment.primary[0].start,
            judgment.primary[0].end,
            rank,
            any_rank
        );
    }
    let total: usize = by_kind.values().map(|v| v.0).sum();
    eprintln!(
        "corpus {}: PRIMARY {at1}/{total} at 1; {at5}/{total} at 5; {by_kind:?}",
        corpus.name
    );
    eprintln!(
        "corpus {}: ACCEPTABLE {acceptable1}/{total} at 1; {acceptable5}/{total} at 5",
        corpus.name
    );
}

/// Symbol declarations are the explicit regression gate; natural-language
/// judgments remain reported, not forced to pass while retrieval is evolving.
fn check_symbols(corpus: &Corpus, index: &SearchIndex, root: &Path) {
    for judgment in judgments(corpus, root)
        .iter()
        .filter(|judgment| judgment.case.kind == "symbol")
    {
        let case = &judgment.case;
        let results = index
            .search(&case.query, 1, Some(SourceType::Code))
            .expect("search succeeds");
        assert_eq!(
            judgment.primary_rank(&results),
            Some(1),
            "{} {}:{} for query {}: top {:?}",
            corpus.name,
            case.expected_path,
            case.line,
            case.query,
            results.first().map(|h| &h.chunk.file_path)
        );
    }
}

/// Diagnose *why* a judged NL target loses: whether it is indexed at all, where
/// it sits in the raw semantic and lexical lists, and where it finally lands.
fn diagnose(corpus: &Corpus, index: &SearchIndex, root: &Path) {
    let filter = Some(SourceType::Code);
    for judgment in judgments(corpus, root)
        .iter()
        .filter(|judgment| judgment.case.kind == "natural-language")
    {
        let case = &judgment.case;
        let ranks = index
            .candidate_ranks(&case.query, filter, 100)
            .expect("candidate ranks compute");
        let locate = |primary_only: bool| {
            let found: Vec<_> = ranks
                .iter()
                .filter(|r| judgment.contains(&index.chunks[r.id], primary_only))
                .collect();
            (
                found.iter().filter_map(|r| r.semantic).min(),
                found.iter().filter_map(|r| r.lexical).min(),
            )
        };
        let primary = locate(true);
        let acceptable = locate(false);
        let results = index
            .search(&case.query, 100, filter)
            .expect("search succeeds");
        let primary_final = judgment.primary_rank(&results);
        let acceptable_final = judgment.acceptable_rank(&results);
        eprintln!(
            "corpus {:<15} {:45} primary=(sem {:?}, lex {:?}, final {:?}) acceptable=(sem {:?}, lex {:?}, @25 {}, final {:?})",
            corpus.name,
            case.query,
            primary.0,
            primary.1,
            primary_final,
            acceptable.0,
            acceptable.1,
            acceptable.0.is_some_and(|r| r <= 25) || acceptable.1.is_some_and(|r| r <= 25),
            acceptable_final
        );
        assert!(
            index
                .chunks
                .iter()
                .any(|chunk| judgment.contains(chunk, true)),
            "{} primary target not indexed: {}:{}",
            corpus.name,
            case.expected_path,
            case.line
        );
        for alternative in &case.alternatives {
            let target = judgment
                .acceptable
                .iter()
                .find(|target| target.file_path.ends_with(&alternative.expected_path))
                .expect("alternative resolved");
            assert!(
                index.chunks.iter().any(|chunk| hit(chunk, target)),
                "{} alternative target not indexed: {}:{}",
                corpus.name,
                alternative.expected_path,
                alternative.line
            );
        }
    }
}

/// A hit is line-local, source-specific, and inclusive of the answer span.
#[test]
fn hits_are_line_local_and_source_specific() {
    let target = Target {
        file_path: "src/session.rs".into(),
        start: 40,
        end: 60,
        role: None,
    };
    let result = |path: &str, source_type: SourceType, start: u32, end: u32| SearchResult {
        chunk: Chunk {
            content: "caller".into(),
            file_path: path.into(),
            source_type,
            start_line: start,
            end_line: end,
            language: Some("rs".into()),
        },
        score: 0.1,
        match_type: onesearch::search::types::MatchType::Lexical,
    };
    assert!(hit(
        &result("src/session.rs", SourceType::Code, 60, 70).chunk,
        &target
    ));
    assert!(hit(
        &result("src/session.rs", SourceType::Code, 10, 40).chunk,
        &target
    ));
    assert!(!hit(
        &result("src/session.rs", SourceType::Code, 61, 70).chunk,
        &target
    ));
    assert!(!hit(
        &result("src/session.rs", SourceType::Code, 10, 39).chunk,
        &target
    ));
    assert_eq!(
        rank_in(
            &[
                result("src/session.rs", SourceType::Code, 61, 70),
                result("src/session.rs", SourceType::Code, 45, 50)
            ],
            std::slice::from_ref(&target)
        ),
        Some(2)
    );

    // A session judgment additionally requires the right speaker.
    let session = Target {
        file_path: "session:day.jsonl".into(),
        start: 7,
        end: 7,
        role: Some("User:".into()),
    };
    let mut assistant = result("day.jsonl", SourceType::Session, 7, 7);
    assistant.chunk.content = "Assistant: hello".into();
    assert!(!hit(&assistant.chunk, &session));
    let mut user = result("day.jsonl", SourceType::Session, 7, 7);
    user.chunk.content = "User: hello".into();
    assert!(hit(&user.chunk, &session));
}

/// One module per corpus selection; the module name is the `cargo test` filter.
macro_rules! checks {
    ($module:ident, $corpora:ident) => {
        mod $module {
            use super::*;

            #[test]
            fn judgments_point_to_real_lines() {
                for corpus in $corpora {
                    check_judgments(corpus);
                }
            }

            #[test]
            fn symbol_definitions_are_top_one() {
                for corpus in $corpora.iter().filter(|corpus| corpus.kind == Kind::Code) {
                    let (index, _) = build(corpus);
                    check_symbols(corpus, &index, corpus.root().as_path());
                }
            }

            #[test]
            fn report() {
                for corpus in $corpora {
                    let (index, _) = build(corpus);
                    report_metrics(corpus, &index, corpus.root().as_path());
                }
            }

            #[test]
            fn diagnose_natural_language() {
                for corpus in $corpora.iter().filter(|corpus| corpus.kind == Kind::Code) {
                    let (index, _) = build(corpus);
                    diagnose(corpus, &index, corpus.root().as_path());
                }
            }
        }
    };
}

checks!(code, CODE_CORPORA);
checks!(sessions, SESSION_CORPORA);
checks!(all, ALL_CORPORA);
