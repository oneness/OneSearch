//! The golden records: each judgment's accepted rank, frozen.
//!
//! A record may not be beaten by a worse rank — improvements pass and are
//! printed — so a tuning change can be reviewed on its merits without
//! regenerating the records first. `update_baseline` rewrites them, and it is
//! `#[ignore]`d because accepting a new baseline is a reviewed decision.

use crate::cases::{depth, judgments, judgments_from, source_filter, Case};
use crate::{model_identity, Corpus, BASELINE_DEPTH};
use onesearch::search::index::SearchIndex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One judgment's accepted outcome.
#[derive(Serialize, Deserialize)]
pub(crate) struct GoldenCase {
    pub(crate) query: String,
    /// The resolved answer span when the record was written. Informational:
    /// chunking may move a span without changing a rank.
    pub(crate) primary: String,
    pub(crate) primary_rank: Option<usize>,
    pub(crate) acceptable_rank: Option<usize>,
}

/// The golden records for one corpus.
#[derive(Serialize, Deserialize)]
pub(crate) struct Golden {
    pub(crate) model: String,
    pub(crate) depth: usize,
    pub(crate) cases: Vec<GoldenCase>,
}

pub(crate) fn golden_path(corpus: &Corpus) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(format!("baseline-golden-{}.json", corpus.name))
}

/// Measure every judgment at the baseline depth.
pub(crate) fn golden_for(cases: Vec<Case>, index: &SearchIndex, root: &Path) -> Golden {
    let records: Vec<GoldenCase> = judgments_from(cases, root)
        .into_iter()
        .map(|judgment| {
            let case = &judgment.case;
            let results = index
                .search(&case.query, depth(case), source_filter(case))
                .expect("search succeeds");
            let target = &judgment.primary[0];
            GoldenCase {
                query: case.query.clone(),
                primary: format!("{}:{}-{}", target.file_path, target.start, target.end),
                primary_rank: judgment.primary_rank(&results),
                acceptable_rank: judgment.acceptable_rank(&results),
            }
        })
        .collect();
    Golden {
        model: model_identity(),
        depth: BASELINE_DEPTH,
        cases: records,
    }
}

pub(crate) fn read_golden(corpus: &Corpus) -> Golden {
    let path = golden_path(corpus);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}; run `cargo test --test baseline -- --ignored update_baseline`",
            path.display()
        )
    });
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A rank is worse when it is absent or numerically larger. `None` means the
/// answer was outside the measured depth, which is worse than any rank.
pub(crate) fn worse(current: Option<usize>, golden: Option<usize>) -> bool {
    match (current, golden) {
        (None, Some(_)) => true,
        (Some(current), Some(golden)) => current > golden,
        _ => false,
    }
}

pub(crate) fn better(current: Option<usize>, golden: Option<usize>) -> bool {
    match (current, golden) {
        (Some(current), Some(golden)) => current < golden,
        (Some(_), None) => true,
        _ => false,
    }
}

/// The contract: no judgment may rank lower than its golden record. Better ranks
/// pass and are printed, so a tuning change can be reviewed on its merits
/// without regenerating the records first.
pub(crate) fn check_no_regression(
    corpus: &Corpus,
    index: &SearchIndex,
    root: &Path,
    problems: &mut Vec<String>,
) {
    let golden = read_golden(corpus);
    if golden.model != model_identity() {
        problems.push(format!(
            "{}: the embedding model identity changed since this baseline was recorded; \
             review the change, then run `cargo test --test baseline -- --ignored update_baseline`",
            corpus.name
        ));
        return;
    }
    if golden.depth != BASELINE_DEPTH {
        problems.push(format!(
            "{}: the baseline depth changed; regenerate the golden records",
            corpus.name
        ));
        return;
    }
    let expected: BTreeMap<&str, &GoldenCase> = golden
        .cases
        .iter()
        .map(|case| (case.query.as_str(), case))
        .collect();
    let judgments = judgments(corpus, root);
    if judgments.len() != golden.cases.len() {
        problems.push(format!(
            "{}: the judgments and the golden records disagree on how many cases exist \
             ({} against {}); run `cargo test --test baseline -- --ignored update_baseline`",
            corpus.name,
            judgments.len(),
            golden.cases.len()
        ));
        return;
    }

    let mut regressions = Vec::new();
    for judgment in &judgments {
        let case = &judgment.case;
        let record = expected.get(case.query.as_str()).unwrap_or_else(|| {
            panic!(
                "{}: no golden record for query {:?}; run update_baseline",
                corpus.name, case.query
            )
        });
        let results = index
            .search(&case.query, depth(case), source_filter(case))
            .expect("search succeeds");
        let primary = judgment.primary_rank(&results);
        let acceptable = judgment.acceptable_rank(&results);
        if worse(primary, record.primary_rank) || worse(acceptable, record.acceptable_rank) {
            regressions.push(format!(
                "  {:?}\n    primary {:?} -> {:?}; acceptable {:?} -> {:?} (judged {}:{})",
                case.query,
                record.primary_rank,
                primary,
                record.acceptable_rank,
                acceptable,
                case.expected_path,
                case.line
            ));
        } else if better(primary, record.primary_rank) || better(acceptable, record.acceptable_rank)
        {
            eprintln!(
                "corpus {:<15} improved {:?}: primary {:?} -> {:?}; acceptable {:?} -> {:?}",
                corpus.name,
                case.query,
                record.primary_rank,
                primary,
                record.acceptable_rank,
                acceptable
            );
        }
    }
    if !regressions.is_empty() {
        problems.push(format!(
            "{}: {} judgment(s) rank worse than the golden baseline:\n{}",
            corpus.name,
            regressions.len(),
            regressions.join("\n")
        ));
    }
}
