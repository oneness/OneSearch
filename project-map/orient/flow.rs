//! Dominant flows through the call graph.
//!
//! A longest chain is easy to produce and easy to misread: one accidental
//! cross-file name resolution can make it look like the program's main path.
//! Here the graph is condensed into strongly connected components, traversal
//! counts weight each edge by how many root-to-sink paths use it, and the
//! heaviest outgoing edge is followed from each root. The result is a small
//! set of backbones, not an arbitrary walk.

use super::analyze::CallGraph;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const MAX_STEPS: usize = 7;
const MAX_FLOWS: usize = 3;

/// Kosaraju's two passes, iterative so a deep graph cannot overflow the stack.
/// Returns one representative symbol key per component and the component of
/// each symbol.
fn condense(graph: &CallGraph) -> (Vec<String>, HashMap<String, usize>, Vec<Vec<String>>) {
    let mut nodes: BTreeSet<String> = BTreeSet::new();
    for (from, targets) in graph {
        nodes.insert(from.clone());
        nodes.extend(targets.iter().cloned());
    }
    let mut reverse: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (from, targets) in graph {
        for to in targets {
            reverse.entry(to.clone()).or_default().insert(from.clone());
        }
    }

    let mut visited: HashSet<String> = HashSet::new();
    let mut finished = Vec::new();
    for start in &nodes {
        if visited.contains(start) {
            continue;
        }
        visited.insert(start.clone());
        let mut stack = vec![(start.clone(), false)];
        while let Some((node, exiting)) = stack.pop() {
            if exiting {
                finished.push(node);
                continue;
            }
            stack.push((node.clone(), true));
            for next in graph.get(&node).into_iter().flatten() {
                if visited.insert(next.clone()) {
                    stack.push((next.clone(), false));
                }
            }
        }
    }

    let mut component_of: HashMap<String, usize> = HashMap::new();
    let mut representatives = Vec::new();
    let mut groups = Vec::new();
    for start in finished.iter().rev() {
        if component_of.contains_key(start) {
            continue;
        }
        let id = representatives.len();
        let mut members = Vec::new();
        let mut stack = vec![start.clone()];
        component_of.insert(start.clone(), id);
        while let Some(node) = stack.pop() {
            members.push(node.clone());
            for next in reverse.get(&node).into_iter().flatten() {
                if !component_of.contains_key(next) {
                    component_of.insert(next.clone(), id);
                    stack.push(next.clone());
                }
            }
        }
        representatives.push(
            members
                .iter()
                .min()
                .cloned()
                .unwrap_or_else(|| start.clone()),
        );
        groups.push(members);
    }
    (representatives, component_of, groups)
}

/// Components with a cycle, offered as evidence in the layering view.
pub(crate) fn cyclic_components(graph: &CallGraph) -> Vec<Vec<String>> {
    let (_, _, groups) = condense(graph);
    groups
        .into_iter()
        .filter(|members| members.len() > 1)
        .collect()
}

fn root_of(key: &str) -> &str {
    key.split('/').next().unwrap_or(key)
}

fn topological(order: &[String], edges: &BTreeMap<usize, BTreeSet<usize>>) -> Vec<usize> {
    let mut degree = vec![0usize; order.len()];
    for targets in edges.values() {
        for to in targets {
            degree[*to] += 1;
        }
    }
    let mut ready: BTreeSet<usize> = (0..order.len()).filter(|id| degree[*id] == 0).collect();
    let mut out = Vec::with_capacity(order.len());
    while let Some(&id) = ready.iter().next() {
        ready.remove(&id);
        out.push(id);
        for to in edges.get(&id).into_iter().flatten() {
            degree[*to] -= 1;
            if degree[*to] == 0 {
                ready.insert(*to);
            }
        }
    }
    if out.len() < order.len() {
        let mut missing: Vec<usize> = (0..order.len()).filter(|id| !out.contains(id)).collect();
        out.append(&mut missing);
    }
    out
}

