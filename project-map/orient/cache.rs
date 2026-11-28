//! Cached per-file structural facts, keyed by content hash.
//!
//! A large checkout pays for a parse once. Later runs read the facts back and
//! only parse files whose bytes changed. The cache lives beside the checkout
//! in `.onesearch/orient`; a version in the path drops old entries when the
//! fact format changes.

use super::analyze::FileFacts;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const VERSION: &str = "v3";
static NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
struct Cached {
    hash: String,
    facts: FileFacts,
}

fn entry_path(root: &Path, relative: &str) -> PathBuf {
    let name = blake3::hash(relative.as_bytes()).to_hex();
    root.join(".onesearch")
        .join("orient")
        .join(VERSION)
        .join(format!("{name}.json"))
}

fn hash(content: &[u8]) -> String {
    blake3::hash(content).to_hex().to_string()
}

/// Make the cache directory once, before the parallel parse starts.
pub(crate) fn prepare(root: &Path) -> Result<()> {
    let namespace = root.join(".onesearch");
    fs::create_dir_all(&namespace).with_context(|| format!("creating {}", namespace.display()))?;
    let ignore = namespace.join(".gitignore");
    if !ignore.exists() {
        fs::write(&ignore, "orient/\n.gitignore\n")
            .with_context(|| format!("writing {}", ignore.display()))?;
    }
    let dir = namespace.join("orient").join(VERSION);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    private(&dir);
    Ok(())
}

/// Facts for this exact content, or `None` when absent, stale or unreadable.
pub(crate) fn load(root: &Path, relative: &str, content: &[u8]) -> Option<FileFacts> {
    let bytes = fs::read(entry_path(root, relative)).ok()?;
    let cached: Cached = serde_json::from_slice(&bytes).ok()?;
    (cached.hash == hash(content)).then_some(cached.facts)
}

/// Replace one entry atomically, so an interrupted run cannot leave half a fact.
pub(crate) fn store(root: &Path, relative: &str, content: &[u8], facts: &FileFacts) -> Result<()> {
    let path = entry_path(root, relative);
    let parent = path
        .parent()
        .with_context(|| format!("no parent for {}", path.display()))?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let bytes = serde_json::to_vec(&Cached {
        hash: hash(content),
        facts: facts.clone(),
    })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{stamp}.{nonce}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        let mut file =
            fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        private_file(&file);
        file.write_all(&bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(unix)]
fn private(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn private(_: &Path) {}

#[cfg(unix)]
fn private_file(file: &fs::File) {
    use std::os::unix::fs::PermissionsExt;
    let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn private_file(_: &fs::File) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> FileFacts {
        FileFacts {
            symbols: vec![],
            calls: vec![("main".to_owned(), "run".to_owned())],
            imports: vec![],
        }
    }

    #[test]
    fn a_changed_file_invalidates_its_cached_facts() {
        let dir = tempfile::tempdir().unwrap();
        store(dir.path(), "src/main.rs", b"fn main() {}", &facts()).unwrap();
        assert_eq!(
            load(dir.path(), "src/main.rs", b"fn main() {}"),
            Some(facts())
        );
        assert_eq!(
            load(dir.path(), "src/main.rs", b"fn main() { run() }"),
            None
        );
    }

    #[test]
    fn a_corrupt_cache_entry_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(entry_path(dir.path(), "src/main.rs").parent().unwrap()).unwrap();
        fs::write(entry_path(dir.path(), "src/main.rs"), b"not json").unwrap();
        assert_eq!(load(dir.path(), "src/main.rs", b"fn main() {}"), None);
    }
}
