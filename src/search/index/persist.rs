//! Per-file snapshot cache.
//!
//! Every file is summarised by size and modification time. Unchanged files keep
//! their chunks and embeddings; changed or deleted files are re-chunked and
//! re-embedded, and the snapshot is replaced atomically. A snapshot is large
//! (hundreds of megabytes on a big repository), so it is stored with the compact
//! binary format in [`codec`] rather than JSON, and its vector buffer is handed
//! to the in-memory index without copying.
//!
//! Configuration is captured by `CONFIG`, which is hashed into the snapshot
//! header: changing the model, chunk sizes or tokenization invalidates every
//! stored embedding, so the snapshot is discarded and rebuilt.

use super::{code, codec, session, SearchIndex};
use crate::search::config::Config;
use crate::search::{
    chunking, embed,
    types::{Chunk, SourceType},
};
use anyhow::{Context, Result};
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf, time::UNIX_EPOCH};

/// Digest of the chunker, session chunker, and embedder source, computed by
/// `build.rs`. This replaces a hand-maintained version constant: editing any of
/// those files changes the digest, so a snapshot cannot outlive a change to the
/// code that produced it.
const CODE_DIGEST: &str = env!("ONESEARCH_CHUNK_DIGEST");

/// Everything that, if changed, invalidates stored vectors or chunk spans. The
/// digest covers the embedding model name and the session chunk size (both live
/// in hashed source); the code chunk size can additionally be overridden per
/// process, so it is spelled out here too.
fn config_string() -> String {
    format!("code={CODE_DIGEST}|chunk={}", chunking::max_chars())
}

pub struct Stats {
    pub reused: usize,
    pub rebuilt: usize,
    pub deleted: usize,
}

/// Phase timings for cache load/save, printed with `ONESEARCH_TIMING=1`.
struct Timer {
    label: &'static str,
    enabled: bool,
    started: std::time::Instant,
}

impl Timer {
    fn new(label: &'static str, enabled: bool) -> Self {
        Self {
            label,
            enabled,
            started: std::time::Instant::now(),
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if self.enabled {
            eprintln!("[timing] {}: {:.2?}", self.label, self.started.elapsed());
        }
    }
}

fn config_hash() -> u64 {
    let digest = blake3::hash(config_string().as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest.as_bytes()[..8]);
    u64::from_le_bytes(bytes)
}

fn cache_dir() -> PathBuf {
    std::env::var_os("ONELOOP_SEARCH_CACHE_DIR")
        .map(PathBuf::from)
        // An empty value would otherwise resolve to the working directory and
        // scatter cache files across the repo being searched.
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
                })
                .join("onesearch")
        })
}

pub fn cache_path(root: &Path) -> PathBuf {
    let hash = blake3::hash(root.to_string_lossy().as_bytes())
        .to_hex()
        .to_string();
    cache_dir().join(format!("{hash}.osb"))
}

fn fingerprint(path: &Path) -> Result<(u64, u128)> {
    let metadata = fs::metadata(path)?;
    let modified = metadata.modified()?.duration_since(UNIX_EPOCH)?.as_nanos();
    Ok((metadata.len(), modified))
}

fn to_chunk(key: &str, stored: codec::StoredChunk) -> Chunk {
    let source_type = if key.starts_with("session/") || key.starts_with("fixture-session/") {
        SourceType::Session
    } else {
        SourceType::Code
    };
    let file_path = key
        .strip_prefix("session/")
        .or_else(|| key.strip_prefix("fixture-session/"))
        .unwrap_or(key);
    Chunk {
        file_path: file_path.to_owned(),
        source_type,
        content: stored.content,
        start_line: stored.start_line,
        end_line: stored.end_line,
        language: stored.language,
    }
}

