//! Test-only scoring for structural recovery.
//!
//! A benchmark says what a partition should look like; this turns "looks
//! better" into pairwise precision, recall and F1 over groups of files.

use std::collections::BTreeSet;

pub(crate) struct Scores {
    pub(crate) precision: f64,
    pub(crate) recall: f64,
    pub(crate) f1: f64,
}

fn scores(true_positive: f64, found: usize, expected: usize) -> Scores {
    let precision = if found == 0 {
        0.0
    } else {
        true_positive / found as f64
    };
    let recall = if expected == 0 {
        0.0
    } else {
        true_positive / expected as f64
    };
    let f1 = if precision + recall == 0.0 {
        0.0
    } else {
        2.0 * precision * recall / (precision + recall)
    };
    Scores {
        precision,
        recall,
        f1,
    }
}

fn pairs(groups: &[BTreeSet<String>]) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for group in groups {
        let members: Vec<&String> = group.iter().collect();
        for (at, left) in members.iter().enumerate() {
            for right in members.iter().skip(at + 1) {
                out.insert(((*left).clone(), (*right).clone()));
            }
        }
    }
    out
}

/// Pairwise precision, recall and F1 between an expected partition and a
/// recovered one.
pub(crate) fn partition_scores(
    expected: &[BTreeSet<String>],
    found: &[BTreeSet<String>],
) -> Scores {
    let expected = pairs(expected);
    let found = pairs(found);
    let true_positive = expected.intersection(&found).count() as f64;
    scores(true_positive, found.len(), expected.len())
}

pub(crate) fn partition_f1(expected: &[BTreeSet<String>], found: &[BTreeSet<String>]) -> f64 {
    partition_scores(expected, found).f1
}

/// Scores for a flat set of expected and found items, such as entry points.
pub(crate) fn set_scores(expected: &BTreeSet<String>, found: &BTreeSet<String>) -> Scores {
    let true_positive = expected.intersection(found).count() as f64;
    scores(true_positive, found.len(), expected.len())
}

pub(crate) fn set_f1(expected: &BTreeSet<String>, found: &BTreeSet<String>) -> f64 {
    set_scores(expected, found).f1
}

/// Entry locations parsed from the rendered `Start here` section.
pub(crate) fn entry_keys(document: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut inside = false;
    for line in document.lines() {
        if line.starts_with("## Start here") {
            inside = true;
            continue;
        }
        if inside && line.starts_with("## ") {
            break;
        }
        if inside {
            if let Some(location) = line.split_whitespace().nth(1) {
                if location.contains(':') {
                    out.insert(location.to_owned());
                }
            }
        }
    }
    out
}

/// Collapse symbol-level edges (`path:line`) to file-level edges.
pub(crate) fn file_edges(
    edges: &std::collections::BTreeMap<String, BTreeSet<String>>,
) -> std::collections::BTreeMap<String, BTreeSet<String>> {
    let strip = |key: &str| {
        key.rsplit_once(':')
            .map_or(key, |(path, _)| path)
            .to_owned()
    };
    let mut out: std::collections::BTreeMap<String, BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for (from, targets) in edges {
        let source = strip(from);
        for to in targets {
            out.entry(source.clone()).or_default().insert(strip(to));
        }
    }
    out
}

/// The pre-community baseline: everything connected becomes one group.
pub(crate) fn connected_components(
    nodes: &[String],
    edges: &std::collections::BTreeMap<String, BTreeSet<String>>,
) -> Vec<BTreeSet<String>> {
    let mut neighbours: std::collections::BTreeMap<&str, BTreeSet<&str>> =
        std::collections::BTreeMap::new();
    for (from, targets) in edges {
        let source = from
            .rsplit_once(':')
            .map_or(from.as_str(), |(path, _)| path);
        for to in targets {
            let target = to.rsplit_once(':').map_or(to.as_str(), |(path, _)| path);
            neighbours.entry(source).or_default().insert(target);
            neighbours.entry(target).or_default().insert(source);
        }
    }
    let mut seen = BTreeSet::new();
    let mut groups = Vec::new();
    for node in nodes {
        if !seen.insert(node.as_str()) {
            continue;
        }
        let mut stack = vec![node.as_str()];
        let mut group = BTreeSet::new();
        while let Some(at) = stack.pop() {
            group.insert(at.to_owned());
            for next in neighbours.get(at).into_iter().flatten() {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        groups.push(group);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn identical_partitions_score_one() {
        let groups = vec![group(&["a", "b"]), group(&["x", "y"])];
        assert_eq!(partition_f1(&groups, &groups), 1.0);
    }

    #[test]
    fn merging_everything_is_penalized() {
        let expected = vec![group(&["a", "b"]), group(&["x", "y"])];
        let found = vec![group(&["a", "b", "x", "y"])];
        assert!(partition_f1(&expected, &found) < 0.6);
    }

    #[test]
    fn entry_sets_score_one_when_equal() {
        let entries = group(&["src/main.rs:1", "server.ts:4"]);
        assert_eq!(set_f1(&entries, &entries), 1.0);
    }
}
