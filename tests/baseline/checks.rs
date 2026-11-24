//! The gates, and the two reports that explain them.
//!
//! A gate asserts and collects; a report prints and asserts nothing. Problems
//! are accumulated across every corpus before anything is asserted, because
//! stopping at the first failure hides the second — and it is the second that
//! says whether a change is a trade or a loss.

use crate::cases::{depth, hit, judgments, resolve, source_filter};
use crate::{Corpus, Kind};
use onesearch::search::{filter::Filter, index::SearchIndex};
use std::collections::BTreeMap;
use std::path::Path;

/// Every judged file and line must still exist and still hold the text the
/// judgment is about, or the suite is measuring something else.
pub(crate) fn check_judgments(corpus: &Corpus) {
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
            let record = entry["message"][name].as_object().unwrap_or_else(|| {
                panic!("{}:{} is not a {name} message", file.display(), case.line)
            });
            // A `ToolCall` has no `content`: what it carried is `arguments`,
            // which is where a judgment about a call points.
            let text = record
                .get("content")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .or_else(|| record.get("arguments").map(serde_json::Value::to_string))
                .unwrap_or_else(|| {
                    panic!(
                        "{}:{} {name} has neither content nor arguments",
                        file.display(),
                        case.line
                    )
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
pub(crate) fn report_metrics(corpus: &Corpus, index: &SearchIndex, root: &Path) {
    let mut at1 = 0;
    let mut at5 = 0;
    let mut acceptable1 = 0;
    let mut acceptable5 = 0;
    let mut reciprocal = 0.0;
    let judgments = judgments(corpus, root);
    let mut by_kind = BTreeMap::<String, (usize, usize, usize)>::new();
    for judgment in &judgments {
        let case = &judgment.case;
        let results = index
            .search(&case.query, depth(case), source_filter(case))
            .expect("search succeeds");
        let rank = judgment.primary_rank(&results);
        let any_rank = judgment.acceptable_rank(&results);
        at1 += usize::from(rank == Some(1));
        at5 += usize::from(rank.is_some_and(|r| r <= 5));
        acceptable1 += usize::from(any_rank == Some(1));
        acceptable5 += usize::from(any_rank.is_some_and(|r| r <= 5));
        if let Some(rank) = any_rank {
            reciprocal += 1.0 / rank as f64;
        }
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
    let total = judgments.len();
    eprintln!(
        "corpus {}: PRIMARY {at1}/{total} at 1; {at5}/{total} at 5; {by_kind:?}",
        corpus.name
    );
    eprintln!(
        "corpus {}: ACCEPTABLE {acceptable1}/{total} at 1; {acceptable5}/{total} at 5; MRR {:.3}",
        corpus.name,
        reciprocal / total as f64
    );
}

/// Symbol declarations are the hardest gate: a symbol query must put the
/// declaration first. Natural-language judgments are gated by the golden
/// records and the retrieval invariant instead.
pub(crate) fn check_symbols(corpus: &Corpus, index: &SearchIndex, root: &Path) {
    for judgment in judgments(corpus, root)
        .iter()
        .filter(|judgment| judgment.case.kind == "symbol")
    {
        let case = &judgment.case;
        let results = index
            .search(&case.query, 1, Filter::Code)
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
pub(crate) fn diagnose(corpus: &Corpus, index: &SearchIndex, root: &Path) {
    let filter = Filter::Code;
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
                .filter(|r| judgment.contains(&index.chunks()[r.id], primary_only))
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
    }
}

/// Every judged target — primary and every reviewed alternative — must exist as
/// an indexed chunk. A miss here is a chunking or file-selection failure, not a
/// ranking one.
pub(crate) fn check_targets_are_indexed(
    corpus: &Corpus,
    index: &SearchIndex,
    problems: &mut Vec<String>,
) {
    for judgment in judgments(corpus, corpus.root().as_path()) {
        let case = &judgment.case;
        for target in &judgment.acceptable {
            if !index.chunks().iter().any(|chunk| hit(chunk, target)) {
                problems.push(format!(
                    "{} target not indexed: {}:{}-{} for query {:?}",
                    corpus.name, target.file_path, target.start, target.end, case.query
                ));
            }
        }
    }
}

/// The floor every judgment must clear: the answer, or a reviewed alternative,
/// is retrievable in the top five. Sessions additionally stay top-1, because
/// their queries are exact phrases from the record.
pub(crate) fn check_all_retrieved(
    corpus: &Corpus,
    index: &SearchIndex,
    root: &Path,
    problems: &mut Vec<String>,
) {
    for judgment in judgments(corpus, root) {
        let case = &judgment.case;
        let results = index
            .search(&case.query, 5, source_filter(case))
            .expect("search succeeds");
        let rank = judgment.acceptable_rank(&results);
        if !rank.is_some_and(|rank| rank <= 5) {
            problems.push(format!(
                "{} query {:?} is not retrievable in the top 5 (rank {rank:?}); judged {}:{}",
                corpus.name, case.query, case.expected_path, case.line
            ));
        }
        if corpus.kind == Kind::Sessions && judgment.primary_rank(&results) != Some(1) {
            problems.push(format!(
                "{} session query {:?} is not top-1",
                corpus.name, case.query
            ));
        }
    }
}

/// Every non-blank line of every code fixture must be inside some chunk. A
/// grammar that stops being recognised, or a file the walk stops finding, shows
/// up here before it silently changes a rank.
pub(crate) fn check_source_coverage(
    corpus: &Corpus,
    index: &SearchIndex,
    problems: &mut Vec<String>,
) {
    let root = corpus.root();
    let mut covered: BTreeMap<&str, Vec<(u32, u32)>> = BTreeMap::new();
    for chunk in index.chunks() {
        covered
            .entry(chunk.file_path.as_str())
            .or_default()
            .push((chunk.start_line, chunk.end_line));
    }
    let mut files = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("fixture directory") {
            let path = entry.expect("fixture entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    for file in files {
        let relative = file.strip_prefix(&root).expect("file under corpus root");
        let key = relative.to_string_lossy();
        let Some(spans) = covered.get(key.as_ref()) else {
            problems.push(format!(
                "{}: {key} is in the corpus but produced no chunk",
                corpus.name
            ));
            continue;
        };
        let source = std::fs::read_to_string(&file).expect("fixture is text");
        for (offset, line) in source.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let number = offset as u32 + 1;
            if !spans
                .iter()
                .any(|(start, end)| *start <= number && number <= *end)
            {
                problems.push(format!(
                    "{}: {key}:{number} is in no chunk: {line:?}",
                    corpus.name
                ));
            }
        }
    }
}
