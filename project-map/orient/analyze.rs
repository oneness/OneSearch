//! Tree-sitter extraction and the resolved call graph.
//!
//! Source discovery lives in `source`. Everything here is a fact from a parsed
//! file: callable declarations and callees named in their bodies. Name
//! resolution is deliberately simple — same file first, then sorted
//! declarations — because this is the foundation for a data-flow analyzer, not
//! a type-aware one yet.

use super::source::source_files;
use anyhow::{Context, Result};
use onesearch::search::languages;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use tree_sitter::{Node, Parser};

/// Callable declaration node kinds in the grammars this binary links.
const CALLABLE_KINDS: &[&str] = &[
    "function_item",
    "function_signature_item",
    "function_definition",
    "function_declaration",
    "method_definition",
    "method_declaration",
    "generator_function_declaration",
];

pub(crate) type CallGraph = BTreeMap<String, BTreeSet<String>>;
type FileAnalysis = (Vec<Symbol>, Vec<(String, String)>);

#[derive(Clone)]
pub(crate) struct Symbol {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) line: usize,
}

impl Symbol {
    pub(crate) fn key(&self) -> String {
        format!("{}:{}", self.path, self.line)
    }
}

fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_') && characters.all(|c| c.is_alphanumeric() || c == '_')
}

fn is_call(node: &Node) -> bool {
    matches!(node.kind(), "call" | "call_expression") || node.kind().ends_with("_call_expression")
}

/// The last identifier of a callee: `ranking::fusion::fuse` and `self.fuse`
/// both become `fuse`.
fn callee_name(node: &Node, content: &str) -> Option<String> {
    let function = node.child_by_field_name("function").unwrap_or(*node);
    let text = &content[function.byte_range()];
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .rfind(|part| !part.is_empty())
        .filter(|name| is_identifier(name))
        .map(str::to_owned)
}

/// Callables and the callees named inside each one, from one parsed file.
fn analyze_file(root: &Path, path: &str) -> Result<FileAnalysis> {
    let content = fs::read_to_string(root.join(path)).with_context(|| format!("reading {path}"))?;
    let extension = path.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    let Some(language) = languages::grammar(extension) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    let Some(tree) = parser.parse(&content, None) else {
        return Ok((Vec::new(), Vec::new()));
    };

    let mut declarations: Vec<(usize, Node)> = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if CALLABLE_KINDS.contains(&node.kind()) {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = &content[name_node.byte_range()];
                if is_identifier(name) {
                    let line = content[..node.start_byte()]
                        .bytes()
                        .filter(|byte| *byte == b'\n')
                        .count()
                        + 1;
                    declarations.push((line, node));
                }
            }
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }

    let symbols: Vec<Symbol> = declarations
        .iter()
        .map(|(line, node)| {
            let name_node = node.child_by_field_name("name").unwrap_or(*node);
            Symbol {
                name: content[name_node.byte_range()].to_owned(),
                path: path.to_owned(),
                line: *line,
            }
        })
        .collect();

    let mut calls = Vec::new();
    for (line, node) in &declarations {
        let from = symbols
            .iter()
            .find(|symbol| symbol.line == *line)
            .map(|symbol| symbol.name.clone())
            .unwrap_or_default();
        let mut pending = vec![*node];
        let mut callees = BTreeSet::new();
        while let Some(current) = pending.pop() {
            if is_call(&current) {
                if let Some(callee) = callee_name(&current, &content) {
                    callees.insert(callee);
                }
            }
            let mut cursor = current.walk();
            pending.extend(current.children(&mut cursor));
        }
        for callee in callees {
            calls.push((from.clone(), callee));
        }
    }
    Ok((symbols, calls))
}

/// Resolve callee names to declarations: same file first, then the first
/// declaration of that name in sorted path order.
pub(crate) fn build_graph(root: &Path) -> Result<(Vec<Symbol>, CallGraph)> {
    let mut symbols = Vec::new();
    let mut calls: Vec<(String, String, String)> = Vec::new();
    for path in source_files(root)? {
        let (found, found_calls) = analyze_file(root, &path)?;
        for (from, callee) in found_calls {
            calls.push((path.clone(), from, callee));
        }
        symbols.extend(found);
    }
    symbols.sort_by(|a, b| (&a.path, a.line, &a.name).cmp(&(&b.path, b.line, &b.name)));

    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, symbol) in symbols.iter().enumerate() {
        by_name.entry(&symbol.name).or_default().push(index);
    }

    let mut graph: CallGraph = BTreeMap::new();
    for (path, from, callee) in calls {
        let Some(from_index) = symbols
            .iter()
            .enumerate()
            .find(|(_, symbol)| symbol.path == path && symbol.name == from)
            .map(|(index, _)| index)
        else {
            continue;
        };
        let Some(targets) = by_name.get(callee.as_str()) else {
            continue;
        };
        let Some(to_index) = targets
            .iter()
            .find(|index| symbols[**index].path == path)
            .or_else(|| targets.first())
            .copied()
        else {
            continue;
        };
        if from_index != to_index {
            graph
                .entry(symbols[from_index].key())
                .or_default()
                .insert(symbols[to_index].key());
        }
    }
    Ok((symbols, graph))
}

/// Longest call chain from any root to a leaf, with lexicographic tie-breaks.
pub(crate) fn longest_path(graph: &CallGraph) -> Vec<String> {
    fn walk(graph: &CallGraph, at: &str, seen: &mut BTreeSet<String>, depth: usize) -> Vec<String> {
        let mut best = vec![at.to_owned()];
        if depth >= 24 {
            return best;
        }
        let Some(nexts) = graph.get(at) else {
            return best;
        };
        for next in nexts {
            if seen.contains(next) {
                continue;
            }
            seen.insert(next.clone());
            let mut candidate = vec![at.to_owned()];
            candidate.extend(walk(graph, next, seen, depth + 1));
            seen.remove(next);
            if candidate.len() > best.len() || (candidate.len() == best.len() && candidate < best) {
                best = candidate;
            }
        }
        best
    }

    let mut incoming: BTreeMap<&str, usize> = BTreeMap::new();
    for targets in graph.values() {
        for target in targets {
            *incoming.entry(target).or_default() += 1;
        }
    }
    let mut best = Vec::new();
    for source in graph.keys() {
        if incoming.contains_key(source.as_str()) {
            continue;
        }
        let path = walk(graph, source, &mut BTreeSet::new(), 0);
        if path.len() > best.len() || (path.len() == best.len() && path < best) {
            best = path;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_resolved_to_the_same_file_first() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/a.rs"),
            "fn shared() {}\nfn caller() { shared(); }\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/b.rs"), "fn shared() {}\n").unwrap();
        let (symbols, graph) = build_graph(dir.path()).unwrap();
        let caller = symbols
            .iter()
            .find(|symbol| symbol.name == "caller")
            .unwrap();
        let local = symbols
            .iter()
            .find(|symbol| symbol.name == "shared" && symbol.path == "src/a.rs")
            .unwrap();
        assert!(graph[&caller.key()].contains(&local.key()));
    }
}
