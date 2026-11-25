//! Where a snapshot lives, what it must agree with, and how it is removed.
//!
//! Two layers of identity, for two different reasons. The **filename** is
//! `blake3(corpus identity)`, because a checkout measured with different session
//! logs is a different corpus and must not share a file. The **header** holds a
//! configuration hash, because a changed model, chunk size or tokenizer makes
//! every stored chunk or vector wrong while the corpus has not moved at all.

use super::{lexical_policy, Corpus};
use crate::search::config::Config;
use crate::search::embed;
use crate::search::index::bm25::Bm25Index;
use crate::search::index::codec;
use crate::search::index::entry_key::EntryKey;
use crate::timing::Timer;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Digest of the chunker, session chunker, tokenizer and embedder source,
/// computed by `build.rs`. This replaces a hand-maintained version constant:
/// editing any of those files changes the digest, so a snapshot cannot outlive a
/// change to the code that produced it.
const CODE_DIGEST: &str = env!("ONESEARCH_CHUNK_DIGEST");

/// Everything that, if changed, invalidates stored vectors or chunk spans. The
/// digest covers the embedding model name and the session chunk size (both live
/// in hashed source); the code chunk size can additionally be overridden per
/// process, so it is spelled out here too.
fn config_string(config: &Config) -> String {
    // The model path is included because a local checkout can be swapped in
    // place; the repository name alone would not notice.
    let local = config
        .model_path
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(
        "code={CODE_DIGEST}|model={}|path={local}|chunk={}",
        embed::identity(),
        config.chunk_chars
    )
}

pub(super) fn config_hash(config: &Config) -> u64 {
    let digest = blake3::hash(config_string(config).as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest.as_bytes()[..8]);
    u64::from_le_bytes(bytes)
}

pub(super) fn cache_dir() -> PathBuf {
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

pub fn cache_path(corpus: &Corpus) -> PathBuf {
    cache_path_in(&cache_dir(), corpus)
}

/// The snapshot path for `corpus` inside `dir`. Split from [`cache_path`] so a
/// test can point at its own directory instead of the user's cache.
pub(super) fn cache_path_in(dir: &Path, corpus: &Corpus) -> PathBuf {
    let hash = blake3::hash(corpus.identity().as_bytes())
        .to_hex()
        .to_string();
    dir.join(format!("{hash}.osb"))
}

/// Delete cached snapshots and report what went: this corpus's snapshot and,
/// for a checkout with session logs, the code-only snapshot a `--filter code`
/// query would otherwise keep using; or — with `all` — every snapshot in the
/// cache directory. `dry_run` reports the same list without removing anything.
///
/// Returns `(path, bytes)` pairs. The bytes are what the snapshot occupies on
/// disk, so a caller can say how much was freed rather than only how many files
/// disappeared.
pub fn clear(corpus: &Corpus, all: bool, dry_run: bool) -> Result<Vec<(PathBuf, u64)>> {
    clear_in(&cache_dir(), corpus, all, dry_run)
}

pub(super) fn clear_in(
    dir: &Path,
    corpus: &Corpus,
    all: bool,
    dry_run: bool,
) -> Result<Vec<(PathBuf, u64)>> {
    let targets = if all {
        snapshots_in(dir)?
    } else {
        let mut targets = vec![cache_path_in(dir, &corpus.absolute())];
        // A queried filter that cannot return sessions is answered from the
        // code-only corpus, which has its own snapshot. Clearing only the
        // full-corpus file would leave the index the next code query reads.
        if !corpus.sessions.is_empty() {
            if let Some(code) = &corpus.code {
                let code_only = Corpus::code_only(code.to_path_buf()).absolute();
                targets.push(cache_path_in(dir, &code_only));
            }
        }
        targets
    };
    let mut cleared = Vec::with_capacity(targets.len());
    for path in targets {
        // A missing snapshot is not an error: clearing an index that was never
        // built is a no-op, not a failure.
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if !dry_run {
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        cleared.push((path, metadata.len()));
    }
    Ok(cleared)
}

/// Every snapshot in `dir`, sorted so a listing is stable between runs.
///
/// Partial writes are included. A writer that dies between creating its
/// temporary file and renaming it leaves a snapshot-sized file that nothing else
/// will ever remove, so `clear --all` is the only thing that can.
pub(super) fn snapshots_in(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            path.extension().is_some_and(|extension| extension == "osb") || name.ends_with(".tmp")
        })
        .collect();
    paths.sort();
    Ok(paths)
}

/// Where a snapshot lives and what it must agree with: the header hash, the
/// corpus root it describes, and the lexical policy its postings were built
/// under. Grouped because they are written and compared as one, and a mistake in
/// any of them means reading a snapshot under the wrong rules.
pub(super) struct SnapshotId {
    path: PathBuf,
    config_hash: u64,
    root: PathBuf,
    policy: String,
}

impl SnapshotId {
    pub(super) fn for_corpus(corpus: &Corpus, config: &Config, cache: &Path) -> Self {
        Self {
            path: cache_path_in(cache, corpus),
            config_hash: config_hash(config),
            // The snapshot records the corpus it describes, so a cache file that
            // is somehow shared between corpora is discarded rather than trusted.
            root: corpus
                .code
                .clone()
                .or_else(|| corpus.sessions.first().cloned())
                .unwrap_or_default(),
            policy: lexical_policy(config),
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// The previous snapshot, when it describes this corpus under this
    /// configuration. Either mismatch is a cold index, not a failure.
    pub(super) fn read(&self, config: &Config) -> Option<codec::Snapshot> {
        let _timer = Timer::new("read cache", config.timing);
        codec::read(&self.path).ok().filter(|snapshot| {
            snapshot.config_hash == self.config_hash && snapshot.root == self.root
        })
    }

    pub(super) fn write(
        &self,
        files: &BTreeMap<EntryKey, codec::FileEntry>,
        lexical: &Bm25Index,
        config: &Config,
    ) -> Result<()> {
        let _timer = Timer::new("write cache", config.timing);
        let record = codec::LexicalRecord {
            policy: self.policy.clone(),
            index: lexical.snapshot(),
        };
        codec::write(
            &self.path,
            self.config_hash,
            &self.root,
            files,
            Some(&record),
        )
        .with_context(|| format!("writing {}", self.path.display()))
    }
}
