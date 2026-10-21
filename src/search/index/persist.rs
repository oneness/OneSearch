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
//!
//! The [`Corpus`] a snapshot describes — its code root and its session logs —
//! is part of the cache key, so the same checkout measured with different
//! session logs never shares a snapshot.

use super::{code, codec, session, SearchIndex};
use crate::progress::Progress;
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

/// Key prefix for session chunks; everything else is a code path.
const SESSION_PREFIX: &str = "session/";

/// What an index is built from.
///
/// The corpus — not just the code root — is part of the snapshot's identity: the
/// same checkout pointed at different session logs gets a different cache file
/// rather than a snapshot that silently mixes the two.
#[derive(Debug, Clone, Default)]
pub struct Corpus {
    /// Git-tracked files under this directory are indexed as code.
    pub code: Option<PathBuf>,
    /// `.jsonl` session logs directly inside each directory are indexed as
    /// [`SourceType::Session`], keyed by file name. Names must be unique across
    /// the corpus.
    pub sessions: Vec<PathBuf>,
}

impl Corpus {
    /// A checkout: its tracked files plus the logs in its data directory,
    /// `.oneloop/sessions`.
    pub fn checkout(root: impl Into<PathBuf>) -> Self {
        Self::checkout_with(root, None)
    }

    /// A checkout with an explicit session-log directory. `None` uses the
    /// default `<root>/.oneloop/sessions`; a relative override is taken from
    /// `root`, so `--session-dir logs` means `<root>/logs`.
    pub fn checkout_with(root: impl Into<PathBuf>, sessions: Option<PathBuf>) -> Self {
        let root = root.into();
        let sessions = sessions.map_or_else(
            || root.join(code::DATA_DIR).join("sessions"),
            |dir| {
                if dir.is_absolute() {
                    dir
                } else {
                    root.join(dir)
                }
            },
        );
        Self {
            sessions: vec![sessions],
            code: Some(root),
        }
    }

    /// Code only: tracked files under `root`, no session logs.
    pub fn code_only(root: impl Into<PathBuf>) -> Self {
        Self {
            code: Some(root.into()),
            sessions: Vec::new(),
        }
    }

    /// Session logs only, for a corpus that carries no code.
    pub fn sessions_only(dir: impl Into<PathBuf>) -> Self {
        Self {
            code: None,
            sessions: vec![dir.into()],
        }
    }

    /// The same corpus with every path absolute, existing or not.
    fn absolute(&self) -> Self {
        Self {
            code: self.code.as_deref().map(absolute),
            sessions: self.sessions.iter().map(|dir| absolute(dir)).collect(),
        }
    }

    /// Stable description of the corpus, used as the cache key.
    fn identity(&self) -> String {
        let mut sessions: Vec<String> = self
            .sessions
            .iter()
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect();
        sessions.sort();
        format!(
            "code={}|sessions={}",
            self.code
                .as_deref()
                .map(|root| root.to_string_lossy().into_owned())
                .unwrap_or_default(),
            sessions.join(",")
        )
    }
}

fn absolute(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(path)
        }
    })
}

pub fn cache_path(corpus: &Corpus) -> PathBuf {
    let hash = blake3::hash(corpus.identity().as_bytes())
        .to_hex()
        .to_string();
    cache_dir().join(format!("{hash}.osb"))
}

fn fingerprint(path: &Path) -> Result<(u64, u128)> {
    stamp(&fs::metadata(path)?)
}

/// Size and modification time: the two things that decide whether a file's
/// chunks and embeddings can be reused.
fn stamp(metadata: &fs::Metadata) -> Result<(u64, u128)> {
    let modified = metadata.modified()?.duration_since(UNIX_EPOCH)?.as_nanos();
    Ok((metadata.len(), modified))
}

fn to_chunk(key: &str, stored: codec::StoredChunk) -> Chunk {
    let (source_type, file_path) = match key.strip_prefix(SESSION_PREFIX) {
        Some(name) => (SourceType::Session, name),
        None => (SourceType::Code, key),
    };
    Chunk {
        file_path: file_path.to_owned(),
        source_type,
        content: stored.content,
        start_line: stored.start_line,
        end_line: stored.end_line,
        language: stored.language,
    }
}

fn embed_chunks(chunks: &[Chunk]) -> Result<Vec<f32>> {
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    Ok(
        embed::encode(&chunks.iter().map(|c| c.content.clone()).collect::<Vec<_>>())?
            .into_iter()
            .flatten()
            .collect(),
    )
}

fn stored(chunk: Chunk) -> codec::StoredChunk {
    codec::StoredChunk {
        content: chunk.content,
        start_line: chunk.start_line,
        end_line: chunk.end_line,
        language: chunk.language,
    }
}

/// Snapshot entry for a file that has just been read.
fn fresh_entry(size: u64, mtime_ns: u128, chunks: Vec<Chunk>) -> Result<codec::FileEntry> {
    Ok(codec::FileEntry {
        size,
        mtime_ns,
        vectors: embed_chunks(&chunks)?,
        chunks: chunks.into_iter().map(stored).collect(),
    })
}

/// The previous snapshot's entry for `key`, when the file is unchanged.
fn reusable(
    old: &mut BTreeMap<String, codec::FileEntry>,
    key: &str,
    (size, mtime_ns): (u64, u128),
) -> Option<codec::FileEntry> {
    let entry = old.remove(key)?;
    (entry.size == size && entry.mtime_ns == mtime_ns && entry.is_consistent()).then_some(entry)
}

