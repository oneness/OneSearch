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
use std::path::{Path, PathBuf};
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

/// How a callee name was tied to a declaration. Shown in the flow so a reader
/// can tell a same-file call from a unique-name guess.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Resolution {
    SameFile,
    Imported,
    Unique,
}

impl Resolution {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::SameFile => "same file",
            Self::Imported => "import",
            Self::Unique => "unique name",
        }
    }
}

/// The resolved call graph plus the evidence needed to audit it.
pub(crate) struct Graph {
    pub(crate) root: PathBuf,
    pub(crate) symbols: Vec<Symbol>,
    pub(crate) calls: CallGraph,
    pub(crate) provenance: BTreeMap<String, BTreeMap<String, Resolution>>,
    pub(crate) ambiguous: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Symbol {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) line: usize,
    #[serde(default)]
    pub(crate) is_test: bool,
    #[serde(default)]
    pub(crate) is_public: bool,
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
    /// Names this file imports or `use`s, for scoped call resolution.
    #[serde(default)]
    pub(crate) imports: Vec<String>,
}

fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_') && characters.all(|c| c.is_alphanumeric() || c == '_')
}

/// Names a file brings into scope, so call resolution need not guess across
/// files that happen to declare the same identifier.
fn imported_names(content: &str) -> Vec<String> {
    let mut names = BTreeSet::new();
    for line in content.lines() {
        let line = line.trim();
        if !line.starts_with("use ")
            && !line.starts_with("import ")
            && !line.starts_with("from ")
            && !line.contains(" import ")
        {
            continue;
        }
        for token in line.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if is_identifier(token) && !matches!(token, "use" | "import" | "from") {
                names.insert(token.to_owned());
            }
        }
    }
    names.into_iter().collect()
}

fn is_public(node: Node, name: &str, content: &str, extension: &str) -> bool {
    if extension == "go" {
        return name.chars().next().is_some_and(char::is_uppercase);
    }
    if matches!(extension, "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs") {
        let mut current = node;
        while let Some(parent) = current.parent() {
            if parent.kind() == "export_statement" {
                return true;
            }
            current = parent;
        }
    }
    let mut cursor = node.walk();
    let public = node.children(&mut cursor).any(|child| {
        child.kind() == "visibility_modifier" && content[child.byte_range()].contains("pub")
    });
    public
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
            let public = is_public(*node, &name, content, extension);
            Symbol {
                name,
                path: path.to_owned(),
                line: *line,
                is_test,
                is_public: public,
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
    Ok(FileFacts {
        symbols,
        calls,
        imports: imported_names(content),
    })
}

/// Resolve callee names to declarations: same file, then a name this file
/// imports, then a globally unique name. Ambiguous global names are dropped —
/// guessing the first sorted file produces convincing but false chains.
pub(crate) fn build_graph(root: &Path) -> Result<Graph> {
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
    let imports: BTreeMap<&str, BTreeSet<&str>> = files
        .iter()
        .zip(facts.iter())
        .map(|(path, facts)| {
            (
                path.as_str(),
                facts.imports.iter().map(String::as_str).collect(),
            )
        })
        .collect();

    let mut graph: CallGraph = BTreeMap::new();
    let mut provenance: BTreeMap<String, BTreeMap<String, Resolution>> = BTreeMap::new();
    let mut ambiguous = 0;
    for (from_key, callee) in calls {
        let Some(&from_index) = by_key.get(from_key.as_str()) else {
            continue;
        };
        let Some(targets) = by_name.get(callee.as_str()) else {
            continue;
        };
        let path = &symbols[from_index].path;
        let scoped: BTreeSet<usize> = match imports.get(path.as_str()) {
            Some(names) => targets
                .iter()
                .copied()
                .filter(|index| {
                    let target = &symbols[*index];
                    let stem = target
                        .path
                        .rsplit('/')
                        .next()
                        .and_then(|file| file.rsplit_once('.'))
                        .map(|(stem, _)| stem);
                    let parent = target.path.rsplit_once('/').map(|(dir, _)| dir);
                    names.contains(target.name.as_str())
                        && (stem.is_some_and(|stem| names.contains(stem))
                            || parent.is_some_and(|dir| names.contains(dir)))
                })
                .collect(),
            None => BTreeSet::new(),
        };
        let mut scoped = scoped.iter();
        let scoped = match (scoped.next(), scoped.next()) {
            (Some(only), None) => Some(*only),
            _ => None,
        };
        let same_file = targets
            .iter()
            .find(|index| symbols[**index].path == *path)
            .copied();
        let chosen = same_file
            .map(|index| (index, Resolution::SameFile))
            .or_else(|| scoped.map(|index| (index, Resolution::Imported)))
            .or_else(|| (targets.len() == 1).then_some((targets[0], Resolution::Unique)));
        let Some((to_index, resolution)) = chosen else {
            ambiguous += 1;
            continue;
        };
        if from_index != to_index {
            let from = symbols[from_index].key();
            let to = symbols[to_index].key();
            graph.entry(from.clone()).or_default().insert(to.clone());
            provenance.entry(from).or_default().insert(to, resolution);
        }
    }
    Ok(Graph {
        root: root.to_path_buf(),
        symbols,
        calls: graph,
        provenance,
        ambiguous,
    })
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
        let built = build_graph(dir.path()).unwrap();
        let caller = built
            .symbols
            .iter()
            .find(|symbol| symbol.name == "caller")
            .unwrap();
        let local = built
            .symbols
            .iter()
            .find(|symbol| symbol.name == "shared" && symbol.path == "src/a.rs")
            .unwrap();
        assert!(built.calls[&caller.key()].contains(&local.key()));
    }

    #[test]
    fn an_ambiguous_name_is_not_guessed_from_sorted_paths() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/a.rs"), "fn shared() {}\n").unwrap();
        fs::write(dir.path().join("src/b.rs"), "fn shared() {}\n").unwrap();
        fs::write(dir.path().join("src/c.rs"), "fn caller() { shared(); }\n").unwrap();
        let built = build_graph(dir.path()).unwrap();
        let caller = built
            .symbols
            .iter()
            .find(|symbol| symbol.name == "caller")
            .unwrap();
        assert!(!built.calls.contains_key(&caller.key()));
    }

    #[test]
    fn an_imported_path_disambiguates_a_common_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/a.rs"), "fn shared() {}\n").unwrap();
        fs::write(dir.path().join("src/b.rs"), "fn shared() {}\n").unwrap();
        fs::write(
            dir.path().join("src/c.rs"),
            "use crate::b::shared;\nfn caller() { shared(); }\n",
        )
        .unwrap();
        let built = build_graph(dir.path()).unwrap();
        let caller = built
            .symbols
            .iter()
            .find(|symbol| symbol.name == "caller")
            .unwrap();
        let from_b = built
            .symbols
            .iter()
            .find(|symbol| symbol.name == "shared" && symbol.path == "src/b.rs")
            .unwrap();
        assert!(built.calls[&caller.key()].contains(&from_b.key()));
    }
}
