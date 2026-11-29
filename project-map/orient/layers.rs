//! Dependency-derived layers and cycles from the resolved call graph.
//!
//! A design structure matrix orders files by call direction, with feedback
//! edges removed before levels are assigned. Path roles still name the layer,
//! but cannot put a root below its callees. Cycles are real SCCs.

use super::analyze::CallGraph;
use super::flow::cyclic_components;
use super::rank::{is_noise_path, role_of};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Layer {
    Surface,
    Service,
    Client,
    Orchestration,
    Engine,
    State,
    Edge,
    Glue,
}

impl Layer {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Surface => "SURFACE",
            Self::Service => "SERVICE",
            Self::Client => "CLIENT",
            Self::Orchestration => "ORCHESTRATION",
            Self::Engine => "ENGINE",
            Self::State => "STATE",
            Self::Edge => "EDGE",
            Self::Glue => "GLUE",
        }
    }
}

fn surface_path(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    matches!(
        file,
        "main.rs" | "args.rs" | "cli.rs" | "routes.rs" | "handlers.rs"
    ) || file.starts_with("main.")
}

/// Edges that close a DFS cycle become feedback edges in the DSM.
fn feedback_edges(
    files: &BTreeSet<String>,
    edges: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<(String, String)> {
    let mut colour: BTreeMap<String, u8> = BTreeMap::new();
    let mut feedback = BTreeSet::new();
    let mut starts: Vec<&String> = files.iter().collect();
    starts.sort_by_key(|path| (!surface_path(path), (*path).clone()));
    for start in starts {
        if colour.contains_key(start) {
            continue;
        }
        colour.insert(start.clone(), 1);
        let mut stack: Vec<(String, Vec<String>)> = vec![(
            start.clone(),
            edges
                .get(start)
                .map(|targets| targets.iter().cloned().collect())
                .unwrap_or_default(),
        )];
        while let Some((node, children)) = stack.last_mut() {
            if let Some(next) = children.pop() {
                match colour.get(&next).copied() {
                    Some(1) => {
                        feedback.insert((node.clone(), next));
                    }
                    None => {
                        colour.insert(next.clone(), 1);
                        let kids = edges
                            .get(&next)
                            .map(|targets| targets.iter().cloned().collect())
                            .unwrap_or_default();
                        stack.push((next, kids));
                    }
                    _ => {}
                }
            } else {
                colour.insert(node.clone(), 2);
                stack.pop();
            }
        }
    }
    feedback
}

/// Longest-path levels in the acyclic view of the dependency matrix.
fn dependency_levels(
    files: &BTreeSet<String>,
    edges: &BTreeMap<String, BTreeSet<String>>,
    feedback: &BTreeSet<(String, String)>,
) -> BTreeMap<String, usize> {
    let mut outgoing: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut incoming: BTreeMap<String, usize> = BTreeMap::new();
    for file in files {
        outgoing.entry(file.clone()).or_default();
        incoming.entry(file.clone()).or_default();
    }
    for (from, targets) in edges {
        for to in targets {
            if feedback.contains(&(from.clone(), to.clone())) {
                continue;
            }
            outgoing.entry(from.clone()).or_default().push(to.clone());
            *incoming.entry(to.clone()).or_default() += 1;
        }
    }
    let mut levels: BTreeMap<String, usize> = BTreeMap::new();
    let mut queue: VecDeque<String> = incoming
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(path, _)| path.clone())
        .collect();
    while let Some(node) = queue.pop_front() {
        let level = levels.get(&node).copied().unwrap_or(0);
        for next in outgoing.get(&node).into_iter().flatten() {
            let candidate = level + 1;
            if candidate > levels.get(next).copied().unwrap_or(0) {
                levels.insert(next.clone(), candidate);
            }
            let left = incoming.get_mut(next).map(|count| {
                *count = count.saturating_sub(1);
                *count
            });
            if left == Some(0) {
                queue.push_back(next.clone());
            }
        }
    }
    for file in files {
        levels.entry(file.clone()).or_insert(0);
    }
    levels
}

pub(crate) struct LayerView {
    pub(crate) files: Vec<(Layer, usize)>,
    pub(crate) assignments: Vec<(String, Layer)>,
    pub(crate) upward: Vec<(String, String)>,
    pub(crate) cycles: Vec<Vec<String>>,
}

