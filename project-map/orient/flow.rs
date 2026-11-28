//! A bounded example chain through the call graph.
//!
//! A globally longest simple path is NP-hard once the graph has cycles, so the
//! walk starts at the entry points, follows sorted edges, and stops at a fixed
//! depth or visit budget. That keeps a 500k-call repo cheap and deterministic.

use super::analyze::CallGraph;
use std::collections::HashSet;

const MAX_DEPTH: usize = 8;
const VISIT_BUDGET: usize = 200_000;

fn walk(
    at: &str,
    graph: &CallGraph,
    path: &mut Vec<String>,
    seen: &mut HashSet<String>,
    best: &mut Vec<String>,
    budget: &mut usize,
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    if path.len() > best.len() || (path.len() == best.len() && *path < *best) {
        best.clone_from(path);
    }
    if path.len() >= MAX_DEPTH {
        return;
    }
    let Some(nexts) = graph.get(at) else {
        return;
    };
    for next in nexts {
        if !seen.insert(next.clone()) {
            continue;
        }
        path.push(next.clone());
        walk(next, graph, path, seen, best, budget);
        path.pop();
        seen.remove(next);
    }
}

/// The longest chain found within the budget, starting at the given symbols.
pub(crate) fn example_flow(graph: &CallGraph, starts: &[String]) -> Vec<String> {
    let mut best = Vec::new();
    let mut budget = VISIT_BUDGET;
    for start in starts {
        if budget == 0 {
            break;
        }
        let mut path = vec![start.clone()];
        let mut seen = HashSet::new();
        seen.insert(start.clone());
        walk(start, graph, &mut path, &mut seen, &mut best, &mut budget);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cycle_does_not_make_the_flow_search_explode() {
        let mut graph = CallGraph::new();
        graph
            .entry("src/a.rs:1".to_owned())
            .or_default()
            .insert("src/b.rs:1".to_owned());
        graph
            .entry("src/b.rs:1".to_owned())
            .or_default()
            .insert("src/a.rs:1".to_owned());
        graph
            .entry("src/b.rs:1".to_owned())
            .or_default()
            .insert("src/c.rs:1".to_owned());
        let flow = example_flow(&graph, &["src/a.rs:1".to_owned()]);
        assert_eq!(flow.len(), 3);
        assert!(flow.contains(&"src/c.rs:1".to_owned()));
    }
}
