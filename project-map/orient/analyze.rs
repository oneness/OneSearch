//! Tree-sitter extraction and the resolved call graph.
//!
//! Source discovery lives in `source`; per-file facts are cached by content
//! hash in `cache`. Resolution is deliberately simple — same file first, then
//! the first declaration of that name in sorted path order — because this is a
//! map for orientation, not a type-aware analyzer.

use super::cache;
use super::source::source_files;
use anyhow::{Context, Result};
use onesearch::search::languages;
use serde::{Deserialize, Serialize};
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Symbol {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) line: usize,
    #[serde(default)]
    pub(crate) is_test: bool,
}

impl Symbol {
    pub(crate) fn key(&self) -> String {
        format!("{}:{}", self.path, self.line)
    }
}

/// What one parsed file contributes, stored as-is in the cache.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct FileFacts {
    pub(crate) symbols: Vec<Symbol>,
    /// `(caller key, callee name)` pairs; resolution happens across all files.
    pub(crate) calls: Vec<(String, String)>,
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

/// Test modules and test attributes are not part of the flow a reader starts from.
fn is_test_node(node: Node, content: &str) -> bool {
    let marked = |child: Node| {
        child.kind() == "attribute_item" && {
            let text = &content[child.byte_range()];
            text.contains("#[test") || text.contains("#[cfg(test)]")
        }
    };
    let mut own = node.walk();
    if node.children(&mut own).any(marked) {
        return true;
    }
    let mut current = node;
    loop {
        let mut previous = current.prev_sibling();
        while let Some(sibling) = previous {
            if sibling.kind() != "attribute_item" {
                break;
            }
            if marked(sibling) {
                return true;
            }
            previous = sibling.prev_sibling();
        }
        let Some(parent) = current.parent() else {
            return false;
        };
        current = parent;
    }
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
fn analyze_file(path: &str, content: &str, parser: &mut Parser) -> Result<FileFacts> {
    let extension = path.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    let Some(language) = languages::grammar(extension) else {
        return Ok(FileFacts::default());
    };
    parser.set_language(&language)?;
    let Some(tree) = parser.parse(content, None) else {
        return Ok(FileFacts::default());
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
            let name = content[name_node.byte_range()].to_owned();
            let is_test = is_test_node(*node, content)
                || name.starts_with("test_")
                || name.ends_with("_test");
            Symbol {
                name,
                path: path.to_owned(),
                line: *line,
                is_test,
            }
        })
        .collect();
    let keys: BTreeMap<usize, String> = symbols
        .iter()
        .map(|symbol| (symbol.line, symbol.key()))
        .collect();

    let mut calls = Vec::new();
    for (line, node) in &declarations {
        let Some(from) = keys.get(line) else {
            continue;
        };
        let mut pending = vec![*node];
        let mut callees = BTreeSet::new();
        while let Some(current) = pending.pop() {
            if is_call(&current) {
                if let Some(callee) = callee_name(&current, content) {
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
    Ok(FileFacts { symbols, calls })
}

/// Resolve callee names to declarations: same file first, then sorted order.
pub(crate) fn build_graph(root: &Path) -> Result<(Vec<Symbol>, CallGraph)> {
    let files = source_files(root)?;
    cache::prepare(root)?;
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(files.len().max(1))
        .min(16);
    let chunk_size = files.len().div_ceil(workers).max(1);

    let facts = std::thread::scope(|scope| -> Result<Vec<FileFacts>> {
        let workers: Vec<_> = files
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || -> Result<Vec<FileFacts>> {
                    let mut parser = Parser::new();
                    let mut found = Vec::with_capacity(chunk.len());
                    for path in chunk {
                        let bytes =
                            fs::read(root.join(path)).with_context(|| format!("reading {path}"))?;
                        // Fixtures and generated files may not be UTF-8; a
                        // tree-sitter parse of lossy bytes would shift lines.
                        let Ok(content) = std::str::from_utf8(&bytes) else {
                            continue;
                        };
                        let facts =
                            if let Some(cached) = cache::load(root, path, content.as_bytes()) {
                                cached
                            } else {
                                let parsed = analyze_file(path, content, &mut parser)?;
                                // A read-only checkout still gets its map.
                                let _ = cache::store(root, path, content.as_bytes(), &parsed);
                                parsed
                            };
                        found.push(facts);
                    }
                    Ok(found)
                })
            })
            .collect();
        let mut all = Vec::with_capacity(files.len());
        for worker in workers {
            let part = worker
                .join()
                .map_err(|_| anyhow::anyhow!("orient worker panicked"))??;
            all.extend(part);
        }
        Ok(all)
    })?;

    let mut symbols: Vec<Symbol> = facts
        .iter()
        .flat_map(|facts| facts.symbols.iter().cloned())
        .collect();
    let calls: Vec<(String, String)> = facts
        .iter()
        .flat_map(|facts| facts.calls.iter().cloned())
        .collect();
    symbols.sort_by(|a, b| (&a.path, a.line, &a.name).cmp(&(&b.path, b.line, &b.name)));

    let by_key: BTreeMap<String, usize> = symbols
        .iter()
        .enumerate()
        .map(|(index, symbol)| (symbol.key(), index))
        .collect();
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, symbol) in symbols.iter().enumerate() {
        by_name.entry(&symbol.name).or_default().push(index);
    }

    let mut graph: CallGraph = BTreeMap::new();
    for (from_key, callee) in calls {
        let Some(&from_index) = by_key.get(from_key.as_str()) else {
            continue;
        };
        let Some(targets) = by_name.get(callee.as_str()) else {
            continue;
        };
        let path = &symbols[from_index].path;
        let Some(&to_index) = targets
            .iter()
            .find(|index| symbols[**index].path == *path)
            .or_else(|| targets.first())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_attribute_marks_its_declaration() {
        let mut parser = Parser::new();
        let facts = analyze_file(
            "src/main.rs",
            "#[test]\nfn check() {}\nfn helper() {}\n",
            &mut parser,
        )
        .unwrap();
        assert!(
            facts
                .symbols
                .iter()
                .find(|s| s.name == "check")
                .unwrap()
                .is_test
        );
        assert!(
            !facts
                .symbols
                .iter()
                .find(|s| s.name == "helper")
                .unwrap()
                .is_test
        );
    }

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