fn path_of(key: &str) -> String {
    key.rsplit_once(':')
        .map_or_else(|| key.to_owned(), |(path, _)| path.to_owned())
}

fn layer_from_path(path: &str) -> Layer {
    match role_of(path) {
        "PUBLIC SURFACE" => Layer::Surface,
        "SERVICE" => Layer::Service,
        "CLIENT" => Layer::Client,
        "STATE" => Layer::State,
        "EDGE" => Layer::Edge,
        "GLUE" => Layer::Glue,
        _ if path.ends_with("mod.rs") => Layer::Orchestration,
        _ => Layer::Engine,
    }
}

/// Path roles name a layer, but the dependency level wins at the extremes.
fn layer_for(path: &str, depth: usize, base: Layer) -> Layer {
    if depth == 0 && base != Layer::Glue {
        Layer::Surface
    } else if matches!(base, Layer::Service | Layer::Client) {
        let lowered = path.to_ascii_lowercase();
        if lowered.contains("state")
            || lowered.contains("/db")
            || lowered.contains("persist")
            || lowered.contains("store")
            || lowered.contains("cache")
        {
            Layer::State
        } else {
            Layer::Engine
        }
    } else if base == Layer::Engine
        && (path.to_ascii_lowercase().contains("state")
            || path.to_ascii_lowercase().contains("/db"))
    {
        Layer::State
    } else {
        base
    }
}

pub(crate) fn view(graph: &CallGraph) -> LayerView {
    let mut counts: BTreeMap<Layer, usize> = BTreeMap::new();
    let mut files: BTreeSet<String> = BTreeSet::new();
    let mut file_graph: CallGraph = BTreeMap::new();

    for (from, targets) in graph {
        let from_path = path_of(from);
        if is_noise_path(&from_path) {
            continue;
        }
        files.insert(from_path.clone());
        for to in targets {
            let to_path = path_of(to);
            if is_noise_path(&to_path) || from_path == to_path {
                continue;
            }
            files.insert(to_path.clone());
            file_graph
                .entry(from_path.clone())
                .or_default()
                .insert(to_path.clone());
        }
    }
    let feedback = feedback_edges(&files, &file_graph);
    let levels = dependency_levels(&files, &file_graph, &feedback);
    let assignments: Vec<(String, Layer)> = files
        .iter()
        .map(|path| {
            let depth = levels.get(path).copied().unwrap_or(0);
            (path.clone(), layer_for(path, depth, layer_from_path(path)))
        })
        .collect();
    let assigned: BTreeMap<&str, Layer> = assignments
        .iter()
        .map(|(path, layer)| (path.as_str(), *layer))
        .collect();
    let upward: BTreeSet<(String, String)> =
        feedback
            .into_iter()
            .chain(file_graph.iter().flat_map(|(from, targets)| {
                targets.iter().map(move |to| (from.clone(), to.clone()))
            }))
            .filter(|(from, to)| {
                assigned
                    .get(from.as_str())
                    .copied()
                    .unwrap_or(Layer::Engine)
                    > assigned.get(to.as_str()).copied().unwrap_or(Layer::Engine)
            })
            .collect();
    for (_, layer) in &assignments {
        *counts.entry(*layer).or_default() += 1;
    }

    LayerView {
        files: counts.into_iter().collect(),
        assignments,
        upward: upward.into_iter().take(5).collect(),
        cycles: cyclic_components(&file_graph)
            .into_iter()
            .map(|members| {
                if members.len() > 6 {
                    vec![format!(
                        "{} and {} more files",
                        members.first().map(String::as_str).unwrap_or("cycle"),
                        members.len().saturating_sub(1)
                    )]
                } else {
                    members
                }
            })
            .take(3)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn an_edge_back_to_a_surface_file_is_upward() {
        let map = graph(&[
            ("src/main.rs:1", "src/search/index/mod.rs:1"),
            ("src/search/index/mod.rs:1", "src/main.rs:1"),
        ]);
        let view = view(&map);
        assert!(view.upward.contains(&(
            "src/search/index/mod.rs".to_owned(),
            "src/main.rs".to_owned()
        )));
    }

    #[test]
    fn a_cycle_between_files_is_reported() {
        let map = graph(&[("src/a.rs:1", "src/b.rs:1"), ("src/b.rs:1", "src/a.rs:1")]);
        let view = view(&map);
        assert_eq!(view.cycles.len(), 1);
        assert_eq!(view.cycles[0].len(), 2);
    }
}
