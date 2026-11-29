//! Deterministic Louvain-style modularity partitioning of a file graph.
//!
//! Connected components split a monorepo into one giant blob as soon as a few
//! hub files bridge everything. Modularity-based community detection keeps
//! dense neighbourhoods together and cuts the bridges, which is closer to how
//! a reader perceives subsystems. This is the first phase of Louvain: each
//! file starts alone and moves to the neighbouring community with the best
//! modularity gain, in sorted order, until the partition is stable.

use std::collections::{BTreeMap, BTreeSet};

const MAX_PASSES: usize = 8;
pub(crate) const DEFAULT_RESOLUTION: f64 = 1.0;
const MIN_GROUP: usize = 3;

/// Weighted undirected view of the directed call graph.
fn undirected(
    edges: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, BTreeMap<String, f64>> {
    let mut graph: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    for (from, targets) in edges {
        for to in targets {
            if from == to {
                continue;
            }
            *graph
                .entry(from.clone())
                .or_default()
                .entry(to.clone())
                .or_default() += 1.0;
            *graph
                .entry(to.clone())
                .or_default()
                .entry(from.clone())
                .or_default() += 1.0;
        }
    }
    graph
}

/// Leiden's key guarantee: a reported community must be connected. Louvain's
/// local moves can leave disconnected groups, so split any group the
/// undirected graph cannot reach in one walk.
fn refine_connected(
    group: BTreeSet<String>,
    graph: &BTreeMap<String, BTreeMap<String, f64>>,
) -> Vec<BTreeSet<String>> {
    let mut remaining = group;
    let mut out = Vec::new();
    while let Some(start) = remaining.iter().next().cloned() {
        let mut stack = vec![start.clone()];
        let mut component = BTreeSet::new();
        component.insert(start);
        while let Some(node) = stack.pop() {
            for next in graph
                .get(&node)
                .map(|neighbours| neighbours.keys())
                .into_iter()
                .flatten()
            {
                if remaining.contains(next) && component.insert(next.clone()) {
                    stack.push(next.clone());
                }
            }
        }
        for node in &component {
            remaining.remove(node);
        }
        out.push(component);
    }
    out
}

/// A group of one or two files is rarely a subsystem a reader would name.
/// Merge it into the neighbouring group it talks to most, deterministically.
fn merge_tiny(
    mut groups: Vec<BTreeSet<String>>,
    graph: &BTreeMap<String, BTreeMap<String, f64>>,
) -> Vec<BTreeSet<String>> {
    loop {
        let owner: BTreeMap<&str, usize> = groups
            .iter()
            .enumerate()
            .flat_map(|(id, group)| group.iter().map(move |node| (node.as_str(), id)))
            .collect();
        let tiny = groups
            .iter()
            .enumerate()
            .filter(|(_, group)| !group.is_empty() && group.len() < MIN_GROUP)
            .min_by(|(left, a), (right, b)| {
                a.len()
                    .cmp(&b.len())
                    .then_with(|| a.iter().next().cmp(&b.iter().next()))
                    .then_with(|| left.cmp(right))
            })
            .map(|(id, _)| id);
        let Some(tiny) = tiny else {
            return groups;
        };
        let mut weights: BTreeMap<usize, f64> = BTreeMap::new();
        for node in &groups[tiny] {
            for neighbour in graph
                .get(node)
                .map(|targets| targets.keys())
                .into_iter()
                .flatten()
            {
                if let Some(&other) = owner.get(neighbour.as_str()) {
                    if other != tiny {
                        *weights.entry(other).or_default() += graph[node][neighbour];
                    }
                }
            }
        }
        let target = weights
            .into_iter()
            .max_by(|(left, a), (right, b)| {
                a.total_cmp(b).then_with(|| {
                    groups[*right]
                        .iter()
                        .next()
                        .cmp(&groups[*left].iter().next())
                })
            })
            .map(|(id, _)| id);
        let Some(target) = target else {
            return groups;
        };
        let moved = std::mem::take(&mut groups[tiny]);
        groups[target].extend(moved);
        groups.retain(|group| !group.is_empty());
    }
}

/// Partition nodes into communities. Isolated nodes stay separate; callers can
/// adopt them by directory if they want directory-shaped groups too.
pub(crate) fn partition(
    nodes: &[String],
    edges: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<BTreeSet<String>> {
    partition_with_resolution(nodes, edges, DEFAULT_RESOLUTION)
}

/// Modularity gain with a resolution parameter: below 1 favours larger
/// communities, above 1 favours smaller ones. The default is chosen by the
/// benchmark, not by taste.
pub(crate) fn partition_with_resolution(
    nodes: &[String],
    edges: &BTreeMap<String, BTreeSet<String>>,
    resolution: f64,
) -> Vec<BTreeSet<String>> {
    let graph = undirected(edges);
    let mut community: BTreeMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(at, node)| (node.clone(), at))
        .collect();
    let mut degree: BTreeMap<String, f64> = BTreeMap::new();
    for (node, neighbours) in &graph {
        degree.insert(node.clone(), neighbours.values().sum());
    }
    let two_m: f64 = degree.values().sum();
    if two_m == 0.0 {
        return nodes
            .iter()
            .map(|node| BTreeSet::from([node.clone()]))
            .collect();
    }

    for _ in 0..MAX_PASSES {
        let mut changed = false;
        let mut volume: BTreeMap<usize, f64> = BTreeMap::new();
        for (node, id) in &community {
            *volume.entry(*id).or_default() += degree.get(node).copied().unwrap_or(0.0);
        }
        let mut connections: BTreeMap<usize, f64> = BTreeMap::new();

        for node in nodes {
            let neighbours: Vec<String> = graph
                .get(node)
                .map(|targets| targets.keys().cloned().collect())
                .unwrap_or_default();
            if neighbours.is_empty() {
                continue;
            }
            connections.clear();
            for neighbour in &neighbours {
                let weight = graph
                    .get(node)
                    .and_then(|targets| targets.get(neighbour))
                    .copied()
                    .unwrap_or(0.0);
                *connections
                    .entry(community[neighbour.as_str()])
                    .or_default() += weight;
            }
            let current = community[node.as_str()];
            let own = degree.get(node).copied().unwrap_or(0.0);
            let mut best = current;
            let mut best_gain = connections.get(&current).copied().unwrap_or(0.0)
                - resolution * own * volume.get(&current).copied().unwrap_or(0.0) / two_m;
            for (id, connected) in &connections {
                if *id == current {
                    continue;
                }
                let gain =
                    *connected - resolution * own * volume.get(id).copied().unwrap_or(0.0) / two_m;
                if gain > best_gain + 1e-9 || ((gain - best_gain).abs() <= 1e-9 && *id < best) {
                    best = *id;
                    best_gain = gain;
                }
            }
            if best != current {
                *volume.entry(current).or_default() -= own;
                *volume.entry(best).or_default() += own;
                community.insert(node.clone(), best);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut groups: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for (node, id) in community {
        groups.entry(id).or_default().insert(node);
    }
    let connected: Vec<BTreeSet<String>> = groups
        .into_values()
        .flat_map(|group| refine_connected(group, &graph))
        .collect();
    merge_tiny(connected, &graph)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edges(pairs: &[(&str, &str)]) -> BTreeMap<String, BTreeSet<String>> {
        let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (from, to) in pairs {
            graph
                .entry((*from).to_owned())
                .or_default()
                .insert((*to).to_owned());
        }
        graph
    }

    #[test]
    fn dense_neighbourhoods_are_separated_from_a_bridge() {
        let nodes: Vec<String> = ["a", "b", "c", "x", "y", "z"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let map = edges(&[
            ("a", "b"),
            ("a", "c"),
            ("b", "c"),
            ("x", "y"),
            ("x", "z"),
            ("y", "z"),
            ("c", "x"),
        ]);
        let groups = partition(&nodes, &map);
        assert!(groups.len() >= 2);
        assert!(groups
            .iter()
            .all(|group| !(group.contains("a") && group.contains("x"))));
        assert!(groups.iter().any(|group| group
            .iter()
            .filter(|name| ["a", "b", "c"].contains(&name.as_str()))
            .count()
            >= 2));
        assert!(groups.iter().any(|group| group
            .iter()
            .filter(|name| ["x", "y", "z"].contains(&name.as_str()))
            .count()
            >= 2));
    }

    #[test]
    fn a_disconnected_group_is_split() {
        let graph = undirected(&edges(&[("a", "b"), ("x", "y")]));
        let group: BTreeSet<String> = ["a", "b", "x", "y"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let groups = refine_connected(group, &graph);
        assert_eq!(groups.len(), 2);
    }

    #[test]
    fn isolated_nodes_keep_their_own_group() {
        let nodes: Vec<String> = ["src/a.rs", "src/b.rs"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let groups = partition(&nodes, &BTreeMap::new());
        assert_eq!(groups.len(), 2);
    }
}
