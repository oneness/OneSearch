//! Conventional entry points from manifests and language idioms.
//!
//! A declaration in a manifest is stronger evidence than "a function nobody
//! calls". These roots seed `## Start here` and named flows, alongside runtime
//! surfaces. Nothing here executes code or a build tool.

use super::analyze::{Graph, Symbol};
use super::source::all_files;
use super::workspace::field;
use std::collections::BTreeSet;
use std::fs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Cli,
    Server,
    Client,
    Library,
}

impl Kind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Server => "server",
            Self::Client => "client",
            Self::Library => "library",
        }
    }
}

pub(crate) struct Entrypoint {
    pub(crate) kind: Kind,
    pub(crate) name: String,
    pub(crate) symbol: Option<String>,
    pub(crate) path: String,
    pub(crate) evidence: String,
    pub(crate) confidence: f64,
}

fn line_value(line: &str, key: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let value = rest.trim().trim_matches(['"', '\'']);
    (!value.is_empty()).then(|| value.to_owned())
}

fn quoted_pairs(text: &str) -> Vec<(String, String)> {
    let parts: Vec<&str> = text.split('"').collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at + 3 < parts.len() {
        if !parts[at + 1].is_empty() {
            out.push((parts[at + 1].to_owned(), parts[at + 3].to_owned()));
        }
        at += 4;
    }
    out
}

fn resolve(built: &Graph, path: &str, name: Option<&str>) -> Option<String> {
    built
        .symbols
        .iter()
        .find(|symbol| symbol.path == path && name.is_some_and(|name| symbol.name == name))
        .or_else(|| built.symbols.iter().find(|symbol| symbol.path == path))
        .map(Symbol::key)
}

struct Seed<'a> {
    kind: Kind,
    name: &'a str,
    path: &'a str,
    evidence: &'a str,
    confidence: f64,
    symbol_name: Option<&'a str>,
}

fn add(
    out: &mut Vec<Entrypoint>,
    seen: &mut BTreeSet<(String, Kind)>,
    built: &Graph,
    seed: Seed<'_>,
) {
    if !seen.insert((seed.path.to_owned(), seed.kind)) {
        return;
    }
    out.push(Entrypoint {
        kind: seed.kind,
        name: seed.name.to_owned(),
        symbol: resolve(built, seed.path, seed.symbol_name),
        path: seed.path.to_owned(),
        evidence: seed.evidence.to_owned(),
        confidence: seed.confidence,
    });
}

macro_rules! add {
    ($out:expr, $seen:expr, $built:expr, $kind:expr, $name:expr, $path:expr, $evidence:expr, $confidence:expr, $symbol:expr $(,)?) => {
        add(
            $out,
            $seen,
            $built,
            Seed {
                kind: $kind,
                name: $name,
                path: $path,
                evidence: $evidence,
                confidence: $confidence,
                symbol_name: $symbol,
            },
        )
    };
}

fn cargo_bins(content: &str) -> Vec<(String, String, usize)> {
    let mut out = Vec::new();
    let mut in_bin = false;
    let mut name = None;
    let mut path = None;
    let mut line = 0;
    for (at, text) in content.lines().enumerate() {
        let trimmed = text.trim();
        if trimmed == "[[bin]]" {
            if let (Some(name), Some(path)) = (name.take(), path.take()) {
                out.push((name, path, line));
            }
            in_bin = true;
            line = at + 1;
            continue;
        }
        if trimmed.starts_with('[') && in_bin {
            if let (Some(name), Some(path)) = (name.take(), path.take()) {
                out.push((name, path, line));
            }
            in_bin = false;
            continue;
        }
        if in_bin {
            if let Some(value) = line_value(trimmed, "name") {
                name = Some(value);
            }
            if let Some(value) = line_value(trimmed, "path") {
                path = Some(value);
            }
        }
    }
    if let (Some(name), Some(path)) = (name, path) {
        out.push((name, path, line));
    }
    out
}

fn node_entries(content: &str) -> Vec<(String, String, usize, Kind)> {
    let mut out = Vec::new();
    for (key, kind) in [("main", Kind::Library), ("bin", Kind::Cli)] {
        if let Some((value, line)) = field(content, key) {
            if value.starts_with('{') {
                for (name, target) in quoted_pairs(&value) {
                    out.push((name, target.trim_start_matches("./").to_owned(), line, kind));
                }
            } else {
                out.push((
                    match kind {
                        Kind::Cli => "cli".to_owned(),
                        _ => "main".to_owned(),
                    },
                    value.trim_start_matches("./").to_owned(),
                    line,
                    kind,
                ));
            }
        }
    }
    for script in ["dev", "start", "serve"] {
        if let Some((command, line)) = field(content, script) {
            out.push((script.to_owned(), command, line, Kind::Server));
        }
    }
    out
}