pub fn refresh(root: &Path) -> Result<(SearchIndex, Stats)> {
    let config = Config::from_env();
    let root = root.canonicalize()?;
    let fingerprint_hash = config_hash();
    let path = cache_path(&root);

    let previous = {
        let _timer = Timer::new("read cache", config.timing);
        codec::read(&path)
            .ok()
            .filter(|snapshot| snapshot.config_hash == fingerprint_hash && snapshot.root == root)
    };
    let mut old = previous.map(|snapshot| snapshot.files).unwrap_or_default();
    let mut files = BTreeMap::new();
    let mut stats = Stats {
        reused: 0,
        rebuilt: 0,
        deleted: 0,
    };

    for path in code::tracked_paths(&root)? {
        let metadata = match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() && metadata.len() <= 1024 * 1024 => metadata,
            _ => continue,
        };
        let relative = path.strip_prefix(&root)?;
        let key = relative.to_string_lossy().into_owned();
        let (size, mtime_ns) = (
            metadata.len(),
            metadata.modified()?.duration_since(UNIX_EPOCH)?.as_nanos(),
        );
        if let Some(entry) = old.remove(&key) {
            if entry.size == size && entry.mtime_ns == mtime_ns && entry.is_consistent() {
                files.insert(key, entry);
                stats.reused += 1;
                continue;
            }
        }
        let Ok(content) = fs::read_to_string(&path) else {
            stats.deleted += usize::from(old.remove(&key).is_some());
            continue;
        };
        let chunks = chunking::chunk(&content, &key)?;
        let vectors = if chunks.is_empty() {
            Vec::new()
        } else {
            embed::encode(&chunks.iter().map(|c| c.content.clone()).collect::<Vec<_>>())?
                .into_iter()
                .flatten()
                .collect()
        };
        files.insert(
            key,
            codec::FileEntry {
                size,
                mtime_ns,
                chunks: chunks
                    .into_iter()
                    .map(|chunk| codec::StoredChunk {
                        content: chunk.content,
                        start_line: chunk.start_line,
                        end_line: chunk.end_line,
                        language: chunk.language,
                    })
                    .collect(),
                vectors,
            },
        );
        stats.rebuilt += 1;
    }

    let fixture_sessions = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sessions");
    if std::env::var("TEST_SUITE").is_ok_and(|suite| suite == "sessions")
        && fixture_sessions.is_dir()
    {
        for file in session::paths(&fixture_sessions)? {
            let relative = file.strip_prefix(&fixture_sessions)?;
            let display = relative.to_string_lossy().into_owned();
            let key = format!("fixture-session/{display}");
            let (size, mtime_ns) = fingerprint(&file)?;
            if let Some(entry) = old.remove(&key) {
                if entry.size == size && entry.mtime_ns == mtime_ns && entry.is_consistent() {
                    files.insert(key, entry);
                    stats.reused += 1;
                    continue;
                }
            }
            let chunks = session::read_chunks(&file, &display)?;
            let vectors = if chunks.is_empty() {
                Vec::new()
            } else {
                embed::encode(&chunks.iter().map(|c| c.content.clone()).collect::<Vec<_>>())?
                    .into_iter()
                    .flatten()
                    .collect()
            };
            files.insert(
                key,
                codec::FileEntry {
                    size,
                    mtime_ns,
                    chunks: chunks
                        .into_iter()
                        .map(|chunk| codec::StoredChunk {
                            content: chunk.content,
                            start_line: chunk.start_line,
                            end_line: chunk.end_line,
                            language: chunk.language,
                        })
                        .collect(),
                    vectors,
                },
            );
            stats.rebuilt += 1;
        }
    }

    for (file, kind) in session::paths(&root.join(".oneloop/sessions"))?
        .into_iter()
        .map(|path| (path, "session"))
    {
        let relative = file.strip_prefix(root.join(".oneloop/sessions"))?;
        let display_path = relative.to_string_lossy().into_owned();
        let key = format!("session/{display_path}");
        let (size, mtime_ns) = fingerprint(&file)?;
        if let Some(entry) = old.remove(&key) {
            if entry.size == size && entry.mtime_ns == mtime_ns && entry.is_consistent() {
                files.insert(key, entry);
                stats.reused += 1;
                continue;
            }
        }
        let chunks = if kind == "code" {
            chunking::chunk(&fs::read_to_string(&file)?, &key)?
        } else {
            session::read_chunks(&file, &key)?
        };
        let vectors = if chunks.is_empty() {
            Vec::new()
        } else {
            embed::encode(&chunks.iter().map(|c| c.content.clone()).collect::<Vec<_>>())?
                .into_iter()
                .flatten()
                .collect()
        };
        files.insert(
            key,
            codec::FileEntry {
                size,
                mtime_ns,
                chunks: chunks
                    .into_iter()
                    .map(|chunk| codec::StoredChunk {
                        content: chunk.content,
                        start_line: chunk.start_line,
                        end_line: chunk.end_line,
                        language: chunk.language,
                    })
                    .collect(),
                vectors,
            },
        );
        stats.rebuilt += 1;
    }
    stats.deleted = old.len();

    // Write before building so the entries can then be moved into the index.
    if stats.rebuilt > 0 || stats.deleted > 0 || !path.exists() {
        let _timer = Timer::new("write cache", config.timing);
        codec::write(&path, fingerprint_hash, &root, &files)
            .with_context(|| format!("writing {}", path.display()))?;
    }

    let mut index = SearchIndex::with_config(config);
    // Opt-out exists for ablation against the content-only lexical baseline.
    index.set_path_terms(config.path_terms);
    {
        let _timer = Timer::new("build in-memory index", config.timing);
        for (key, entry) in files {
            let chunks = entry
                .chunks
                .into_iter()
                .map(|stored| to_chunk(&key, stored))
                .collect();
            index.add_flat(chunks, entry.vectors)?;
        }
    }

    Ok((index, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn refresh_reuses_updates_and_removes_files() {
        let root = tempdir().unwrap();
        let code = root.path().join("demo.rs");
        std::fs::write(&code, "pub struct UniqueExample;\n").unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["add", "demo.rs"])
            .status()
            .unwrap();
        let session_dir = root.path().join(".oneloop/sessions");
        fs::create_dir_all(&session_dir).unwrap();
        let log = session_dir.join("sample.jsonl");
        fs::write(
            &log,
            "{\"message\":{\"User\":{\"content\":\"first session\"}}}\n",
        )
        .unwrap();
        // Temporary repository root has a unique cache key; remove its snapshot.
        let path = cache_path(&root.path().canonicalize().unwrap());
        let (first, stats) = refresh(root.path()).unwrap();
        assert_eq!((stats.reused, stats.rebuilt, stats.deleted), (0, 2, 0));
        assert!(first
            .chunks
            .iter()
            .any(|chunk| chunk.content.contains("UniqueExample")));
        assert!(path.is_file());
        let (second, stats) = refresh(root.path()).unwrap();
        assert_eq!((stats.reused, stats.rebuilt, stats.deleted), (2, 0, 0));
        assert_eq!(first.chunks, second.chunks);
        fs::write(&code, "pub struct ChangedExample;\n").unwrap();
        fs::remove_file(log).unwrap();
        let (third, stats) = refresh(root.path()).unwrap();
        assert_eq!((stats.reused, stats.rebuilt, stats.deleted), (0, 1, 1));
        assert!(third
            .chunks
            .iter()
            .any(|chunk| chunk.content.contains("ChangedExample")));
        assert!(third
            .chunks
            .iter()
            .all(|chunk| chunk.source_type != SourceType::Session));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn snapshot_from_a_different_configuration_is_discarded() {
        let root = tempdir().unwrap();
        let file = root.path().join("demo.rs");
        fs::write(&file, "pub struct ConfigExample;\n").unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["add", "demo.rs"])
            .status()
            .unwrap();
        let path = cache_path(&root.path().canonicalize().unwrap());
        refresh(root.path()).unwrap();
        let mut written = codec::read(&path).unwrap();
        written.config_hash = config_hash().wrapping_add(1);
        codec::write(&path, written.config_hash, &written.root, &written.files).unwrap();
        let (_, stats) = refresh(root.path()).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        let _ = fs::remove_file(path);
    }
}
