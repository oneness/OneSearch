//! Workspace metadata as an orientation signal.
//!
//! A monorepo's own manifests name the units a reader should think in:
//! applications, packages and the dependencies between them. This is read
//! from `pnpm-workspace.yaml`, `package.json` and Cargo workspace manifests,
//! without executing any build tool.

use super::source::all_files;
use anyhow::Result;
use std::fs;
use std::path::Path;

pub(crate) struct Member {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) source: String,
}

pub(crate) struct WorkspaceView {
    pub(crate) members: Vec<Member>,
    pub(crate) total_members: usize,
    pub(crate) edges: Vec<(String, String)>,
}

fn glob_matches(glob: &str, directory: &str) -> bool {
    let pattern: Vec<&str> = glob.split('/').collect();
    let path: Vec<&str> = directory.split('/').collect();
    pattern.len() == path.len()
        && pattern
            .iter()
            .zip(path.iter())
            .all(|(part, component)| *part == "*" || part == component)
}

fn workspace_globs(root: &Path) -> Vec<String> {
    let mut globs = Vec::new();
    let Ok(content) = fs::read_to_string(root.join("pnpm-workspace.yaml")) else {
        return globs;
    };
    let mut in_packages = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("packages:") {
            in_packages = true;
            continue;
        }
        if in_packages && trimmed.starts_with("- ") {
            globs.push(trimmed[2..].trim().trim_matches(['\'', '"']).to_owned());
        } else if in_packages && !trimmed.is_empty() && !trimmed.starts_with('#') {
            in_packages = false;
        }
    }
    globs
}

fn cargo_members(root: &Path) -> Vec<String> {
    let Ok(content) = fs::read_to_string(root.join("Cargo.toml")) else {
        return Vec::new();
    };
    let mut in_workspace = false;
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_workspace = trimmed == "[workspace]";
            continue;
        }
        if in_workspace && trimmed.starts_with("members") {
            out.extend(line.split('"').skip(1).step_by(2).map(str::to_owned));
        }
    }
    out
}

fn field(content: &str, key: &str) -> Option<(String, usize)> {
    for (number, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let line = trimmed.trim_start_matches('"');
        let Some(after_key) = line.strip_prefix(key) else {
            continue;
        };
        let after_key = after_key.trim_start().trim_start_matches('"').trim_start();
        let Some(rest) = after_key
            .strip_prefix(':')
            .or_else(|| after_key.strip_prefix('='))
        else {
            continue;
        };
        let value = rest.trim().trim_matches(['"', ',']);
        if !value.is_empty() {
            return Some((value.to_owned(), number + 1));
        }
    }
    None
}

fn dependency_edges(content: &str, names: &[String], from: &str) -> Vec<(String, String)> {
    let mut edges = Vec::new();
    let mut in_dependencies = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.contains("dependencies") && trimmed.contains('{') {
            let inline = trimmed.split_once('{').map_or("", |(_, rest)| rest);
            for name in names {
                if inline.contains(&format!("\"{name}\"")) && name != from {
                    edges.push((from.to_owned(), name.clone()));
                }
            }
            in_dependencies = !trimmed.contains('}');
            continue;
        }
        if in_dependencies && trimmed.starts_with('}') {
            in_dependencies = false;
            continue;
        }
        if !in_dependencies {
            continue;
        }
        for name in names {
            if line.contains(&format!("\"{name}\"")) && name != from {
                edges.push((from.to_owned(), name.clone()));
            }
        }
    }
    edges.sort();
    edges.dedup();
    edges
}

pub(crate) fn view(root: &Path) -> Result<WorkspaceView> {
    let files = all_files(root)?;
    let globs = workspace_globs(root);
    let mut manifests: Vec<String> = files
        .iter()
        .filter(|path| path.ends_with("package.json"))
        .cloned()
        .collect();
    if root.join("package.json").is_file() && !manifests.iter().any(|path| path == "package.json") {
        manifests.push("package.json".to_owned());
    }
    manifests.sort();
    manifests.dedup();

    let mut members = Vec::new();
    let mut contents: Vec<(String, String)> = Vec::new();
    for manifest in manifests {
        let Ok(content) = fs::read_to_string(root.join(&manifest)) else {
            continue;
        };
        let directory = manifest
            .rsplit_once('/')
            .map_or_else(|| ".".to_owned(), |(parent, _)| parent.to_owned());
        if directory != "."
            && !globs.is_empty()
            && !globs.iter().any(|glob| glob_matches(glob, &directory))
        {
            continue;
        }
        let Some((name, name_line)) = field(&content, "name") else {
            continue;
        };
        let description = field(&content, "description").map(|(value, _)| value);
        members.push(Member {
            path: directory.clone(),
            name: name.clone(),
            description,
            source: format!("{manifest}:{name_line}"),
        });
        contents.push((directory, content));
    }
    for member in cargo_members(root) {
        let manifest = format!("{member}/Cargo.toml");
        let Ok(content) = fs::read_to_string(root.join(&manifest)) else {
            continue;
        };
        if let Some((name, line)) = field(&content, "name") {
            members.push(Member {
                path: member.clone(),
                name,
                description: field(&content, "description").map(|(value, _)| value),
                source: format!("{manifest}:{line}"),
            });
            contents.push((member, content));
        }
    }

    members.sort_by(|a, b| {
        let depth = |path: &str| {
            if path == "." {
                0
            } else {
                path.split('/').count()
            }
        };
        depth(&a.path)
            .cmp(&depth(&b.path))
            .then_with(|| a.path.cmp(&b.path))
    });
    members.dedup_by(|a, b| a.path == b.path);
    let total_members = members.len();
    members.truncate(16);
    let names: Vec<String> = members.iter().map(|member| member.name.clone()).collect();
    let mut edges = Vec::new();
    for (directory, content) in &contents {
        if members.iter().any(|member| &member.path == directory) {
            edges.extend(dependency_edges(content, &names, directory));
        }
    }
    edges.sort();
    edges.dedup();
    edges.truncate(12);

    Ok(WorkspaceView {
        members,
        total_members,
        edges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_globs_select_members_and_dependencies() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("pnpm-workspace.yaml"),
            "packages:\n  - apps/*\n  - packages/*\n",
        )
        .unwrap();
        fs::write(dir.path().join("README.md"), "# Root\n").unwrap();
        fs::create_dir_all(dir.path().join("apps/web")).unwrap();
        fs::create_dir_all(dir.path().join("packages/core")).unwrap();
        fs::write(
            dir.path().join("apps/web/package.json"),
            "{\n  \"name\": \"web\",\n  \"description\": \"Web app\",\n  \"dependencies\": { \"core\": \"workspace:*\" }\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("packages/core/package.json"),
            "{\n  \"name\": \"core\"\n}\n",
        )
        .unwrap();
        let view = view(dir.path()).unwrap();
        assert_eq!(view.members.len(), 2);
        assert!(view
            .members
            .iter()
            .any(|member| member.description.as_deref() == Some("Web app")));
        assert!(view
            .edges
            .contains(&("apps/web".to_owned(), "core".to_owned())));
    }

    #[test]
    fn an_unlisted_package_is_not_a_member() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("pnpm-workspace.yaml"),
            "packages:\n  - apps/*\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("tools/x")).unwrap();
        fs::write(
            dir.path().join("tools/x/package.json"),
            "{\n  \"name\": \"x\"\n}\n",
        )
        .unwrap();
        assert!(view(dir.path()).unwrap().members.is_empty());
    }
}
