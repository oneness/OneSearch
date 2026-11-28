//! Graph views: where to start, which files carry the flow, and a short path.
//!
//! Importance is ranked on a file-level graph, as in Aider's repo map: symbol
//! names alone are too ambiguous to call a hub. The flow is a longest path in
//! an acyclic view of the call graph, never a search over every simple path.
//! Every view is bounded, deterministic and biased toward non-test source.

use super::analyze::{CallGraph, Graph, Resolution, Symbol};
use super::concepts::{self, Concept};
use super::flow::dominant_flows;
use super::layers::{self, LayerView};
use super::runtime::{self, SurfaceKind};
use super::workspace::{self, WorkspaceView};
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
    pub(crate) role: &'static str,
    pub(crate) score: f64,
    pub(crate) symbols: Vec<String>,
}

pub(crate) struct Component {
    pub(crate) directory: String,
    pub(crate) role: &'static str,
    pub(crate) symbols: usize,
    pub(crate) top: Vec<String>,
}

pub(crate) struct FlowStep {
    pub(crate) key: String,
    pub(crate) resolution: Option<Resolution>,
}

pub(crate) struct NamedFlow {
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    pub(crate) steps: Vec<FlowStep>,
}

pub(crate) struct Overview {
    pub(crate) file_count: usize,
    pub(crate) directories: usize,
    pub(crate) symbols: usize,
    pub(crate) calls: usize,
    pub(crate) entry_points: Vec<Symbol>,
    pub(crate) important_files: Vec<FileHub>,
    pub(crate) components: Vec<Component>,
    pub(crate) flows: Vec<NamedFlow>,
    pub(crate) surfaces: Vec<runtime::Surface>,
    pub(crate) workspace: WorkspaceView,
    pub(crate) concepts: Vec<Concept>,
    pub(crate) layers: LayerView,
    pub(crate) ambiguous: usize,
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
pub(crate) fn is_noise_path(path: &str) -> bool {
    is_test_path(path)
        || path.contains(".min.")
        || path.contains("/third_party/")
        || path.contains("/generated/")
}

fn path_of(key: &str) -> String {
    key.rsplit_once(':')
        .map_or_else(|| key.to_owned(), |(path, _)| path.to_owned())
}

/// Symbols that actually expose an application: command-line dispatch, HTTP
/// handlers, the library face, and conventional runners. Helpers with no
/// incoming edge are kept as a fallback but never lead this list.
fn is_entry_surface(symbol: &Symbol) -> bool {
    let path = symbol.path.as_str();
    let file = path.rsplit('/').next().unwrap_or(path);
    matches!(
        file,
        "main.rs" | "lib.rs" | "args.rs" | "cli.rs" | "commands.rs" | "routes.rs" | "handlers.rs"
    ) || file.starts_with("main.")
        || path.contains("/cli/")
        || path.contains("/routes/")
        || path.contains("/handlers/")
        || matches!(
            symbol.name.as_str(),
            "main" | "run" | "execute" | "start" | "serve" | "dispatch" | "parse_args"
        )
        || symbol.name.starts_with("run_")
}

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

/// CLI helpers are named `run_search` in Rust and `runSearch` in JS/TS.
fn is_command(symbol: &Symbol) -> bool {
    let name = symbol.name.as_str();
    let camel = |prefix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.chars().next())
            .is_some_and(char::is_uppercase)
    };
    !symbol.is_test
        && (name.starts_with("run_")
            || name.starts_with("print_")
            || camel("run")
            || camel("print"))
}

fn command_name(name: &str) -> String {
    let stripped = name
        .strip_prefix("run_")
        .or_else(|| name.strip_prefix("print_"))
        .or_else(|| {
            let camel = |prefix: &str| {
                name.strip_prefix(prefix)
                    .and_then(|rest| rest.chars().next())
                    .is_some_and(char::is_uppercase)
                    .then(|| &name[prefix.len()..])
            };
            camel("run").or_else(|| camel("print"))
        })
        .unwrap_or(name);
    let mut out = String::new();
    for (at, character) in stripped.chars().enumerate() {
        if at > 0 && character.is_uppercase() {
            out.push(' ');
        }
        out.extend(character.to_lowercase());
    }
    out
}

