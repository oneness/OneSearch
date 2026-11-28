//! Heuristic layers and cycles from the resolved call graph.
//!
//! This is a reading aid, not a type-aware architecture checker: a file's
//! layer comes from its path and role, and an "upward" call is one that points
//! from a lower-order layer back to a higher-order one. cycles are real SCCs
//! in the file graph.

use super::analyze::CallGraph;
use super::flow::cyclic_components;
use super::rank::{is_noise_path, role_of};
use std::collections::{BTreeMap, BTreeSet};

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

pub(crate) struct LayerView {
    pub(crate) files: Vec<(Layer, usize)>,
    pub(crate) upward: Vec<(String, String)>,
    pub(crate) cycles: Vec<Vec<String>>,
}

fn path_of(key: &str) -> String {
    key.rsplit_once(':')
        .map_or_else(|| key.to_owned(), |(path, _)| path.to_owned())
}

fn layer_of(path: &str) -> Layer {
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

pub(crate) fn view(graph: &CallGraph) -> LayerView {
    let mut counts: BTreeMap<Layer, usize> = BTreeMap::new();
    let mut files: BTreeSet<String> = BTreeSet::new();
    let mut upward: BTreeSet<(String, String)> = BTreeSet::new();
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
            if layer_of(&from_path) > layer_of(&to_path) {
                upward.insert((from_path.clone(), to_path));
            }
        }
    }
    for path in &files {
        *counts.entry(layer_of(path)).or_default() += 1;
    }

    LayerView {
        files: counts.into_iter().collect(),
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
        let map = graph(&[("src/search/index/mod.rs:1", "src/main.rs:1")]);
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
