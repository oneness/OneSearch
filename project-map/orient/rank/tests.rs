use super::*;
use crate::orient::analyze::{CallGraph, Graph};
use std::collections::{BTreeMap, BTreeSet};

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
        root: std::env::temp_dir().join("onesearch-orient-no-manifest"),
        symbols,
        calls,
        provenance: BTreeMap::new(),
        ambiguous: 0,
    }
}

#[test]
fn a_benchmark_scores_a_known_partition() {
    let symbols = vec![
        symbol("a", "src/a.rs", 1),
        symbol("b", "src/b.rs", 1),
        symbol("c", "src/c.rs", 1),
        symbol("x", "src/x.rs", 1),
        symbol("y", "src/y.rs", 1),
        symbol("z", "src/z.rs", 1),
    ];
    let edges = [
        ("src/a.rs:1", "src/b.rs:1"),
        ("src/a.rs:1", "src/c.rs:1"),
        ("src/b.rs:1", "src/c.rs:1"),
        ("src/x.rs:1", "src/y.rs:1"),
        ("src/x.rs:1", "src/z.rs:1"),
        ("src/y.rs:1", "src/z.rs:1"),
        ("src/c.rs:1", "src/x.rs:1"),
    ];
    let expected = vec![
        BTreeSet::from([
            "src/a.rs".to_owned(),
            "src/b.rs".to_owned(),
            "src/c.rs".to_owned(),
        ]),
        BTreeSet::from([
            "src/x.rs".to_owned(),
            "src/y.rs".to_owned(),
            "src/z.rs".to_owned(),
        ]),
    ];
    let graph = built(symbols, &edges);
    let view = overview(&graph);
    let found: Vec<BTreeSet<String>> = view
        .components
        .iter()
        .filter(|component| component.files.len() > 1)
        .map(|component| component.files.iter().cloned().collect())
        .collect();
    let nodes: Vec<String> = graph
        .symbols
        .iter()
        .map(|symbol| symbol.path.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let files = super::super::benchmark::file_edges(&graph.calls);
    let baseline = super::super::benchmark::connected_components(&nodes, &files);
    let current = super::super::benchmark::partition_scores(&expected, &found);
    let old = super::super::benchmark::partition_scores(&expected, &baseline);
    eprintln!(
        "benchmark communities: connected P={:.3} R={:.3} F1={:.3} | current P={:.3} R={:.3} F1={:.3}",
        old.precision, old.recall, old.f1,
        current.precision, current.recall, current.f1
    );
    assert!(current.f1 > 0.4);
}

#[test]
fn a_benchmark_scores_a_monorepo_partition() {
    let dirs = ["apps/care", "apps/core", "apps-agents/cli"];
    let mut symbols = Vec::new();
    let mut owned_edges: Vec<(String, String)> = Vec::new();
    for dir in dirs {
        let keys: Vec<String> = (0..3).map(|at| format!("{dir}/file{at}.rs:1")).collect();
        for key in &keys {
            symbols.push(symbol("f", key.rsplit_once(':').unwrap().0, 1));
        }
        for at in 0..keys.len() {
            for other in at + 1..keys.len() {
                owned_edges.push((keys[at].clone(), keys[other].clone()));
            }
        }
    }
    owned_edges.push((
        "apps/care/file0.rs:1".to_owned(),
        "apps/core/file0.rs:1".to_owned(),
    ));
    owned_edges.push((
        "apps/core/file1.rs:1".to_owned(),
        "apps-agents/cli/file0.rs:1".to_owned(),
    ));
    owned_edges.push((
        "apps-agents/cli/file1.rs:1".to_owned(),
        "apps/care/file1.rs:1".to_owned(),
    ));
    let edges: Vec<(&str, &str)> = owned_edges
        .iter()
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();
    let expected: Vec<BTreeSet<String>> = dirs
        .iter()
        .map(|dir| (0..3).map(|at| format!("{dir}/file{at}.rs")).collect())
        .collect();
    let graph = built(symbols, &edges);
    let nodes: Vec<String> = graph
        .symbols
        .iter()
        .map(|item| item.path.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let files = super::super::benchmark::file_edges(&graph.calls);
    let baseline = super::super::benchmark::connected_components(&nodes, &files);
    let coarse = super::super::communities::partition_with_resolution(&nodes, &files, 1.0);
    let current = super::super::communities::partition(&nodes, &files);
    let baseline = super::super::benchmark::partition_scores(&expected, &baseline);
    let coarse = super::super::benchmark::partition_scores(&expected, &coarse);
    let current = super::super::benchmark::partition_scores(&expected, &current);
    eprintln!(
        "benchmark monorepo: connected F1={:.3} | gamma=1.0 F1={:.3} | current gamma F1={:.3}",
        baseline.f1, coarse.f1, current.f1
    );
    assert!(current.f1 >= coarse.f1);
}

#[test]
fn benchmark_v2_layer_scores() {
    let symbols = vec![
        symbol("main", "src/main.rs", 1),
        symbol("run", "src/engine/api.rs", 1),
        symbol("query", "src/state/db.rs", 1),
        symbol("helper", "src/engine/util.rs", 1),
    ];
    let view = overview(&built(
        symbols,
        &[
            ("src/main.rs:1", "src/engine/api.rs:1"),
            ("src/engine/api.rs:1", "src/state/db.rs:1"),
            ("src/engine/api.rs:1", "src/engine/util.rs:1"),
            ("src/state/db.rs:1", "src/main.rs:1"),
        ],
    ));
    let expected = std::collections::BTreeSet::from([
        "src/main.rs:SURFACE".to_owned(),
        "src/engine/api.rs:ENGINE".to_owned(),
        "src/state/db.rs:STATE".to_owned(),
        "src/engine/util.rs:ENGINE".to_owned(),
    ]);
    let found: std::collections::BTreeSet<String> = view
        .layers
        .assignments
        .iter()
        .map(|(path, layer)| format!("{path}:{}", layer.label()))
        .collect();
    eprintln!("benchmark layers found={found:?}");
    let scores = super::super::benchmark::set_scores(&expected, &found);
    let expected_up =
        std::collections::BTreeSet::from(["src/state/db.rs → src/main.rs".to_owned()]);
    let found_up: std::collections::BTreeSet<String> = view
        .layers
        .upward
        .iter()
        .map(|(from, to)| format!("{from} → {to}"))
        .collect();
    let up_scores = super::super::benchmark::set_scores(&expected_up, &found_up);
    eprintln!(
        "benchmark layers: assignment P={:.3} R={:.3} F1={:.3} | upward P={:.3} R={:.3} F1={:.3}",
        scores.precision,
        scores.recall,
        scores.f1,
        up_scores.precision,
        up_scores.recall,
        up_scores.f1
    );
    assert!(scores.f1 > 0.3);
}

#[test]
fn benchmark_v2_ground_truth_partition() {
    let dirs = [
        "src/search/index",
        "src/search/ranking",
        "project-map/orient",
    ];
    let mut symbols = Vec::new();
    let mut owned_edges: Vec<(String, String)> = Vec::new();
    for dir in dirs {
        let keys: Vec<String> = (0..3).map(|at| format!("{dir}/file{at}.rs:1")).collect();
        for key in &keys {
            symbols.push(symbol("f", key.rsplit_once(':').unwrap().0, 1));
        }
        for at in 0..keys.len() {
            for other in at + 1..keys.len() {
                owned_edges.push((keys[at].clone(), keys[other].clone()));
            }
        }
    }
    owned_edges.push((
        "src/search/index/file0.rs:1".to_owned(),
        "src/search/ranking/file0.rs:1".to_owned(),
    ));
    owned_edges.push((
        "src/search/ranking/file1.rs:1".to_owned(),
        "project-map/orient/file0.rs:1".to_owned(),
    ));
    let edges: Vec<(&str, &str)> = owned_edges
        .iter()
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();
    let expected: Vec<BTreeSet<String>> = dirs
        .iter()
        .map(|dir| (0..3).map(|at| format!("{dir}/file{at}.rs")).collect())
        .collect();
    let graph = built(symbols, &edges);
    let nodes: Vec<String> = graph
        .symbols
        .iter()
        .map(|item| item.path.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let files = super::super::benchmark::file_edges(&graph.calls);
    let baseline = super::super::benchmark::connected_components(&nodes, &files);
    let current = super::super::communities::partition(&nodes, &files);
    let old = super::super::benchmark::partition_scores(&expected, &baseline);
    let now = super::super::benchmark::partition_scores(&expected, &current);
    eprintln!(
        "benchmark ground truth: connected F1={:.3} | current F1={:.3}",
        old.f1, now.f1
    );
    assert!(now.f1 >= old.f1);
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
