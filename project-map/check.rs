//! Validate the citation markers in a document against a fresh map.

use crate::model::{Fact, Module};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Line number of the first `<!-- k: t -->` at or after `from`, and its parts.
fn citations(text: &str) -> Vec<(usize, String, String)> {
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(start) = text[cursor..].find("<!--") {
        let start = cursor + start;
        let Some(close) = text[start + 4..].find("-->") else {
            break;
        };
        let end = start + 4 + close;
        let inner = text[start + 4..end].trim();
        let line = text[..start].matches('\n').count() + 1;
        if let Some((kind, target)) = inner.split_once(':') {
            out.push((line, kind.trim().to_owned(), target.trim().to_owned()));
        }
        cursor = end + 3;
    }
    out
}

pub(crate) fn check_doc(
    path: &Path,
    modules: &[Module],
    edges: &[serde_json::Value],
    facts: &[Fact],
) -> Result<bool> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let modules_by_id: BTreeSet<&str> = modules.iter().map(|module| module.id.as_str()).collect();
    let facts_by_id: BTreeMap<&str, &str> = facts
        .iter()
        .map(|fact| (fact.id.as_str(), fact.value.as_str()))
        .collect();
    let edge_pairs: BTreeSet<(String, String)> = edges
        .iter()
        .filter_map(|edge| {
            Some((
                edge.get("from")?.as_str()?.to_owned(),
                edge.get("to")?.as_str()?.to_owned(),
            ))
        })
        .collect();

    let mut cited_modules = BTreeSet::new();
    let mut cited_edges = BTreeSet::new();
    let mut cited_facts = BTreeSet::new();
    let mut violations = Vec::new();

    for (line, kind, target) in citations(&text) {
        if kind.starts_with('/') {
            continue;
        }
        match kind.as_str() {
            "module" => {
                if modules_by_id.contains(target.as_str()) {
                    cited_modules.insert(target);
                } else {
                    violations.push(format!(
                        "{}:{line}: module '{target}' is not in the map",
                        path.display()
                    ));
                }
            }
            "edge" => {
                let Some((from, to)) = target.split_once('>') else {
                    violations.push(format!(
                        "{}:{line}: edge '{target}' is not 'from>to'",
                        path.display()
                    ));
                    continue;
                };
                let pair = (from.to_owned(), to.to_owned());
                if edge_pairs.contains(&pair) {
                    cited_edges.insert(pair);
                } else {
                    violations.push(format!(
                        "{}:{line}: edge '{target}' is not in the map",
                        path.display()
                    ));
                }
            }
            "fact" => {
                let (name, expected) = match target.split_once('=') {
                    Some((name, expected)) => (name.trim(), expected.trim()),
                    None => (target.as_str(), ""),
                };
                match facts_by_id.get(name) {
                    Some(actual) if expected.is_empty() || expected == *actual => {
                        cited_facts.insert(name.to_owned());
                    }
                    Some(actual) => violations.push(format!(
                        "{}:{line}: fact '{name}' claims '{expected}', the code says '{actual}'",
                        path.display()
                    )),
                    None => violations.push(format!(
                        "{}:{line}: fact '{name}' is not in the map",
                        path.display()
                    )),
                }
            }
            other => violations.push(format!(
                "{}:{line}: unknown citation '{other}'",
                path.display()
            )),
        }
    }

    println!(
        "checked {} citations in {}",
        cited_modules.len() + cited_edges.len() + cited_facts.len(),
        path.display()
    );
    println!(
        "map: {} modules, {} edges, {} facts; cited: {} modules, {} edges, {} facts",
        modules.len(),
        edges.len(),
        facts.len(),
        cited_modules.len(),
        cited_edges.len(),
        cited_facts.len()
    );

    for fact in facts {
        if cited_facts.contains(&fact.id) {
            continue;
        }
        let name = fact.id.rsplit("::").next().unwrap_or("");
        let needles = [fact.value.as_str(), name];
        if needles
            .iter()
            .any(|needle| needle.len() >= 5 && text.contains(needle))
        {
            println!(
                "  uncited: fact {} appears in the doc without a citation",
                fact.id
            );
        }
    }
    for module in modules {
        if cited_modules.contains(&module.id) {
            continue;
        }
        let stem = Path::new(&module.path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if text.contains(&format!("{stem}.rs")) {
            println!(
                "  uncited: module {} is named in the doc without a citation",
                module.id
            );
        }
    }

    for violation in &violations {
        eprintln!("ERROR {violation}");
    }
    if violations.is_empty() {
        println!("ok: every citation resolves against the code");
        Ok(true)
    } else {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_find_kind_target_and_line() {
        let text = "first\n<!-- fact: search::ranking::RRF_K = 60 -->\n";
        assert_eq!(
            citations(text),
            vec![(
                2,
                "fact".to_owned(),
                "search::ranking::RRF_K = 60".to_owned()
            )]
        );
    }

    #[test]
    fn an_unknown_citation_fails_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        fs::write(&path, "<!-- module: missing -->\n").unwrap();
        assert!(!check_doc(&path, &[], &[], &[]).unwrap());
    }

    #[test]
    fn a_known_citation_passes_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        fs::write(&path, "<!-- module: search -->\n").unwrap();
        let module = Module {
            id: "search".to_owned(),
            path: "src/search/mod.rs".to_owned(),
            purpose: "The module list.".to_owned(),
            source: "//! The module list.\n".to_owned(),
        };
        assert!(check_doc(&path, &[module], &[], &[]).unwrap());
    }
}