/// Up to three heaviest root-to-sink chains, each as symbol keys.
pub(crate) fn dominant_flows(graph: &CallGraph, starts: &[String]) -> Vec<Vec<String>> {
    if graph.is_empty() {
        return Vec::new();
    }
    let (representatives, component_of, _) = condense(graph);
    let count = representatives.len();
    let mut edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut incoming: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for (from, targets) in graph {
        let Some(&source) = component_of.get(from) else {
            continue;
        };
        for to in targets {
            if let Some(&target) = component_of.get(to) {
                if source != target {
                    edges.entry(source).or_default().insert(target);
                    incoming.entry(target).or_default().insert(source);
                }
            }
        }
    }

    let roots: BTreeSet<usize> = starts
        .iter()
        .filter_map(|key| component_of.get(key).copied())
        .collect();
    let sinks: BTreeSet<usize> = (0..count).filter(|id| !edges.contains_key(id)).collect();
    let order = topological(&representatives, &edges);

    let mut forward = vec![0u64; count];
    for &id in &order {
        if roots.contains(&id) {
            forward[id] = forward[id].saturating_add(1);
        }
        for from in incoming.get(&id).into_iter().flatten() {
            forward[id] = forward[id].saturating_add(forward[*from]);
        }
    }
    let mut backward = vec![0u64; count];
    for &id in order.iter().rev() {
        if sinks.contains(&id) {
            backward[id] = backward[id].saturating_add(1);
        }
        for to in edges.get(&id).into_iter().flatten() {
            backward[id] = backward[id].saturating_add(backward[*to]);
        }
    }
    let weight = |from: usize, to: usize| {
        let back = if root_of(&representatives[from]) == root_of(&representatives[to]) {
            backward[to]
        } else {
            // A call that jumps between the app, build script and tools is
            // usually a same-name coincidence, not the application's spine.
            backward[to] / 8
        };
        forward[from].saturating_mul(back)
    };

    let mut ordered_roots: Vec<usize> = roots.into_iter().collect();
    ordered_roots.sort_by(|a, b| forward[*b].cmp(&forward[*a]).then_with(|| a.cmp(b)));

    let mut flows: Vec<Vec<String>> = Vec::new();
    for root in ordered_roots {
        if flows.len() >= MAX_FLOWS {
            break;
        }
        let mut path = vec![representatives[root].clone()];
        let mut at = root;
        for _ in 1..MAX_STEPS {
            let Some(nexts) = edges.get(&at) else {
                break;
            };
            let best = nexts
                .iter()
                .copied()
                .max_by_key(|id| (weight(at, *id), representatives[*id].clone()));
            let Some(next) = best else {
                break;
            };
            path.push(representatives[next].clone());
            at = next;
        }
        if path.len() > 1 && !flows.contains(&path) {
            flows.push(path);
        }
    }
    flows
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
    fn a_cycle_does_not_make_the_flow_search_explode() {
        let map = graph(&[
            ("src/a.rs:1", "src/b.rs:1"),
            ("src/b.rs:1", "src/a.rs:1"),
            ("src/b.rs:1", "src/c.rs:1"),
        ]);
        let flow = dominant_flows(&map, &["src/a.rs:1".to_owned()]);
        assert_eq!(flow.len(), 1);
        assert_eq!(flow[0].len(), 2);
        assert!(flow[0].contains(&"src/c.rs:1".to_owned()));
    }

    #[test]
    fn the_heaviest_backbone_wins_over_a_longer_chain() {
        let map = graph(&[
            ("src/a.rs:1", "src/b.rs:1"),
            ("src/b.rs:1", "src/d.rs:1"),
            ("src/a.rs:1", "src/c.rs:1"),
            ("src/c.rs:1", "src/d.rs:1"),
            ("src/c.rs:1", "src/e.rs:1"),
        ]);
        let flow = dominant_flows(&map, &["src/a.rs:1".to_owned()]);
        assert_eq!(flow[0], vec!["src/a.rs:1", "src/c.rs:1", "src/e.rs:1"]);
    }

    #[test]
    fn a_flow_is_bounded_to_a_short_readable_chain() {
        let mut edges = Vec::new();
        for step in 0..12 {
            edges.push((
                format!("src/{step:02}.rs:1"),
                format!("src/{:02}.rs:1", step + 1),
            ));
        }
        let map: CallGraph = edges
            .into_iter()
            .map(|(from, to)| (from, BTreeSet::from([to])))
            .collect();
        let flow = dominant_flows(&map, &["src/00.rs:1".to_owned()]);
        assert_eq!(flow[0].len(), MAX_STEPS);
    }
}