fn python_scripts(
    content: &str,
    files: &BTreeSet<String>,
    prefix: &str,
) -> Vec<(String, String, String, usize)> {
    let mut out = Vec::new();
    let mut in_scripts = false;
    for (at, text) in content.lines().enumerate() {
        let trimmed = text.trim();
        if trimmed == "[project.scripts]" {
            in_scripts = true;
            continue;
        }
        if trimmed.starts_with('[') {
            in_scripts = false;
            continue;
        }
        if !in_scripts {
            continue;
        }
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        let Some((module, function)) = value.split_once(':') else {
            continue;
        };
        let directory = module.replace('.', "/");
        let base = if prefix.is_empty() {
            directory
        } else {
            format!("{prefix}/{directory}")
        };
        let candidates = [format!("{base}.py"), format!("{base}/__main__.py")];
        let Some(path) = candidates.iter().find(|path| files.contains(*path)) else {
            continue;
        };
        out.push((
            name.trim().to_owned(),
            path.clone(),
            function.to_owned(),
            at + 1,
        ));
    }
    out
}

/// Explicit and conventional roots, sorted by confidence then evidence.
pub(crate) fn detect(built: &Graph) -> Vec<Entrypoint> {
    let root = &built.root;
    let files: BTreeSet<String> = all_files(root)
        .unwrap_or_default()
        .into_iter()
        .filter(|path| !path.split('/').any(|part| part.starts_with('.')))
        .filter(|path| !super::rank::is_noise_path(path))
        .collect();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    let manifests: Vec<String> = files
        .iter()
        .filter(|path| {
            path.ends_with("Cargo.toml")
                || path.ends_with("package.json")
                || path.ends_with("pyproject.toml")
        })
        .cloned()
        .collect();
    for manifest in manifests {
        let Ok(content) = fs::read_to_string(root.join(&manifest)) else {
            continue;
        };
        let dir = manifest
            .rsplit_once('/')
            .map_or_else(String::new, |(parent, _)| parent.to_owned());
        let join = |path: &str| {
            if dir.is_empty() {
                path.trim_start_matches("./").to_owned()
            } else {
                format!("{}/{}", dir, path.trim_start_matches("./"))
            }
        };
        if manifest.ends_with("Cargo.toml") {
            for (name, path, line) in cargo_bins(&content) {
                add!(
                    &mut out,
                    &mut seen,
                    built,
                    Kind::Cli,
                    &name,
                    &join(&path),
                    &format!("{manifest}:{line}"),
                    1.0,
                    Some("main"),
                );
            }
            let lib = join("src/lib.rs");
            if files.contains(&lib) {
                add!(
                    &mut out,
                    &mut seen,
                    built,
                    Kind::Library,
                    "lib",
                    &lib,
                    &format!("{lib}:1"),
                    0.9,
                    None,
                );
            }
        } else if manifest.ends_with("package.json") {
            for (name, path, line, kind) in node_entries(&content) {
                add!(
                    &mut out,
                    &mut seen,
                    built,
                    kind,
                    &name,
                    &join(&path),
                    &format!("{manifest}:{line}"),
                    1.0,
                    None,
                );
            }
        } else {
            for (name, path, function, line) in python_scripts(&content, &files, &dir) {
                add!(
                    &mut out,
                    &mut seen,
                    built,
                    Kind::Cli,
                    &name,
                    &path,
                    &format!("{manifest}:{line}"),
                    1.0,
                    Some(&function),
                );
            }
        }
    }

    for path in &files {
        let Ok(content) = fs::read_to_string(root.join(path)) else {
            continue;
        };
        let lowered = path.to_ascii_lowercase();
        let name = path.rsplit('/').next().unwrap_or(path);
        if lowered.ends_with("main.go") || lowered.starts_with("cmd/") {
            if content.contains("func main(") {
                let kind = if lowered.contains("server") {
                    Kind::Server
                } else {
                    Kind::Cli
                };
                add!(
                    &mut out,
                    &mut seen,
                    built,
                    kind,
                    "main",
                    path,
                    &format!("{path}:1"),
                    0.8,
                    Some("main")
                );
            }
        } else if (lowered.ends_with(".py") && content.contains("if __name__ == \"__main__\":"))
            || (lowered.ends_with(".rs")
                && (path == "src/main.rs"
                    || lowered.starts_with("src/bin/")
                    || lowered == "build.rs")
                && content.contains("fn main("))
        {
            add!(
                &mut out,
                &mut seen,
                built,
                Kind::Cli,
                "main",
                path,
                &format!("{path}:1"),
                0.7,
                Some("main")
            );
        } else if lowered.contains("client.")
            && (content.contains("fetch(") || content.contains("axios."))
        {
            add!(
                &mut out,
                &mut seen,
                built,
                Kind::Client,
                "client",
                path,
                &format!("{path}:1"),
                0.7,
                None
            );
        } else if lowered.contains("server.")
            && (content.contains("listen(") || content.contains("CreateBuilder"))
        {
            add!(
                &mut out,
                &mut seen,
                built,
                Kind::Server,
                "server",
                path,
                &format!("{path}:1"),
                0.7,
                None
            );
        } else if name == "Program.cs"
            && (content.contains("Main(") || content.contains("CreateBuilder"))
        {
            add!(
                &mut out,
                &mut seen,
                built,
                Kind::Server,
                "program",
                path,
                &format!("{path}:1"),
                0.7,
                Some("Main")
            );
        } else if (lowered.ends_with(".swift") && content.contains("@main"))
            || (lowered.ends_with(".java") && content.contains("@SpringBootApplication"))
        {
            add!(
                &mut out,
                &mut seen,
                built,
                Kind::Cli,
                "main",
                path,
                &format!("{path}:1"),
                0.7,
                None
            );
        } else if lowered.starts_with("bin/") || lowered == "config.ru" {
            add!(
                &mut out,
                &mut seen,
                built,
                Kind::Cli,
                name,
                path,
                &format!("{path}:1"),
                0.6,
                None
            );
        } else if lowered == "index.php" {
            add!(
                &mut out,
                &mut seen,
                built,
                Kind::Server,
                "index",
                path,
                &format!("{path}:1"),
                0.6,
                None
            );
        }
    }

    let depth = |path: &str| path.split('/').count();
    out.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| depth(&a.path).cmp(&depth(&b.path)))
            .then_with(|| a.evidence.cmp(&b.evidence))
            .then_with(|| a.name.cmp(&b.name))
    });
    out.truncate(8);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orient::analyze::build_graph;
    use std::fs;

    #[test]
    fn manifest_declarations_are_detected() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src/bin")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"demo\"\npath = \"src/main.rs\"\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::create_dir_all(dir.path().join("src/bin")).unwrap();
        fs::write(dir.path().join("src/bin/tool.rs"), "fn main() {}\n").unwrap();
        let built = build_graph(dir.path()).unwrap();
        let found = detect(&built);
        assert!(found
            .iter()
            .any(|entry| entry.name == "demo" && entry.confidence == 1.0));
    }

    #[test]
    fn python_console_script_resolves_to_a_symbol() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("pkg")).unwrap();
        fs::write(
            dir.path().join("pyproject.toml"),
            "[project.scripts]\nlegion = \"pkg.cli:run\"\n",
        )
        .unwrap();
        fs::write(dir.path().join("pkg/cli.py"), "def run():\n    pass\n").unwrap();
        let built = build_graph(dir.path()).unwrap();
        let found = detect(&built);
        let entry = found.iter().find(|entry| entry.name == "legion").unwrap();
        assert_eq!(entry.path, "pkg/cli.py");
        assert_eq!(entry.symbol.as_deref(), Some("pkg/cli.py:1"));
    }

    #[test]
    fn node_bin_and_main_are_detected() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("bin")).unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("package.json"),
            "{\n  \"name\": \"demo\",\n  \"main\": \"src/index.js\",\n  \"bin\": { \"demo\": \"./bin/demo.js\" }\n}\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/index.js"), "function start() {}\n").unwrap();
        fs::write(dir.path().join("bin/demo.js"), "function main() {}\n").unwrap();
        let built = build_graph(dir.path()).unwrap();
        let found = detect(&built);
        eprintln!(
            "node entries: {:?}",
            found
                .iter()
                .map(|entry| (&entry.name, entry.kind, &entry.path))
                .collect::<Vec<_>>()
        );
        assert!(found
            .iter()
            .any(|entry| entry.name == "demo" && entry.kind == Kind::Cli));
        assert!(found
            .iter()
            .any(|entry| entry.path == "src/index.js" && entry.kind == Kind::Library));
    }

    #[test]
    fn benchmark_v3_language_entrypoints() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["src", "bin", "pkg", "cmd/service"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"tool\"\npath = \"src/main.rs\"\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(
            dir.path().join("pyproject.toml"),
            "[project.scripts]\npytool = \"pkg.cli:execute\"\n",
        )
        .unwrap();
        fs::write(dir.path().join("pkg/cli.py"), "def execute():\n    pass\n").unwrap();
        fs::write(
            dir.path().join("package.json"),
            "{\n  \"bin\": { \"node-tool\": \"./bin/cli.js\" }\n}\n",
        )
        .unwrap();
        fs::write(dir.path().join("bin/cli.js"), "function main() {}\n").unwrap();
        fs::write(
            dir.path().join("cmd/service/main.go"),
            "package main\n\nfunc main() {}\n",
        )
        .unwrap();
        let built = build_graph(dir.path()).unwrap();
        let found: BTreeSet<String> = detect(&built)
            .into_iter()
            .filter(|entry| entry.confidence >= 0.8)
            .map(|entry| entry.name)
            .collect();
        let expected: BTreeSet<String> = ["tool", "pytool", "node-tool", "main"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let scores = crate::orient::benchmark::set_scores(&expected, &found);
        eprintln!(
            "benchmark entrypoints: P={:.3} R={:.3} F1={:.3} found={found:?}",
            scores.precision, scores.recall, scores.f1
        );
        assert!(scores.f1 > 0.8);
    }

    #[test]
    fn go_main_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("cmd/tool")).unwrap();
        fs::write(
            dir.path().join("cmd/tool/main.go"),
            "package main\n\nfunc main() {}\n",
        )
        .unwrap();
        let built = build_graph(dir.path()).unwrap();
        let found = detect(&built);
        assert!(found
            .iter()
            .any(|entry| entry.name == "main" && entry.kind == Kind::Cli));
    }
}
