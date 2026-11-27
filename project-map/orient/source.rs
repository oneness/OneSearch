//! Find source files with a linked grammar, without a config file.
//!
//! A checkout with `src/` uses it. A Cargo workspace without one uses its
//! members. Anything else is walked from the root. Hidden directories and
//! build output directories are never source.

use anyhow::{Context, Result};
use onesearch::search::languages;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Directories that never hold the project's own source.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".oneloop",
    "target",
    "node_modules",
    "dist",
    "build",
    "vendor",
];

/// Workspace members, used when a Cargo workspace has no top-level `src/`.
fn workspace_roots(root: &Path) -> Vec<String> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let mut members = Vec::new();
    let mut in_workspace = false;
    let mut collecting = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_workspace = trimmed == "[workspace]";
            collecting = false;
            continue;
        }
        if !in_workspace {
            continue;
        }
        if collecting {
            members.extend(quoted(trimmed));
            if trimmed.contains(']') {
                collecting = false;
            }
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() == "members" && value.contains('[') {
            members.extend(quoted(value));
            collecting = !value.contains(']');
        }
    }
    members
}

/// String literals on a line, for Cargo's quoted member paths.
fn quoted(line: &str) -> Vec<String> {
    line.split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// Source files with a linked grammar, repository-relative and forward-slashed.
pub(crate) fn source_files(root: &Path) -> Result<Vec<String>> {
    let mut starts = vec![PathBuf::from("src")];
    if !root.join("src").is_dir() {
        starts = workspace_roots(root)
            .into_iter()
            .map(PathBuf::from)
            .collect();
    }
    if starts.is_empty() {
        starts.push(PathBuf::from("."));
    }
    let mut out = BTreeSet::new();
    for start in starts {
        let mut stack = vec![root.join(start)];
        while let Some(dir) = stack.pop() {
            if !dir.is_dir() {
                continue;
            }
            let mut entries = Vec::new();
            for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
                entries.push(entry?.path());
            }
            entries.sort();
            for path in entries {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if path.is_dir() {
                    if !name.starts_with('.') && !SKIP_DIRS.contains(&name) {
                        stack.push(path);
                    }
                } else if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| languages::grammar(ext).is_some())
                {
                    let relative = path.strip_prefix(root).unwrap_or(&path);
                    out.insert(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    Ok(out.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_member_without_top_level_src_is_found() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("crate-a/src")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\n  \"crate-a\",\n]\n",
        )
        .unwrap();
        fs::write(dir.path().join("crate-a/src/main.rs"), "fn main() {}\n").unwrap();
        assert_eq!(
            source_files(dir.path()).unwrap(),
            vec!["crate-a/src/main.rs"]
        );
    }

    #[test]
    fn hidden_and_build_directories_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("src/node_modules")).unwrap();
        fs::write(dir.path().join("src/keep.rs"), "fn main() {}\n").unwrap();
        fs::write(
            dir.path().join("src/node_modules/drop.rs"),
            "fn drop() {}\n",
        )
        .unwrap();
        assert_eq!(source_files(dir.path()).unwrap(), vec!["src/keep.rs"]);
    }
}
