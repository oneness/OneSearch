//! Graph views: where to start, which files carry the flow, and a short path.
//!
//! Importance is ranked on a file-level graph, as in Aider's repo map: symbol
//! names alone are too ambiguous to call a hub. The flow is a longest path in
//! an acyclic view of the call graph, never a search over every simple path.
//! Every view is bounded, deterministic and biased toward non-test source.

use super::analyze::{CallGraph, Symbol};
use super::flow::example_flow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const ENTRY_LIMIT: usize = 10;
const FILE_LIMIT: usize = 10;
const COMPONENT_LIMIT: usize = 8;
const DAMPING: f64 = 0.85;
const ITERATIONS: usize = 30;

/// Names too common to say anything about a file's role.
const GENERIC: &[&str] = &[
    "new", "default", "get", "len", "push", "pop", "clone", "from", "into", "fmt", "drop", "next",
    "iter", "as_str", "write", "read",
];

pub(crate) struct FileHub {
    pub(crate) path: String,
    pub(crate) score: f64,
    pub(crate) symbols: Vec<String>,
}

pub(crate) struct Component {
    pub(crate) directory: String,
    pub(crate) symbols: usize,
    pub(crate) top: Vec<String>,
}

pub(crate) struct Overview {
    pub(crate) file_count: usize,
    pub(crate) directories: usize,
    pub(crate) symbols: usize,
    pub(crate) calls: usize,
    pub(crate) entry_points: Vec<Symbol>,
    pub(crate) important_files: Vec<FileHub>,
    pub(crate) components: Vec<Component>,
    pub(crate) flow: Vec<String>,
}

fn is_test_path(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|part| matches!(part, "test" | "tests" | "testdata" | "testutil"))
        || file.starts_with("test_")
        || file.ends_with("_test.rs")
        || file.ends_with("_test.go")
        || file.ends_with("_test.ts")
        || matches!(file, "test.rs" | "tests.rs")
        || file.contains(".test.")
        || file.contains(".spec.")
}

/// Minified and generated sources are not load-bearing modules.
fn is_noise_path(path: &str) -> bool {
    is_test_path(path)
        || path.contains(".min.")
        || path.contains("/third_party/")
        || path.contains("/generated/")
}

fn path_of(key: &str) -> String {
    key.rsplit_once(':')
        .map_or_else(|| key.to_owned(), |(path, _)| path.to_owned())
}

