//! Code-shaped anchors inside a prose query.
//!
//! Issue reports and questions mix narrative with exact names. BM25 dilutes
//! those names across the prose, so the planner pulls out the parts that look
//! like code and searches them as their own lexical queries. This is deliberately
//! language-agnostic: backticks, CamelCase, underscores, dotted names, paths and
//! stack-frame text.

use super::RRF_K;
use std::collections::BTreeMap;

const MAX_ANCHORS: usize = 12;

const STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "into", "your", "you", "are", "was",
    "were", "will", "have", "has", "had", "not", "but", "all", "any", "can", "use", "using",
    "used", "when", "where", "what", "why", "which", "about", "more", "most", "some", "than",
    "then", "they", "their", "them", "its", "itself", "as", "at", "by", "of", "on", "or", "to",
    "in", "is", "be", "an", "a", "we", "our", "one", "two", "also", "each", "please", "output",
    "support", "header", "rows",
];

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| {
        !(character.is_alphanumeric() || matches!(character, '_' | '.' | ':' | '/' | '-'))
    })
}

fn clean(token: &str) -> &str {
    token.trim_matches(|character: char| matches!(character, '.' | ':' | '/' | '-'))
}

fn code_shaped(token: &str) -> bool {
    token.chars().count() >= 3
        && (token.contains('_')
            || token.contains('.')
            || token.contains('/')
            || token.contains(':')
            || token.chars().any(char::is_uppercase))
}

fn score(token: &str, backticked: bool) -> Option<i32> {
    let token = clean(token);
    let lower = token.to_ascii_lowercase();
    if token.chars().count() < 3
        || token.chars().count() > 48
        || !token.chars().any(char::is_alphabetic)
        || STOP.contains(&lower.as_str())
    {
        return None;
    }
    let mut value = if backticked { 3 } else { 1 };
    if token.contains('_') || token.contains('.') || token.contains('/') || token.contains(':') {
        value += 2;
    }
    if token.contains('_') && token.contains('.') {
        value += 1;
    }
    // A dotted name with a short trailing segment looks like a file or module
    // reference (`ascii.rst`, `src/main.py`) and is more specific than prose.
    if token.rsplit_once('.').is_some_and(|(_, suffix)| {
        (2..=4).contains(&suffix.chars().count())
            && suffix
                .chars()
                .all(|character| character.is_ascii_alphabetic())
    }) {
        value += 3;
    }
    if token.chars().skip(1).any(char::is_uppercase) {
        value += 2;
    }
    if token.chars().all(|character| !character.is_lowercase()) {
        value += 1;
    }
    Some(value)
}

/// The code-like names in a query, in first-seen order. Backticked text is
/// treated as code even when it is lowercase; other candidates must look like
/// an identifier, dotted name, path or acronym.
pub(crate) fn anchors(query: &str) -> Vec<String> {
    let mut candidates: BTreeMap<String, (i32, usize, String)> = BTreeMap::new();
    let mut order = 0;
    let mut consider = |token: &str, backticked: bool, order: &mut usize| {
        let Some(value) = score(token, backticked) else {
            return;
        };
        let key = clean(token).to_ascii_lowercase();
        let entry = candidates
            .entry(key)
            .or_insert_with(|| (value, *order, clean(token).to_owned()));
        entry.0 = entry.0.max(value);
        *order += 1;
    };

    for (at, segment) in query.split('`').enumerate() {
        if at % 2 == 1 {
            for token in words(segment) {
                consider(token, true, &mut order);
            }
        }
    }
    for token in words(query) {
        if code_shaped(clean(token)) {
            consider(token, false, &mut order);
        }
    }

    let mut ranked: Vec<(i32, usize, String)> = candidates.into_values().collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    ranked
        .into_iter()
        .take(MAX_ANCHORS)
        .map(|(_, _, token)| token)
        .collect()
}

/// Rank-fuse several lexical result lists. Each list contributes one
/// reciprocal-rank vote, so an exact anchor can lift a small file that the
/// prose-heavy original query buried.
pub(crate) fn merge(lists: Vec<Vec<(usize, f32)>>, depth: usize) -> Vec<(usize, f32)> {
    let mut scores: BTreeMap<usize, f32> = BTreeMap::new();
    for list in lists {
        for (rank, (id, _)) in list.into_iter().enumerate() {
            *scores.entry(id).or_default() += 1.0 / (RRF_K + rank as f32 + 1.0);
        }
    }
    let mut ranked: Vec<(usize, f32)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(depth);
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backticked_and_camel_case_names_become_anchors() {
        let query = "Please support `RST.__init__` and header_rows in RestructuredText output; \
                     FilePathField path callable";
        let found = anchors(query);
        assert!(found.iter().any(|anchor| anchor == "RST.__init__"));
        assert!(found.iter().any(|anchor| anchor == "header_rows"));
        assert!(found.iter().any(|anchor| anchor == "RestructuredText"));
        assert!(found.iter().any(|anchor| anchor == "FilePathField"));
    }

    #[test]
    fn a_plain_question_has_no_anchors() {
        assert!(anchors("how are sessions persisted").is_empty());
        assert!(anchors("where is the config loaded").is_empty());
    }

    #[test]
    fn every_list_contributes_a_vote() {
        let merged = merge(vec![vec![(1, 9.0)], vec![(2, 9.0)]], 2);
        assert_eq!(merged.len(), 2);
    }
}
