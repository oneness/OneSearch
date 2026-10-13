use super::SearchIndex;
use crate::search::chunking;
use anyhow::Result;
use ignore::WalkBuilder;
use std::path::Path;

pub fn paths(root: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut paths = Vec::new();
    // Do not index a repository's own cache, even when hidden files are enabled.
    let cache_dir = std::env::var_os("ONELOOP_SEARCH_CACHE_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.starts_with(root));
    for entry in WalkBuilder::new(root).hidden(true).build() {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file()
            || path.starts_with(root.join(".oneloop"))
            || cache_dir.as_ref().is_some_and(|dir| path.starts_with(dir))
        {
            continue;
        }
        let meta = path.metadata()?;
        if meta.len() > 1024 * 1024 {
            continue;
        }
        if std::fs::read_to_string(path).is_ok() {
            paths.push(path.to_path_buf());
        }
    }
    paths.sort();
    Ok(paths)
}

pub fn index(root: &Path, output: &mut SearchIndex) -> Result<()> {
    for path in paths(root)? {
        let content = std::fs::read_to_string(&path)?;
        let relative = path.strip_prefix(root)?.to_string_lossy();
        output.add(chunking::chunk(&content, &format!("code/{relative}"))?)?;
    }
    Ok(())
}
