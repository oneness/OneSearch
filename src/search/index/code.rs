use super::SearchIndex;
use crate::search::chunking;
use anyhow::Result;
use std::path::Path;

pub fn paths(root: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut paths = tracked_paths(root)?
        .into_iter()
        .filter(|path| path.is_file())
        .filter(|path| path.metadata().is_ok_and(|meta| meta.len() <= 1024 * 1024))
        .filter(|path| std::fs::read_to_string(path).is_ok())
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn tracked_paths(root: &Path) -> Result<Vec<std::path::PathBuf>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--cached", "--full-name", "-z"])
        .output()?;
    if !output.status.success() {
        return Ok(Vec::new());
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| root.join(String::from_utf8_lossy(path).as_ref()))
        .collect())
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
        let indexed = paths(root.path()).unwrap();
        assert!(indexed.contains(&tracked));
        assert!(!indexed.contains(&untracked));
    }

    #[test]
    fn skips_repository_cache() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join(".oneloop/cache.txt");
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, "not source").unwrap();
        assert!(!paths(root.path()).unwrap().contains(&cache));
    }
}

pub fn index(root: &Path, output: &mut SearchIndex) -> Result<()> {
    for path in paths(root)? {
        let content = std::fs::read_to_string(&path)?;
        let relative = path.strip_prefix(root)?.to_string_lossy();
        output.add(chunking::chunk(&content, &format!("code/{relative}"))?)?;
    }
    Ok(())
}