pub fn refresh(corpus: &Corpus) -> Result<(SearchIndex, Stats)> {
    let config = Config::from_env();
    let corpus = corpus.absolute();
    let fingerprint_hash = config_hash();
    let path = cache_path(&corpus);
    // The snapshot records the corpus it describes, so a cache file that is
    // somehow shared between corpora is discarded rather than trusted.
    let root = corpus
        .code
        .clone()
        .or_else(|| corpus.sessions.first().cloned())
        .unwrap_or_default();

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

    if let Some(code_root) = &corpus.code {
        let tracked = code::tracked_paths(code_root)?;
        let mut progress = Progress::new("Indexing", tracked.len(), config.progress);
        for file in tracked {
            // Counts files visited: a reused file is one the bar advances past
            // without re-chunking, which is what makes a warm run visibly short.
            progress.inc(1);
            let Ok(metadata) = fs::metadata(&file) else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > 1024 * 1024 {
                continue;
            }
            let key = file.strip_prefix(code_root)?.to_string_lossy().into_owned();
            let stamp = stamp(&metadata)?;
            if let Some(entry) = reusable(&mut old, &key, stamp) {
                files.insert(key, entry);
                stats.reused += 1;
                continue;
            }
            let Ok(content) = fs::read_to_string(&file) else {
                stats.deleted += usize::from(old.remove(&key).is_some());
                continue;
            };
            let chunks = chunking::chunk(&content, &key)?;
            files.insert(key, fresh_entry(stamp.0, stamp.1, chunks)?);
            stats.rebuilt += 1;
        }
        progress.finish();
    }

    for dir in &corpus.sessions {
        let paths = session::paths(dir)?;
        let mut progress = Progress::new("Sessions", paths.len(), config.progress);
        for file in paths {
            progress.inc(1);
            let Some(name) = file.file_name() else {
                continue;
            };
            let display = name.to_string_lossy().into_owned();
            let key = format!("{SESSION_PREFIX}{display}");
            let stamp = fingerprint(&file)?;
            if let Some(entry) = reusable(&mut old, &key, stamp) {
                files.insert(key, entry);
                stats.reused += 1;
                continue;
            }
            let chunks = session::read_chunks(&file, &display)?;
            files.insert(key, fresh_entry(stamp.0, stamp.1, chunks)?);
            stats.rebuilt += 1;
        }
        progress.finish();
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
        let path = cache_path(&Corpus::checkout(root.path()));
        let (first, stats) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!((stats.reused, stats.rebuilt, stats.deleted), (0, 2, 0));
        assert!(first
            .chunks
            .iter()
            .any(|chunk| chunk.content.contains("UniqueExample")));
        assert!(path.is_file());
        let (second, stats) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!((stats.reused, stats.rebuilt, stats.deleted), (2, 0, 0));
        assert_eq!(first.chunks, second.chunks);
        fs::write(&code, "pub struct ChangedExample;\n").unwrap();
        fs::remove_file(log).unwrap();
        let (third, stats) = refresh(&Corpus::checkout(root.path())).unwrap();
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
    fn session_dir_override_resolves_against_the_repo() {
        let repo = Path::new("/repo");
        let default = repo.join(".oneloop/sessions");
        assert_eq!(Corpus::checkout(repo).sessions, vec![default.clone()]);
        assert_eq!(Corpus::checkout_with(repo, None).sessions, vec![default]);
        assert_eq!(
            Corpus::checkout_with(repo, Some(PathBuf::from("logs"))).sessions,
            vec![repo.join("logs")]
        );
        assert_eq!(
            Corpus::checkout_with(repo, Some(PathBuf::from("/elsewhere/logs"))).sessions,
            vec![PathBuf::from("/elsewhere/logs")]
        );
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
        let path = cache_path(&Corpus::checkout(root.path()));
        refresh(&Corpus::checkout(root.path())).unwrap();
        let mut written = codec::read(&path).unwrap();
        written.config_hash = config_hash().wrapping_add(1);
        codec::write(&path, written.config_hash, &written.root, &written.files).unwrap();
        let (_, stats) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        let _ = fs::remove_file(path);
    }

    /// The same checkout must not share a snapshot with a corpus that adds
    /// session logs, and a session-only corpus must not need a Git checkout.
    #[test]
    fn snapshot_is_scoped_to_the_corpus() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("demo.rs"), "pub struct CorpusExample;\n").unwrap();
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
        let sessions = root.path().join("logs");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("day.jsonl"),
            "{\"message\":{\"User\":{\"content\":\"corpus scoped\"}}}\n",
        )
        .unwrap();

        let code_only = Corpus {
            code: Some(root.path().to_path_buf()),
            sessions: Vec::new(),
        };
        let with_sessions = Corpus {
            code: Some(root.path().to_path_buf()),
            sessions: vec![sessions.clone()],
        };
        assert_ne!(cache_path(&code_only), cache_path(&with_sessions));

        let (_, stats) = refresh(&code_only).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        // Not read back from the code-only snapshot above.
        let (index, stats) = refresh(&with_sessions).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 2));
        assert_eq!(
            index
                .chunks
                .iter()
                .filter(|chunk| chunk.source_type == SourceType::Session)
                .count(),
            1
        );

        // Session-only corpora carry no code, so no Git checkout is required.
        let (index, stats) = refresh(&Corpus::sessions_only(&sessions)).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        assert_eq!(index.chunks.len(), 1);
        assert_eq!(index.chunks[0].file_path, "day.jsonl");
        assert_eq!(index.chunks[0].source_type, SourceType::Session);

        for corpus in [
            &code_only,
            &with_sessions,
            &Corpus::sessions_only(&sessions),
        ] {
            let _ = fs::remove_file(cache_path(corpus));
        }
    }
}