fn page_rank(
    nodes: &[String],
    edges: &BTreeMap<String, BTreeSet<String>>,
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

    let mut rank = vec![1.0 / count as f64; count];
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
            next[to] = (1.0 - DAMPING) / count as f64 + DAMPING * (passed + sink / count as f64);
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
fn file_graph(graph: &CallGraph) -> (Vec<String>, BTreeMap<String, BTreeSet<String>>) {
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
fn top_two(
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

/// A bounded, deterministic map of the code's structure.
pub(crate) fn overview(symbols: &[Symbol], graph: &CallGraph) -> Overview {
    let noisy: HashSet<&str> = symbols
        .iter()
        .map(|symbol| symbol.path.as_str())
        .filter(|path| is_noise_path(path))
        .collect();
    let (file_nodes, file_edges) = file_graph(graph);
    let file_ranks = page_rank(&file_nodes, &file_edges);

    let degree: HashMap<&str, usize> = graph
        .iter()
        .map(|(key, targets)| (key.as_str(), targets.len()))
        .collect();
    let mut incoming: HashSet<&str> = HashSet::new();
    for targets in graph.values() {
        incoming.extend(targets.iter().map(String::as_str));
    }
    let mut entry_points: Vec<&Symbol> = symbols
        .iter()
        .filter(|symbol| !noisy.contains(symbol.path.as_str()))
        .filter(|symbol| !symbol.is_test)
        .filter(|symbol| !GENERIC.contains(&symbol.name.as_str()))
        .filter(|symbol| !incoming.contains(symbol.key().as_str()))
        .collect();
    entry_points.sort_by(|a, b| {
        degree
            .get(b.key().as_str())
            .copied()
            .unwrap_or(0)
            .cmp(&degree.get(a.key().as_str()).copied().unwrap_or(0))
            .then_with(|| a.key().cmp(&b.key()))
    });
    entry_points.truncate(ENTRY_LIMIT);

    let mut by_file: BTreeMap<&str, Vec<&Symbol>> = BTreeMap::new();
    for symbol in symbols {
        by_file.entry(&symbol.path).or_default().push(symbol);
    }
    let mut important_files: Vec<FileHub> = by_file
        .into_iter()
        .filter(|(path, _)| !noisy.contains(*path))
        .map(|(path, members)| FileHub {
            path: path.to_owned(),
            score: file_ranks.get(path).copied().unwrap_or(0.0),
            symbols: top_two(&members, &degree, &noisy),
        })
        .collect();
    important_files.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
    important_files.truncate(FILE_LIMIT);

    let mut grouped: BTreeMap<String, Vec<&Symbol>> = BTreeMap::new();
    for symbol in symbols {
        let directory = symbol
            .path
            .rsplit_once('/')
            .map_or_else(|| ".".to_owned(), |(parent, _)| parent.to_owned());
        grouped.entry(directory).or_default().push(symbol);
    }
    let mut components: Vec<Component> = grouped
        .into_iter()
        .map(|(directory, members)| Component {
            directory,
            symbols: members.len(),
            top: top_two(&members, &degree, &noisy),
        })
        .collect();
    components.sort_by(|a, b| {
        b.symbols
            .cmp(&a.symbols)
            .then_with(|| a.directory.cmp(&b.directory))
    });
    components.truncate(COMPONENT_LIMIT);

    let test_keys: HashSet<String> = symbols
        .iter()
        .filter(|symbol| symbol.is_test || noisy.contains(symbol.path.as_str()))
        .map(Symbol::key)
        .collect();
    let mut starts: Vec<String> = entry_points.iter().map(|symbol| symbol.key()).collect();
    if starts.is_empty() {
        starts = graph
            .keys()
            .filter(|key| !test_keys.contains(*key))
            .take(FILE_LIMIT)
            .cloned()
            .collect();
    }
    let flow_graph: CallGraph = graph
        .iter()
        .map(|(from, targets)| {
            (
                from.clone(),
                targets
                    .iter()
                    .filter(|target| !test_keys.contains(*target) && !test_keys.contains(from))
                    .cloned()
                    .collect::<BTreeSet<String>>(),
            )
        })
        .filter(|(from, targets)| !test_keys.contains(from) && !targets.is_empty())
        .collect();

    let directories = symbols
        .iter()
        .filter_map(|symbol| symbol.path.rsplit_once('/'))
        .map(|(parent, _)| parent)
        .collect::<BTreeSet<_>>()
        .len();

    Overview {
        file_count: file_nodes.len(),
        directories,
        symbols: symbols.len(),
        calls: graph.values().map(BTreeSet::len).sum(),
        entry_points: entry_points.into_iter().cloned().collect(),
        important_files,
        components,
        flow: example_flow(&flow_graph, &starts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(name: &str, path: &str, line: usize) -> Symbol {
        Symbol {
            name: name.to_owned(),
            path: path.to_owned(),
            line,
            is_test: false,
        }
    }

    fn graph(edges: &[(&str, &str)]) -> CallGraph {
        let mut graph = CallGraph::new();
        for (from, to) in edges {
            graph
                .entry((*from).to_owned())
                .or_default()
                .insert((*to).to_owned());
        }
        graph
    }

    #[test]
    fn entry_points_are_nodes_nobody_calls() {
        let symbols = vec![
            symbol("main", "src/main.rs", 1),
            symbol("run", "src/app.rs", 2),
        ];
        let map = graph(&[("src/main.rs:1", "src/app.rs:2")]);
        let view = overview(&symbols, &map);
        assert_eq!(view.entry_points, vec![symbol("main", "src/main.rs", 1)]);
    }

    #[test]
    fn generic_names_are_not_offered_as_entry_points() {
        let symbols = vec![
            symbol("new", "src/lib.rs", 1),
            symbol("run", "src/app.rs", 2),
        ];
        let view = overview(&symbols, &CallGraph::new());
        assert_eq!(view.entry_points, vec![symbol("run", "src/app.rs", 2)]);
    }

    #[test]
    fn important_files_rank_a_file_many_callers_share() {
        let symbols = vec![
            symbol("a", "src/a.rs", 1),
            symbol("b", "src/b.rs", 1),
            symbol("hub", "src/hub.rs", 1),
        ];
        let map = graph(&[
            ("src/a.rs:1", "src/hub.rs:1"),
            ("src/b.rs:1", "src/hub.rs:1"),
        ]);
        let view = overview(&symbols, &map);
        assert_eq!(view.important_files[0].path, "src/hub.rs");
    }

    #[test]
    fn components_group_symbols_by_directory() {
        let symbols = vec![
            symbol("a", "src/one/a.rs", 1),
            symbol("b", "src/one/b.rs", 1),
            symbol("c", "src/two/c.rs", 1),
        ];
        let view = overview(&symbols, &CallGraph::new());
        assert_eq!(view.components[0].directory, "src/one");
        assert_eq!(view.components[0].symbols, 2);
    }
}
