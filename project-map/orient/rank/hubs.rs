//! PageRank-ranked hubs and their architectural roles.

use super::{path_of, FileHub};
use crate::orient::analyze::{CallGraph, Symbol};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const FILE_LIMIT: usize = 10;
const DAMPING: f64 = 0.85;
const ITERATIONS: usize = 30;

/// A hub's role, inferred from the path it lives at rather than from a name.
pub(crate) fn role_of(path: &str) -> &'static str {
    let file = path.rsplit('/').next().unwrap_or(path);
    if matches!(file, "main.rs" | "lib.rs")
        || path.contains("/cli")
        || path.contains("/routes")
        || path.contains("/handlers")
    {
        "PUBLIC SURFACE"
    } else if path.contains("server")
        || path.contains("service")
        || path.contains("/api")
        || path.contains("http")
        || path.contains("/routes")
        || path.contains("/handlers")
        || path.contains("controller")
    {
        "SERVICE"
    } else if path.contains("client") || path.contains("frontend") || path.contains("/web") {
        "CLIENT"
    } else if path.contains("persist")
        || path.contains("cache")
        || path.contains("codec")
        || path.contains("store")
    {
        "STATE"
    } else if path.contains("embed")
        || path.contains("session")
        || path.contains("output")
        || path.contains("progress")
        || path.contains("/io")
    {
        "EDGE"
    } else if file == "build.rs" || path.contains("/ci") || path.contains("/scripts") {
        "GLUE"
    } else {
        "ENGINE"
    }
}

/// Weights from entry-point files make the ranking describe the application's
/// own paths rather than whichever helper happens to be called most often.
fn page_rank(
    nodes: &[String],
    edges: &BTreeMap<String, BTreeSet<String>>,
    seeds: &BTreeSet<String>,
) -> BTreeMap<String, f64> {
    let count = nodes.len();
    if count == 0 {
        return BTreeMap::new();
    }
    let index: BTreeMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(at, node)| (node.as_str(), at))
        .collect();
    let mut outgoing = vec![0usize; count];
    let mut incoming: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (source, targets) in edges {
        let Some(&from) = index.get(source.as_str()) else {
            continue;
        };
        outgoing[from] = targets.len();
        for target in targets {
            if let Some(&to) = index.get(target.as_str()) {
                incoming[to].push(from);
            }
        }
    }

    let weights: Vec<f64> = nodes
        .iter()
        .map(|node| if seeds.contains(node) { 3.0 } else { 1.0 })
        .collect();
    let total: f64 = weights.iter().sum();
    let mut rank: Vec<f64> = weights.iter().map(|weight| weight / total).collect();
    let mut next = vec![0.0; count];
    for _ in 0..ITERATIONS {
        let sink: f64 = rank
            .iter()
            .enumerate()
            .filter(|(at, _)| outgoing[*at] == 0)
            .map(|(_, score)| *score)
            .sum();
        for to in 0..count {
            let passed: f64 = incoming[to]
                .iter()
                .filter(|&&from| outgoing[from] > 0)
                .map(|&from| rank[from] / outgoing[from] as f64)
                .sum();
            let base = weights[to] / total;
            next[to] = (1.0 - DAMPING) * base + DAMPING * (passed + sink * base);
        }
        std::mem::swap(&mut rank, &mut next);
    }
    nodes
        .iter()
        .zip(rank)
        .map(|(node, score)| (node.clone(), score))
        .collect()
}

/// One edge per pair of files that call across a file boundary.
pub(crate) fn file_graph(graph: &CallGraph) -> (Vec<String>, BTreeMap<String, BTreeSet<String>>) {
    let mut paths: BTreeSet<String> = BTreeSet::new();
    for key in graph.keys().chain(graph.values().flatten()) {
        paths.insert(path_of(key));
    }
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (from, targets) in graph {
        let from_path = path_of(from);
        for target in targets {
            let to_path = path_of(target);
            if from_path != to_path {
                edges.entry(from_path.clone()).or_default().insert(to_path);
            }
        }
    }
    (paths.into_iter().collect(), edges)
}

/// Two representative symbols by out-degree, chosen in one linear pass.
pub(crate) fn top_two(
    members: &[&Symbol],
    degree: &HashMap<&str, usize>,
    noisy: &HashSet<&str>,
) -> Vec<String> {
    let better = |a: &(usize, String, String), b: &(usize, String, String)| {
        a.0 > b.0 || (a.0 == b.0 && a.1 < b.1)
    };
    let mut first: Option<(usize, String, String)> = None;
    let mut second: Option<(usize, String, String)> = None;
    for symbol in members
        .iter()
        .copied()
        .filter(|symbol| !symbol.is_test && !noisy.contains(symbol.path.as_str()))
    {
        let key = symbol.key();
        let candidate = (
            degree.get(key.as_str()).copied().unwrap_or(0),
            key,
            symbol.name.clone(),
        );
        if first.as_ref().is_none_or(|best| better(&candidate, best)) {
            second = first;
            first = Some(candidate);
        } else if second
            .as_ref()
            .is_none_or(|worst| better(&candidate, worst))
        {
            second = Some(candidate);
        }
    }
    let mut out: Vec<String> = first.into_iter().map(|(_, _, name)| name).collect();
    if let Some((_, _, name)) = second {
        out.push(name);
    }
    if out.is_empty() {
        out = members
            .iter()
            .take(2)
            .map(|symbol| symbol.name.clone())
            .collect();
    }
    out
}

/// A file with many outgoing or incoming edges names its ACDC-style role.
pub(crate) fn hub(paths: &BTreeSet<String>, degrees: &BTreeMap<&str, usize>) -> Option<String> {
    paths
        .iter()
        .filter(|path| degrees.get(path.as_str()).copied().unwrap_or(0) >= 8)
        .min_by(|a, b| {
            degrees
                .get(b.as_str())
                .cmp(&degrees.get(a.as_str()))
                .then_with(|| a.cmp(b))
        })
        .cloned()
}

pub(crate) fn important_files(
    visible: &[&Symbol],
    file_nodes: &[String],
    file_edges: &BTreeMap<String, BTreeSet<String>>,
    seeds: &BTreeSet<String>,
    degree: &HashMap<&str, usize>,
    noisy: &HashSet<&str>,
) -> Vec<FileHub> {
    let file_ranks = page_rank(file_nodes, file_edges, seeds);
    let mut by_file: BTreeMap<&str, Vec<&Symbol>> = BTreeMap::new();
    for symbol in visible {
        by_file.entry(&symbol.path).or_default().push(symbol);
    }
    let mut files: Vec<FileHub> = by_file
        .into_iter()
        .map(|(path, members)| FileHub {
            path: path.to_owned(),
            role: role_of(path),
            score: file_ranks.get(path).copied().unwrap_or(0.0),
            symbols: top_two(&members, degree, noisy),
        })
        .collect();
    files.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
    files.truncate(FILE_LIMIT);
    files
}
