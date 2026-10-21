use super::SearchIndex;
use crate::search::chunking;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The tool's own data directory. It holds session logs (indexed as sessions)
/// and caches, never source, so the code walk skips it: otherwise a tracked
/// session log would be indexed twice — once as code, once as session text —
/// and cache files would surface as code results.
pub(super) const DATA_DIR: &str = ".oneloop";

fn is_data_path(relative: &[u8]) -> bool {
    let prefix = DATA_DIR.as_bytes();
    relative == prefix
        || (relative.starts_with(prefix)
            && matches!(relative.get(prefix.len()), Some(b'/') | Some(b'\\')))
}

pub fn paths(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = tracked_paths(root)?
        .into_iter()
        .filter(|path| path.is_file())
        .filter(|path| path.metadata().is_ok_and(|meta| meta.len() <= 1024 * 1024))
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

pub(super) fn tracked_paths(root: &Path) -> Result<Vec<PathBuf>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--cached", "-z"])
        .output()
        .context(
            "running `git ls-files`; code indexing requires a Git repository and Git executable",
        )?;
    if !output.status.success() {
        anyhow::bail!(
            "git ls-files failed in {}: {}",
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .filter(|path| !is_data_path(path))
        .map(|path| root.join(String::from_utf8_lossy(path).as_ref()))
        .collect())
}

pub fn index(root: &Path, output: &mut SearchIndex) -> Result<()> {
    for path in paths(root)? {
        let content = std::fs::read_to_string(&path)?;
        let relative = path.strip_prefix(root)?.to_string_lossy();
        output.add(chunking::chunk(&content, &relative)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_hidden_tracked_source_despite_repository_ignore_rules() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".emacs.d")).unwrap();
        std::fs::write(root.path().join(".gitignore"), "/.emacs.d/\n").unwrap();
        let target = root.path().join(".emacs.d/oneloop.el");
        std::fs::write(&target, "(define-minor-mode oneloop-comint-mode)\n").unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["add", "-f", ".emacs.d/oneloop.el"])
            .status()
            .unwrap();
        assert!(paths(root.path()).unwrap().contains(&target));
    }

    #[test]
    fn indexes_only_tracked_files() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".hidden")).unwrap();
        let tracked = root.path().join("tracked.rs");
        let untracked = root.path().join(".hidden/untracked.rs");
        std::fs::write(&tracked, "fn tracked() {}\n").unwrap();
        std::fs::write(&untracked, "fn untracked() {}\n").unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["add", "tracked.rs"])
            .status()
            .unwrap();
        std::fs::write(root.path().join(".gitignore"), "ignored.rs\n").unwrap();
        let ignored = root.path().join("ignored.rs");
        std::fs::write(&ignored, "fn ignored() {}\n").unwrap();
        let indexed = paths(root.path()).unwrap();
        assert!(indexed.contains(&tracked));
        assert!(!indexed.contains(&untracked));
        assert!(!indexed.contains(&ignored));
    }

    #[test]
    fn root_can_be_a_git_subdirectory() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path().join("src");
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("lib.rs");
        std::fs::write(&target, "pub fn subdirectory_target() {}\n").unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["add", "src/lib.rs"])
            .status()
            .unwrap();
        assert_eq!(paths(&root).unwrap(), vec![target]);
    }

    #[test]
    fn non_git_root_returns_actionable_error() {
        let root = tempfile::tempdir().unwrap();
        let error = paths(root.path()).unwrap_err().to_string();
        assert!(error.contains("git ls-files failed"));
    }

    /// `.oneloop` belongs to the tool, not to the code being searched, even
    /// when its contents are tracked: indexing it would double-index session
    /// logs and surface caches as source.
    #[test]
    fn skips_the_tools_own_data_directory() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join(".oneloop/cache.txt");
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, "not source").unwrap();
        let log = root.path().join(".oneloop/sessions/day.jsonl");
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "{\"message\":{\"User\":{\"content\":\"hi\"}}}\n").unwrap();
        let source = root.path().join("src.rs");
        std::fs::write(&source, "pub fn kept() {}\n").unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args([
                "add",
                "-f",
                ".oneloop/cache.txt",
                ".oneloop/sessions/day.jsonl",
                "src.rs",
            ])
            .status()
            .unwrap();
        let indexed = paths(root.path()).unwrap();
        assert!(!indexed.contains(&cache));
        assert!(!indexed.contains(&log));
        assert!(indexed.contains(&source));
    }
}
