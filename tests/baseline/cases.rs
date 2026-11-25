//! Judgments: what a case asks, where its answer is, and whether a returned
//! chunk is that answer.
//!
//! The hit rule lives here alone. Every suite — hand-built and mechanically
//! derived — resolves a judged line the same way, so numbers are comparable and
//! a change to the rule is one edit. The anchor repair is here too: it is the
//! same rule applied to the files the judgments name.

use crate::{Corpus, BASELINE_DEPTH};
use onesearch::search::{
    answer,
    filter::Filter,
    types::{Chunk, SearchResult, SourceType},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Alternative {
    pub(crate) expected_path: String,
    pub(crate) line: u32,
    /// Text that must appear on the judged line. `update_baseline` re-derives
    /// `line` from this, so an edit above it in the file does not silently
    /// move the judgment.
    pub(crate) anchor: String,
    pub(crate) reason: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Case {
    pub(crate) query: String,
    pub(crate) source: String,
    pub(crate) expected_path: String,
    /// Position of the judged line. Derived from `anchor` when one is given, so
    /// treat it as a starting hint rather than a fact: `update_baseline`
    /// rewrites it.
    pub(crate) line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expected_content: Option<String>,
    /// Text that identifies the judged line, for corpora whose files still
    /// change. A `symbol` case can omit it: its query is the anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) anchor: Option<String>,
    pub(crate) top_k: usize,
    pub(crate) kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) role: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) alternatives: Vec<Alternative>,
}

/// One answer location, resolved to inclusive 1-based lines.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub(crate) file_path: String,
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) role: Option<String>,
}

pub(crate) fn resolve(
    root: &Path,
    source: &str,
    path: &str,
    line: u32,
    role: Option<&str>,
) -> Target {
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

pub(crate) fn hit(chunk: &Chunk, target: &Target) -> bool {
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

pub(crate) fn rank_in(results: &[SearchResult], targets: &[Target]) -> Option<usize> {
    results
        .iter()
        .position(|result| targets.iter().any(|target| hit(&result.chunk, target)))
        .map(|position| position + 1)
}

pub(crate) struct Judgment {
    pub(crate) case: Case,
    pub(crate) primary: Vec<Target>,
    pub(crate) acceptable: Vec<Target>,
}

impl Judgment {
    pub(crate) fn primary_rank(&self, results: &[SearchResult]) -> Option<usize> {
        rank_in(results, &self.primary)
    }

    /// Primary target or any reviewed alternative location.
    pub(crate) fn acceptable_rank(&self, results: &[SearchResult]) -> Option<usize> {
        rank_in(results, &self.acceptable)
    }

    pub(crate) fn contains(&self, chunk: &Chunk, primary_only: bool) -> bool {
        let targets = if primary_only {
            &self.primary
        } else {
            &self.acceptable
        };
        targets.iter().any(|target| hit(chunk, target))
    }
}

pub(crate) fn judgments(corpus: &Corpus, root: &Path) -> Vec<Judgment> {
    judgments_from(corpus.cases(), root)
}

pub(crate) fn judgments_from(cases: Vec<Case>, root: &Path) -> Vec<Judgment> {
    cases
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

/// The filter a case names. Panics on an unknown source so a typo cannot
/// silently search the wrong corpus.
pub(crate) fn source_filter(case: &Case) -> Filter {
    match case.source.as_str() {
        "code" => Filter::Code,
        "session" => Filter::Session,
        other => panic!("unknown source {other}"),
    }
}

/// The depth a judgment is measured at: at least [`BASELINE_DEPTH`], and never
/// less than the case asks for.
pub(crate) fn depth(case: &Case) -> usize {
    case.top_k.max(BASELINE_DEPTH)
}

/// A hit is line-local, source-specific, and inclusive of the answer span.
#[test]
pub(crate) fn hits_are_line_local_and_source_specific() {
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
            is_test: false,
            declarations: Vec::new(),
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

pub(crate) fn judgments_path(corpus: &Corpus) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(format!("baseline-{}.json", corpus.name))
}

/// The text a judgment uses to find its own line: the anchor it names, or the
/// query, for a symbol case, whose judged line is required to contain it.
pub(crate) fn anchor_of(case: &Case) -> Option<&str> {
    case.anchor.as_deref().or(if case.kind == "symbol" {
        Some(case.query.as_str())
    } else {
        None
    })
}

/// Line numbers a text appears on, resolved against the recorded position.
///
/// More than one hit is not an error: an anchor is usually a declaration, which
/// appears once, but a repeated name is resolved to the occurrence nearest the
/// line it was judged at, so a nearby edit moves the judgment by the amount the
/// file moved rather than to an unrelated copy.
pub(crate) fn locate(file: &Path, anchor: &str, near: u32) -> Option<(u32, bool)> {
    let content = std::fs::read_to_string(file).ok()?;
    let mut matches = content
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(anchor))
        .map(|(index, _)| index as u32 + 1);
    let first = matches.next()?;
    let mut chosen = first;
    let mut ambiguous = false;
    for line in matches {
        ambiguous = true;
        if line.abs_diff(near) < chosen.abs_diff(near) {
            chosen = line;
        }
    }
    Some((chosen, ambiguous))
}

/// Re-derive every recorded line from the anchor that identifies it, and write
/// the judgment file only when something moved.
///
/// The judgment files name positions in files that get edited, and a stale
/// position makes a suite measure the wrong line — or fail with a message that
/// says the symbol vanished. Anchors turn that into a mechanical repair: this
/// runs inside `update_baseline`, so regenerating the records after a fixture
/// edit also fixes the judgments they were taken from.
pub(crate) fn reconcile(corpus: &Corpus) -> Vec<Case> {
    let path = judgments_path(corpus);
    let original = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut cases = corpus.cases();
    let mut moved = Vec::new();

    for case in &mut cases {
        let Some(anchor) = anchor_of(case).map(str::to_owned) else {
            continue;
        };
        let file = corpus.root().join(&case.expected_path);
        match locate(&file, &anchor, case.line) {
            Some((line, ambiguous)) => {
                if line != case.line {
                    moved.push(format!(
                        "{:?}: {}:{} -> {line}",
                        case.query, case.expected_path, case.line
                    ));
                    case.line = line;
                }
                if ambiguous {
                    eprintln!(
                        "corpus {}: anchor {anchor:?} for {:?} appears more than once; \
                         resolved to line {line}",
                        corpus.name, case.query
                    );
                }
            }
            None => eprintln!(
                "corpus {}: anchor {anchor:?} for {:?} is absent from {}; leaving line {}",
                corpus.name,
                case.query,
                file.display(),
                case.line
            ),
        }

        for alternative in &mut case.alternatives {
            let file = corpus.root().join(&alternative.expected_path);
            if let Some((line, _)) = locate(&file, &alternative.anchor, alternative.line) {
                if line != alternative.line {
                    moved.push(format!(
                        "{:?} (alternative): {}:{} -> {line}",
                        case.query, alternative.expected_path, alternative.line
                    ));
                    alternative.line = line;
                }
            }
        }
    }

    if !moved.is_empty() {
        let text = serde_json::to_string_pretty(&cases).expect("judgments serialize");
        std::fs::write(&path, format!("{text}\n")).expect("judgment file written");
        eprintln!("{}: rewrote {} line(s)", path.display(), moved.len());
        for entry in &moved {
            eprintln!("  {entry}");
        }
    } else if original.trim_end()
        != serde_json::to_string_pretty(&cases)
            .unwrap_or_default()
            .trim_end()
    {
        eprintln!(
            "{}: no line moved, so the file was left alone",
            path.display()
        );
    }
    cases
}