/// The longest directory shared by every file in a subsystem, or `.` when
/// the group spans unrelated roots.
fn common_directory(paths: &BTreeSet<&str>) -> String {
    let mut common: Option<Vec<String>> = None;
    for path in paths {
        let mut parts: Vec<String> = path
            .split('/')
            .take(path.split('/').count().saturating_sub(1))
            .map(str::to_owned)
            .collect();
        common = Some(match common {
            None => parts,
            Some(previous) => {
                parts.truncate(previous.len().min(parts.len()));
                let shared = parts
                    .iter()
                    .zip(previous.iter())
                    .take_while(|(a, b)| a == b)
                    .count();
                parts.truncate(shared);
                parts
            }
        });
    }
    common
        .filter(|parts| !parts.is_empty())
        .map(|parts| parts.join("/"))
        .unwrap_or_else(|| ".".to_owned())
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
pub(crate) fn overview(built: &Graph) -> Overview {
    let symbols = &built.symbols;
    let graph = &built.calls;
    let noisy: HashSet<&str> = symbols
        .iter()
        .map(|symbol| symbol.path.as_str())
        .filter(|path| is_noise_path(path))
        .collect();
    let clean: CallGraph = graph
        .iter()
        .map(|(from, targets)| {
            (
                from.clone(),
                targets
                    .iter()
                    .filter(|target| !noisy.contains(path_of(target).as_str()))
                    .cloned()
                    .collect::<BTreeSet<String>>(),
            )
        })
        .filter(|(from, targets)| !noisy.contains(path_of(from).as_str()) && !targets.is_empty())
        .collect();
    let visible: Vec<&Symbol> = symbols
        .iter()
        .filter(|symbol| !noisy.contains(symbol.path.as_str()))
        .collect();
    let degree: HashMap<&str, usize> = clean
        .iter()
        .map(|(key, targets)| (key.as_str(), targets.len()))
        .collect();
    let mut incoming: HashSet<&str> = HashSet::new();
    for targets in clean.values() {
        incoming.extend(targets.iter().map(String::as_str));
    }
    let mut entry_points: Vec<&Symbol> = visible
        .iter()
        .copied()
        .filter(|symbol| !symbol.is_test)
        .filter(|symbol| !GENERIC.contains(&symbol.name.as_str()))
        .filter(|symbol| !incoming.contains(symbol.key().as_str()))
        .collect();
    entry_points.sort_by(|a, b| {
        is_entry_surface(b)
            .cmp(&is_entry_surface(a))
            .then_with(|| b.is_public.cmp(&a.is_public))
            .then_with(|| {
                degree
                    .get(b.key().as_str())
                    .copied()
                    .unwrap_or(0)
                    .cmp(&degree.get(a.key().as_str()).copied().unwrap_or(0))
            })
            .then_with(|| a.key().cmp(&b.key()))
    });
    entry_points.truncate(ENTRY_LIMIT);

    let seeds: BTreeSet<String> = entry_points
        .iter()
        .take(3)
        .map(|symbol| path_of(&symbol.key()))
        .collect();
    let (file_nodes, file_edges) = file_graph(&clean);
    let file_ranks = page_rank(&file_nodes, &file_edges, &seeds);

    let mut by_file: BTreeMap<&str, Vec<&Symbol>> = BTreeMap::new();
    for symbol in &visible {
        by_file.entry(&symbol.path).or_default().push(symbol);
    }
    let mut important_files: Vec<FileHub> = by_file
        .into_iter()
        .map(|(path, members)| FileHub {
            path: path.to_owned(),
            role: role_of(path),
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

    let mut undirected: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut file_out: BTreeMap<&str, usize> = BTreeMap::new();
    let mut file_in: BTreeMap<&str, usize> = BTreeMap::new();
    for (from, targets) in &file_edges {
        file_out.insert(from, targets.len());
        for to in targets {
            undirected.entry(from).or_default().insert(to);
            undirected.entry(to).or_default().insert(from);
            *file_in.entry(to.as_str()).or_default() += 1;
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut components: Vec<Component> = Vec::new();
    for file in &file_nodes {
        if !seen.insert(file.as_str()) {
            continue;
        }
        let mut stack = vec![file.as_str()];
        let mut group: BTreeSet<&str> = BTreeSet::new();
        while let Some(at) = stack.pop() {
            group.insert(at);
            for next in undirected.get(at).into_iter().flatten() {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        let directory = common_directory(&group);
        let role = if group
            .iter()
            .any(|path| file_out.get(path).copied().unwrap_or(0) >= 8)
        {
            "DISPATCHER"
        } else if group
            .iter()
            .any(|path| file_in.get(path).copied().unwrap_or(0) >= 8)
        {
            "DOMINATOR"
        } else {
            role_of(&directory)
        };
        // One connected component can span the whole repository through a
        // few hub files. A component too large to read falls back to folders,
        // which at least names where the work lives.
        let groups: Vec<(String, &'static str, BTreeSet<&str>)> = if group.len() > 12 {
            let mut by_dir: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
            for path in &group {
                let dir = path
                    .rsplit_once('/')
                    .map_or_else(|| ".".to_owned(), |(parent, _)| parent.to_owned());
                by_dir.entry(dir).or_default().insert(path);
            }
            by_dir
                .into_iter()
                .map(|(dir, members)| {
                    let role = role_of(&dir);
                    (dir, role, members)
                })
                .collect()
        } else {
            vec![(directory, role, group)]
        };
        for (directory, role, group) in groups {
            let members: Vec<&Symbol> = visible
                .iter()
                .copied()
                .filter(|symbol| group.contains(symbol.path.as_str()))
                .collect();
            components.push(Component {
                role,
                directory,
                symbols: members.len(),
                top: top_two(&members, &degree, &noisy),
            });
        }
    }
    components.sort_by(|a, b| {
        b.symbols
            .cmp(&a.symbols)
            .then_with(|| a.directory.cmp(&b.directory))
    });
    components.truncate(COMPONENT_LIMIT);

    let mut commands: Vec<&Symbol> = visible
        .iter()
        .copied()
        .filter(|symbol| is_command(symbol))
        .collect();
    commands.sort_by_key(|symbol| symbol.key());
    let surfaces = runtime::detect(built);
    if commands.is_empty() && surfaces.iter().all(|surface| surface.endpoints.is_empty()) {
        commands = entry_points.iter().copied().take(3).collect();
    }
    let mut flows: Vec<NamedFlow> = Vec::new();
    let mut push_flow = |name: String, kind: &'static str, root: String| {
        let Some(path) = dominant_flows(&clean, &[root]).into_iter().next() else {
            return;
        };
        if flows.iter().any(|named| {
            named
                .steps
                .iter()
                .map(|step| step.key.as_str())
                .eq(path.iter().map(String::as_str))
        }) {
            return;
        }
        let steps = path
            .iter()
            .enumerate()
            .map(|(at, key)| FlowStep {
                key: key.clone(),
                resolution: at.checked_sub(1).and_then(|previous| {
                    built
                        .provenance
                        .get(&path[previous])
                        .and_then(|edges| edges.get(key))
                        .copied()
                }),
            })
            .collect();
        flows.push(NamedFlow { name, kind, steps });
    };

    for command in commands.into_iter().take(3) {
        push_flow(command_name(&command.name), "cli", command.key());
    }

    for surface in &surfaces {
        match surface.kind {
            SurfaceKind::Server => {
                if let Some(root) = &surface.root {
                    push_flow("server start".to_owned(), "server", root.clone());
                }
                for endpoint in surface.endpoints.iter().take(3) {
                    if let Some(handler) = &endpoint.handler {
                        push_flow(
                            format!("{} {}", endpoint.method, endpoint.path),
                            "endpoint",
                            handler.clone(),
                        );
                    }
                }
            }
            SurfaceKind::Endpoint => {
                for endpoint in surface.endpoints.iter().take(3) {
                    if let Some(handler) = &endpoint.handler {
                        push_flow(
                            format!("{} {}", endpoint.method, endpoint.path),
                            "endpoint",
                            handler.clone(),
                        );
                    }
                }
            }
            SurfaceKind::Client => {
                if let Some(root) = &surface.root {
                    push_flow("client requests".to_owned(), "client", root.clone());
                }
            }
        }
    }

    let workspace = workspace::view(&built.root).unwrap_or(WorkspaceView {
        members: Vec::new(),
        edges: Vec::new(),
    });
    let concepts = concepts::view(built);

    let directories = visible
        .iter()
        .filter_map(|symbol| symbol.path.rsplit_once('/'))
        .map(|(parent, _)| parent)
        .collect::<BTreeSet<_>>()
        .len();

    Overview {
        file_count: file_nodes.len(),
        directories,
        symbols: visible.len(),
        calls: clean.values().map(BTreeSet::len).sum(),
        entry_points: entry_points.into_iter().cloned().collect(),
        important_files,
        components,
        flows,
        surfaces,
        workspace,
        concepts,
        layers: layers::view(graph),
        ambiguous: built.ambiguous,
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
            is_public: false,
        }
    }

    fn built(symbols: Vec<Symbol>, edges: &[(&str, &str)]) -> Graph {
        let mut calls = CallGraph::new();
        for (from, to) in edges {
            calls
                .entry((*from).to_owned())
                .or_default()
                .insert((*to).to_owned());
        }
        Graph {
            root: std::path::PathBuf::from("."),
            symbols,
            calls,
            provenance: BTreeMap::new(),
            ambiguous: 0,
        }
    }

    #[test]
    fn entry_points_are_nodes_nobody_calls() {
        let symbols = vec![
            symbol("main", "src/main.rs", 1),
            symbol("run", "src/app.rs", 2),
        ];
        let view = overview(&built(symbols, &[("src/main.rs:1", "src/app.rs:2")]));
        assert_eq!(view.entry_points, vec![symbol("main", "src/main.rs", 1)]);
    }

    #[test]
    fn generic_names_are_not_offered_as_entry_points() {
        let symbols = vec![
            symbol("new", "src/lib.rs", 1),
            symbol("run", "src/app.rs", 2),
        ];
        let view = overview(&built(symbols, &[]));
        assert_eq!(view.entry_points, vec![symbol("run", "src/app.rs", 2)]);
    }

    #[test]
    fn important_files_rank_a_file_many_callers_share() {
        let symbols = vec![
            symbol("a", "src/a.rs", 1),
            symbol("b", "src/b.rs", 1),
            symbol("hub", "src/hub.rs", 1),
        ];
        let view = overview(&built(
            symbols,
            &[
                ("src/a.rs:1", "src/hub.rs:1"),
                ("src/b.rs:1", "src/hub.rs:1"),
            ],
        ));
        assert_eq!(view.important_files[0].path, "src/hub.rs");
    }

    #[test]
    fn connected_files_form_one_subsystem() {
        let symbols = vec![
            symbol("a", "src/one/a.rs", 1),
            symbol("b", "src/one/b.rs", 1),
            symbol("c", "src/two/c.rs", 1),
        ];
        let view = overview(&built(
            symbols,
            &[
                ("src/one/a.rs:1", "src/two/c.rs:1"),
                ("src/one/b.rs:1", "src/two/c.rs:1"),
            ],
        ));
        assert!(view
            .components
            .iter()
            .any(|component| component.symbols == 3));
    }

    #[test]
    fn fixtures_are_not_components_or_shape() {
        let symbols = vec![
            symbol("real", "src/a.rs", 1),
            symbol("fixture", "tests/fixtures/code/a.rs", 1),
        ];
        let view = overview(&built(symbols, &[]));
        assert!(view
            .components
            .iter()
            .all(|component| !component.directory.contains("fixtures")));
        assert_eq!(view.symbols, 1);
    }

    #[test]
    fn a_command_symbol_gets_a_named_flow() {
        let symbols = vec![
            symbol("run_search", "src/main.rs", 1),
            symbol("query", "src/search/mod.rs", 2),
            symbol("fuse", "src/search/ranking/mod.rs", 3),
        ];
        let view = overview(&built(
            symbols,
            &[
                ("src/main.rs:1", "src/search/mod.rs:2"),
                ("src/search/mod.rs:2", "src/search/ranking/mod.rs:3"),
            ],
        ));
        assert_eq!(view.flows[0].name, "search");
        assert_eq!(view.flows[0].steps.len(), 3);
    }
}
