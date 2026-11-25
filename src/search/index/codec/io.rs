//! The snapshot as a file: where it lands, how it is replaced, and who may read
//! it.
//!
//! Split from the byte format itself because these are different promises. The
//! format is checked by a checksum and a version; the file is checked by nothing,
//! so it gets what protection it can: an atomic replace, and a mode that keeps
//! the rest of the machine out. The snapshot holds indexed source text and
//! session conversation, so a cache every account can read would expose a
//! conversation the log showed to one person.

use super::{decode, encode, EntryKey, FileEntry, LexicalRecord, Snapshot};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;

/// Write a snapshot atomically: a unique temporary file, then a rename.
///
/// The file holds indexed source text and session conversation, so it is made
/// owner-only, and so is the directory it lands in: a cache every account on the
/// machine can read would expose conversations the log showed to one. The modes
/// are best effort — a filesystem that will not take them still gets the file.
pub fn write(
    path: &Path,
    config_hash: u64,
    root: &Path,
    files: &BTreeMap<EntryKey, FileEntry>,
    lexical: Option<&LexicalRecord>,
) -> Result<()> {
    let mut bytes = Vec::with_capacity(1 << 20);
    encode(config_hash, root, files, lexical, &mut bytes);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        owner_only(parent);
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), nonce));
    let result = (|| -> Result<()> {
        let mut file =
            std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        // Best effort, deliberately: a filesystem that will not take the mode
        // must not cost the index its cache. The bytes are the same either way.
        let _ = file.set_permissions(owner_only_mode());
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// The mode a snapshot gets: read and write by the owner alone.
#[cfg(unix)]
fn owner_only_mode() -> std::fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    std::fs::Permissions::from_mode(0o600)
}

#[cfg(not(unix))]
fn owner_only_mode() -> std::fs::Permissions {
    std::fs::Permissions::default()
}

/// Tighten a directory to owner-only, ignoring a platform that cannot.
fn owner_only(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

pub fn read(path: &Path) -> Result<Snapshot> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .read_to_end(&mut bytes)?;
    decode(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::index::codec::{StoredChunk, EMBEDDING_DIM};
    use crate::search::index::entry_key::EntryKey;
    use std::path::PathBuf;

    /// The smallest snapshot worth writing: one file, one chunk, one row. This
    /// module is about the file, so the contents only have to be valid.
    fn sample() -> (u64, PathBuf, BTreeMap<EntryKey, FileEntry>) {
        let mut files = BTreeMap::new();
        files.insert(
            EntryKey::code("src/lib.rs"),
            FileEntry {
                size: 1,
                mtime_ns: 1,
                chunks: vec![StoredChunk {
                    content: "fn main() {}".into(),
                    start_line: 1,
                    end_line: 1,
                    language: Some("rs".into()),
                    is_test: false,
                    declarations: Vec::new(),
                }],
                vectors: vec![0.5; EMBEDDING_DIM],
            },
        );
        (7, PathBuf::from("/tmp/repo"), files)
    }

    /// The snapshot holds indexed source text and session conversation, so it is
    /// the owner's: a cache the rest of the machine can read would expose a
    /// conversation the log showed to one person.
    #[cfg(unix)]
    #[test]
    fn a_written_snapshot_and_its_directory_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache").join("snapshot.osb");
        let (config_hash, root, files) = sample();
        write(&path, config_hash, &root, &files, None).unwrap();

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600, "the snapshot");
        assert_eq!(mode(path.parent().unwrap()), 0o700, "its directory");
    }
}
