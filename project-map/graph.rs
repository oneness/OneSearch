//! Build the module graph and its facts from the checkout.

use crate::model::{read_settings, Fact, Map, Module, ROOT};
use anyhow::{Context, Result};
use onesearch::search::{
    chunking,
    config::Config,
    embed,
    index::{codec, persist, session},
    ranking,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Every `.rs` file under `dir`, repository-relative and forward-slashed.
fn rust_files(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in
            fs::read_dir(&current).with_context(|| format!("reading {}", current.display()))?
        {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let relative = path
                    .strip_prefix(ROOT)
                    .with_context(|| format!("{} is outside the checkout", path.display()))?;
                out.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// `src/search/index/mod.rs` -> `search::index`; `src/main.rs` -> `main`.
fn module_id(path: &str) -> String {
    let stripped = path.strip_prefix("src/").unwrap_or(path);
    let mut parts: Vec<&str> = stripped.split('/').collect();
    let leaf = parts.pop().unwrap_or(stripped);
    if leaf != "mod.rs" {
        parts.push(leaf.strip_suffix(".rs").unwrap_or(leaf));
    }
    parts.join("::")
}

/// The module's own one-line purpose: its first non-empty `//!` line.
fn purpose(source: &str) -> String {
    source
        .lines()
        .filter_map(|line| line.strip_prefix("//!"))
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

fn parent_of(module: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = module.split("::").collect();
    parts.pop();
    parts
}

/// Longest-known-prefix resolution of a `crate::` / `super::` use body.
fn resolve(body: &str, module: &str, known: &BTreeSet<String>) -> Vec<String> {
    let (prefix, rest): (Vec<&str>, &str) = if let Some(rest) = body.strip_prefix("super::") {
        (parent_of(module), rest)
    } else if let Some(rest) = body.strip_prefix("crate::") {
        (Vec::new(), rest)
    } else {
        return Vec::new();
    };

    let (stem, names) = match rest.find('{') {
        Some(open) => {
            let close = rest[open..]
                .find('}')
                .map(|at| open + at)
                .unwrap_or(rest.len());
            let stem = rest[..open].trim_end_matches(':');
            let inner = rest.get(open + 1..close).unwrap_or("");
            let names: Vec<&str> = inner
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .collect();
            (stem, if names.is_empty() { vec![""] } else { names })
        }
        None => (rest, vec![""]),
    };

    let mut head: Vec<String> = prefix.iter().map(|part| (*part).to_owned()).collect();
    head.extend(
        stem.split("::")
            .filter(|part| !part.is_empty())
            .map(str::to_owned),
    );

    let mut targets = BTreeSet::new();
    for name in names {
        let mut candidate = head.clone();
        if !name.is_empty() && name != "*" && name != "self" {
            candidate.extend(name.split("::").map(str::to_owned));
        }
        let mut joined = candidate.join("::");
        while !joined.is_empty() && !known.contains(&joined) {
            match joined.rsplit_once("::") {
                Some((head, _)) => joined = head.to_owned(),
                None => break,
            }
        }
        if known.contains(&joined) {
            targets.insert(joined);
        }
    }
    targets.into_iter().collect()
}

/// Every `use` statement in the file, resolved to known module ids.
fn imports(
    source: &str,
    module: &str,
    known: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let lines: Vec<&str> = source.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim();
        let is_use = trimmed.starts_with("use ")
            || trimmed.starts_with("pub use ")
            || trimmed.starts_with("pub(crate) use ");
        if !is_use {
            index += 1;
            continue;
        }
        let mut statement = String::new();
        while index < lines.len() {
            statement.push_str(lines[index].trim());
            let done = lines[index].contains(';');
            index += 1;
            if done {
                break;
            }
        }
        let body = statement
            .split_once("use ")
            .map(|(_, body)| body.trim_end_matches(';').trim())
            .unwrap_or("");
        for target in resolve(body, module, known) {
            if target != module {
                edges.entry(target).or_default().insert(statement.clone());
            }
        }
    }
    edges
}

/// The `mod name;` children this module declares.
fn declares(source: &str, module: &str, known: &BTreeSet<String>) -> Vec<String> {
    let mut children = BTreeSet::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("pub ")
            .or_else(|| trimmed.strip_prefix("pub(crate) "))
            .unwrap_or(trimmed);
        let Some(rest) = rest.strip_prefix("mod ") else {
            continue;
        };
        let Some(name) = rest.strip_suffix(';').map(str::trim) else {
            continue;
        };
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let child = if module == "lib" || module == "main" {
            name.to_owned()
        } else {
            format!("{module}::{name}")
        };
        if known.contains(&child) {
            children.insert(child);
        }
    }
    children.into_iter().collect()
}

/// Environment variables the code reads, as `env::NAME` facts.
fn env_facts(sources: &BTreeMap<String, String>) -> Vec<Fact> {
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for (path, source) in sources {
        for (number, line) in source.lines().enumerate() {
            // A string literal is every other field when a line is split on '"'.
            for literal in line.split('"').skip(1).step_by(2) {
                if literal.starts_with("ONESEARCH_") || literal.starts_with("ONELOOP_") {
                    found
                        .entry(literal.to_owned())
                        .or_insert_with(|| format!("{path}:{}", number + 1));
                }
            }
        }
    }
    found
        .into_iter()
        .map(|(name, source)| Fact {
            id: format!("env::{name}"),
            value: name,
            source,
        })
        .collect()
}

fn line_of(source: &str, needle: &str) -> String {
    source
        .lines()
        .position(|line| line.contains(needle))
        .map(|index| (index + 1).to_string())
        .unwrap_or_else(|| "?".to_owned())
}

/// The named constants a citation may assert, read from the library.
fn constant_facts(sources: &BTreeMap<String, String>) -> Vec<Fact> {
    let config = Config::default();
    let entries: [(&str, String, &str, &str); 12] = [
        (
            "search::chunking::MAX_CHARS",
            chunking::MAX_CHARS.to_string(),
            "src/search/chunking/mod.rs",
            "const MAX_CHARS",
        ),
        (
            "search::index::session::MAX_CHARS",
            session::MAX_CHARS.to_string(),
            "src/search/index/session.rs",
            "const MAX_CHARS",
        ),
        (
            "search::index::codec::EMBEDDING_DIM",
            codec::EMBEDDING_DIM.to_string(),
            "src/search/index/codec.rs",
            "const EMBEDDING_DIM",
        ),
        (
            "search::embed::MODEL_NAME",
            embed::MODEL_NAME.to_owned(),
            "src/search/embed/mod.rs",
            "const MODEL_NAME",
        ),
        (
            "search::embed::MODEL_REVISION",
            embed::MODEL_REVISION.to_owned(),
            "src/search/embed/mod.rs",
            "const MODEL_REVISION",
        ),
        (
            "search::index::codec::MAGIC",
            String::from_utf8_lossy(codec::MAGIC).into_owned(),
            "src/search/index/codec.rs",
            "const MAGIC",
        ),
        (
            "search::index::codec::FORMAT_VERSION",
            codec::FORMAT_VERSION.to_string(),
            "src/search/index/codec.rs",
            "const FORMAT_VERSION",
        ),
        (
            "search::ranking::RRF_K",
            ranking::RRF_K.to_string(),
            "src/search/ranking/mod.rs",
            "const RRF_K",
        ),
        (
            "search::ranking::ALPHA_SYMBOL",
            ranking::ALPHA_SYMBOL.to_string(),
            "src/search/ranking/mod.rs",
            "const ALPHA_SYMBOL",
        ),
        (
            "search::ranking::ALPHA_NATURAL_LANGUAGE",
            ranking::ALPHA_NATURAL_LANGUAGE.to_string(),
            "src/search/ranking/mod.rs",
            "const ALPHA_NATURAL_LANGUAGE",
        ),
        (
            "search::index::bm25::DEFAULT_B",
            config.bm25.b.to_string(),
            "src/search/index/bm25.rs",
            "const DEFAULT_B",
        ),
        (
            "search::index::persist::MAX_FILE_BYTES",
            persist::MAX_FILE_BYTES.to_string(),
            "src/search/index/persist/mod.rs",
            "const MAX_FILE_BYTES",
        ),
    ];
    entries
        .into_iter()
        .map(|(id, value, path, needle)| Fact {
            id: id.to_owned(),
            value,
            source: sources
                .get(path)
                .map(|source| format!("{path}:{}", line_of(source, needle)))
                .unwrap_or_else(|| path.to_owned()),
        })
        .collect()
}

pub(crate) fn map() -> Result<Map> {
    let settings = read_settings()?;
    let mut paths = BTreeSet::new();
    for root in &settings.roots {
        for path in rust_files(&Path::new(ROOT).join(root))? {
            paths.insert(path);
        }
    }
    let known: BTreeSet<String> = paths.iter().map(|path| module_id(path)).collect();

    let mut sources = BTreeMap::new();
    for path in &paths {
        let source = fs::read_to_string(Path::new(ROOT).join(path))
            .with_context(|| format!("reading {path}"))?;
        sources.insert(path.clone(), source);
    }

    let mut modules = Vec::new();
    for path in &paths {
        let source = &sources[path];
        modules.push(Module {
            id: module_id(path),
            path: path.clone(),
            purpose: purpose(source),
            source: source.clone(),
        });
    }
    modules.sort_by(|a, b| a.path.cmp(&b.path));

    let mut edges: BTreeMap<(String, String, &str), BTreeSet<String>> = BTreeMap::new();
    for module in &modules {
        for child in declares(&module.source, &module.id, &known) {
            edges
                .entry((module.id.clone(), child, "declares"))
                .or_default()
                .insert("mod".to_owned());
        }
        for (target, statements) in imports(&module.source, &module.id, &known) {
            edges
                .entry((module.id.clone(), target, "uses"))
                .or_default()
                .extend(statements);
        }
    }
    let edges: Vec<serde_json::Value> = edges
        .into_iter()
        .map(|((from, to, kind), via)| {
            serde_json::json!({"from": from, "to": to, "kind": kind, "via": via.into_iter().collect::<Vec<_>>()})
        })
        .collect();

    let mut facts = constant_facts(&sources);
    facts.extend(env_facts(&sources));
    facts.sort_by(|a, b| a.id.cmp(&b.id));
    facts.dedup_by(|a, b| a.id == b.id);

    Ok(Map {
        modules,
        edges,
        facts,
        settings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_id_maps_file_paths() {
        assert_eq!(module_id("src/search/index/mod.rs"), "search::index");
        assert_eq!(module_id("src/main.rs"), "main");
    }

    #[test]
    fn purpose_is_the_first_non_empty_doc_line() {
        assert_eq!(purpose("//! First.\n//! Second.\n"), "First.");
        assert_eq!(purpose("use std::fs;\n//! Late.\n"), "Late.");
    }

    #[test]
    fn resolve_uses_longest_known_prefix() {
        let known = BTreeSet::from([
            "search".to_owned(),
            "search::index".to_owned(),
            "search::ranking".to_owned(),
        ]);
        assert_eq!(
            resolve("crate::search::index", "main", &known),
            vec!["search::index".to_owned()]
        );
    }
}
