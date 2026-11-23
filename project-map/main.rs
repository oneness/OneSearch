//! Build the project map and validate the citations in the mental model.
//!
//! The driver owns the module graph, the output format and the check. It links
//! the `onesearch` library so every fact it records is the constant the code
//! runs, not a regex over the source. The page itself is authored; this tool
//! never invents a sentence.
//!
//! `./project-map/generate` writes the artifact. `./project-map/generate --check`
//! validates `<!-- module/edge/fact -->` citations against a fresh map without
//! writing anything.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};

use onesearch::search::{
    chunking,
    config::Config,
    embed,
    index::{codec, persist, session},
    ranking,
};

/// The checkout root, fixed at compile time, so the tool runs from anywhere.
const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const CONFIG: &str = "project-map/config.json";

struct Settings {
    roots: Vec<String>,
    entry_points: Vec<String>,
    artifact: String,
    doc: String,
}

struct Module {
    id: String,
    path: String,
    purpose: String,
    source: String,
}

struct Fact {
    id: String,
    value: String,
    source: String,
}

/// One scan's output: modules, their edges, the named facts, and the settings
/// they were read under.
struct Map {
    modules: Vec<Module>,
    edges: Vec<serde_json::Value>,
    facts: Vec<Fact>,
    settings: Settings,
}

/// Arguments, parsed by hand: the tool has four flags and no third-party CLI.
struct Args {
    stdout: bool,
    check: bool,
    doc: Option<String>,
    out: Option<String>,
}

fn parse_args() -> Result<Args> {
    let mut args = Args {
        stdout: false,
        check: false,
        doc: None,
        out: None,
    };
    let mut rest = std::env::args().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--stdout" => args.stdout = true,
            "--check" => args.check = true,
            "--doc" => args.doc = Some(rest.next().context("--doc needs a path")?),
            "--out" => args.out = Some(rest.next().context("--out needs a path")?),
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => bail!("unknown argument '{other}' (try --help)"),
        }
    }
    Ok(args)
}

fn print_help() {
    println!(
        "project-map: build the map, check citations\n\
         \n\
         ./project-map/generate                  write the artifact\n\
         ./project-map/generate --stdout         write the artifact to stdout instead\n\
         ./project-map/generate --check          validate citations in the doc, exit 1 on a bad one\n\
         ./project-map/generate --doc PATH       check a different document\n\
         ./project-map/generate --out PATH       write the artifact somewhere else"
    );
}

fn read_settings() -> Result<Settings> {
    let path = Path::new(ROOT).join(CONFIG);
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    let strings = |key: &str| -> Result<Vec<String>> {
        value
            .get(key)
            .and_then(|v| v.as_array())
            .with_context(|| format!("{CONFIG}: '{key}' must be an array of strings"))?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .with_context(|| format!("{CONFIG}: '{key}' must be an array of strings"))
            })
            .collect()
    };
    let string = |key: &str| -> Result<String> {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .with_context(|| format!("{CONFIG}: '{key}' must be a string"))
    };
    Ok(Settings {
        roots: strings("roots")?,
        entry_points: strings("entry_points")?,
        artifact: string("artifact")?,
        doc: string("doc")?,
    })
}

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

fn map() -> Result<Map> {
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

fn artifact_json(
    modules: &[Module],
    edges: &[serde_json::Value],
    facts: &[Fact],
    settings: &Settings,
) -> String {
    let modules: Vec<serde_json::Value> = modules
        .iter()
        .map(|module| {
            serde_json::json!({
                "id": module.id,
                "path": module.path,
                "purpose": module.purpose,
                "lines": module.source.lines().count(),
            })
        })
        .collect();
    let facts: Vec<serde_json::Value> = facts
        .iter()
        .map(|fact| serde_json::json!({"id": fact.id, "value": fact.value, "source": fact.source}))
        .collect();
    let artifact = serde_json::json!({
        "schema": "project-map/v1",
        "entry_points": settings.entry_points,
        "modules": modules,
        "edges": edges,
        "facts": facts,
    });
    let mut text = serde_json::to_string_pretty(&artifact).unwrap_or_default();
    text.push('\n');
    text
}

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

fn check_doc(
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

fn run() -> Result<i32> {
    let args = parse_args()?;
    let map = map()?;
    let artifact = artifact_json(&map.modules, &map.edges, &map.facts, &map.settings);
    let doc_path = args
        .doc
        .map(|path| Path::new(ROOT).join(path))
        .unwrap_or_else(|| Path::new(ROOT).join(&map.settings.doc));

    if args.check {
        return Ok(
            if check_doc(&doc_path, &map.modules, &map.edges, &map.facts)? {
                0
            } else {
                1
            },
        );
    }
    if args.stdout {
        print!("{artifact}");
        return Ok(0);
    }

    let out = args
        .out
        .map(|path| Path::new(ROOT).join(path))
        .unwrap_or_else(|| Path::new(ROOT).join(&map.settings.artifact));
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    fs::write(&out, &artifact).with_context(|| format!("writing {}", out.display()))?;
    println!("wrote {}", out.strip_prefix(ROOT).unwrap_or(&out).display());
    println!(
        "{} modules, {} edges, {} facts",
        map.modules.len(),
        map.edges.len(),
        map.facts.len()
    );

    Ok(0)
}

fn main() -> Result<()> {
    std::process::exit(run()?);
}
