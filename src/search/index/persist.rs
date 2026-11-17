//! Per-file snapshot cache.
//!
//! Every file is summarised by size and modification time. Unchanged files keep
//! their chunks and embeddings; changed or deleted files are re-chunked and
//! re-embedded, and the snapshot is replaced atomically. A snapshot is large
//! (hundreds of megabytes on a big repository), so it is stored with the compact
//! binary format in [`codec`] rather than JSON, and its vector buffer is handed
//! to the in-memory index without copying.
//!
//! Configuration is captured by [`config_string`], which is hashed into the
//! snapshot header: changing the model, chunk sizes or tokenization invalidates
//! every stored embedding, so the snapshot is discarded and rebuilt.
//!
//! The [`Corpus`] a snapshot describes — its code root and its session logs —
//! is part of the cache key, so the same checkout measured with different
//! session logs never shares a snapshot.

use super::bm25::Bm25Index;
use super::{code, codec, session, worker_count, SearchIndex};
use crate::progress::Progress;
use crate::search::config::Config;
use crate::search::{chunking, embed, types::Chunk};
use crate::timing::{Accrue, Timer};
use anyhow::{anyhow, Context, Result};
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf, sync::Mutex, time::UNIX_EPOCH};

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
    // The model path is included because a local checkout can be swapped in
    // place; the repository name alone would not notice.
    let local = std::env::var("ONESEARCH_MODEL_PATH").unwrap_or_default();
    format!(
        "code={CODE_DIGEST}|model={}|path={local}|chunk={}",
        embed::identity(),
        chunking::max_chars()
    )
}

pub struct Stats {
    pub reused: usize,
    pub rebuilt: usize,
    pub deleted: usize,
    /// Files that are tracked but cannot be read as text, so they store an
    /// empty entry: recording the version is what stops every later run from
    /// re-reading them.
    pub unreadable: usize,
    /// Tracked files skipped for size — see [`MAX_FILE_BYTES`]. Reported because
    /// the alternative is a file that is silently absent from every search.
    pub skipped: usize,
}

/// Whether this run has to replace the snapshot on disk.
///
/// Anything rebuilt means the stored copy no longer describes the corpus. A
/// rebuilt *lexical index* counts even when no file changed, because that is the
/// only case where nothing changed and the stored one was still unusable — a
/// policy the snapshot did not record, or a record `restore` refused. The header
/// hash is unchanged in that case, so without this the snapshot would be read,
/// its postings rejected and the corpus re-tokenized on every start.
fn must_write(stats: &Stats, rebuilt_lexical: bool, snapshot_exists: bool) -> bool {
    stats.rebuilt > 0
        || stats.deleted > 0
        || stats.unreadable > 0
        || rebuilt_lexical
        || !snapshot_exists
}

/// Files larger than this are skipped rather than chunked: a generated file of
/// this size would dominate the index for no retrieval benefit.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// How many threads drive the encoder. Past eight the wall clock stops
/// improving and starts worse on a 24-core machine (628 ms at 8 against 733 ms
/// at 24 on pydantic), because the encoder is already parallel inside each call
/// and the two pools contend. Chunking, which has no inner pool, uses them all.
const EMBED_WORKERS: usize = 8;

/// A file that needs re-chunking, held between classification and the workers.
struct Pending {
    key: String,
    path: PathBuf,
    size: u64,
    mtime_ns: u128,
}

/// Move the bar on from whichever thread finished a file. A poisoned lock means
/// a worker died; the join reports that, so this stays silent.
fn advance(progress: &Mutex<Progress>) {
    if let Ok(mut progress) = progress.lock() {
        progress.inc(1);
    }
}

/// Read and chunk `pending` across every core.
///
/// Returns one slot per file in the order given: `None` means the file could not
/// be read, which the caller accounts for as a deletion. Results come back by
/// index rather than by path so a worker owns nothing the caller needs to clone,
/// and the progress bar is advanced by the caller once embedding is under way —
/// chunking finishes far too quickly to drive a bar on its own.
fn chunk_together(pending: &[Pending]) -> Result<Vec<Option<Vec<Chunk>>>> {
    let mut out: Vec<Option<Vec<Chunk>>> = pending.iter().map(|_| None).collect();
    if pending.is_empty() {
        return Ok(out);
    }
    let workers = worker_count(pending.len());
    let per = pending.len().div_ceil(workers);
    std::thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::with_capacity(workers);
        for (index, slice) in pending.chunks(per).enumerate() {
            let base = index * per;
            handles.push(
                scope.spawn(move || -> Result<Vec<(usize, Option<Vec<Chunk>>)>> {
                    let mut chunker = chunking::Chunker::new(chunking::max_chars());
                    let mut produced = Vec::with_capacity(slice.len());
                    for (offset, item) in slice.iter().enumerate() {
                        let chunks = match fs::read_to_string(&item.path) {
                            Ok(content) => Some(chunker.chunk(&content, &item.key)?),
                            Err(_) => None,
                        };
                        produced.push((base + offset, chunks));
                    }
                    Ok(produced)
                }),
            );
        }
        for handle in handles {
            let produced = handle
                .join()
                .map_err(|_| anyhow!("a chunking worker panicked"))??;
            for (index, chunks) in produced {
                out[index] = chunks;
            }
        }
        Ok(())
    })?;
    Ok(out)
}

/// Read and chunk session logs on every core. The same contract as
/// [`chunk_together`]: one slot per file, in the order given, so the caller can
/// zip the result back onto its own `Pending` list.
fn chunk_sessions_together(
    pending: &[Pending],
    code_root: Option<&Path>,
) -> Result<Vec<Vec<Chunk>>> {
    let mut out: Vec<Vec<Chunk>> = pending.iter().map(|_| Vec::new()).collect();
    if pending.is_empty() {
        return Ok(out);
    }
    let workers = worker_count(pending.len());
    let per = pending.len().div_ceil(workers);
    std::thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::with_capacity(workers);
        for (index, slice) in pending.chunks(per).enumerate() {
            let base = index * per;
            handles.push(scope.spawn(move || -> Result<Vec<(usize, Vec<Chunk>)>> {
                let mut produced = Vec::with_capacity(slice.len());
                for (offset, item) in slice.iter().enumerate() {
                    // The snapshot key is `session/<file name>`; the chunk
                    // records the file name, which is what a reader sees.
                    let (_, display) = super::split_key(&item.key);
                    produced.push((
                        base + offset,
                        session::read_chunks(&item.path, display, code_root)?,
                    ));
                }
                Ok(produced)
            }));
        }
        for handle in handles {
            let produced = handle
                .join()
                .map_err(|_| anyhow!("a session chunking worker panicked"))??;
            for (index, chunks) in produced {
                out[index] = chunks;
            }
        }
        Ok(())
    })?;
    Ok(out)
}

/// What the lexical index was built from that the chunks alone do not record.
/// Path terms and emphasis both change which terms exist, so a stored index is
/// only reusable when these match; the rest of the BM25 parameters affect
/// scoring at query time and can change freely.
fn lexical_policy(config: &Config) -> String {
    format!(
        "path_terms={}|emphasis={}",
        config.path_terms, config.bm25.plain_emphasis
    )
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
pub(crate) const SESSION_PREFIX: &str = "session/";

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
    cache_path_in(&cache_dir(), corpus)
}

/// The snapshot path for `corpus` inside `dir`. Split from [`cache_path`] so a
/// test can point at its own directory instead of the user's cache.
fn cache_path_in(dir: &Path, corpus: &Corpus) -> PathBuf {
    let hash = blake3::hash(corpus.identity().as_bytes())
        .to_hex()
        .to_string();
    dir.join(format!("{hash}.osb"))
}

/// Delete cached snapshots and report what went: this corpus's snapshot alone,
/// or — with `all` — every snapshot in the cache directory. `dry_run` reports
/// the same list without removing anything.
///
/// Returns `(path, bytes)` pairs. The bytes are what the snapshot occupies on
/// disk, so a caller can say how much was freed rather than only how many files
/// disappeared.
pub fn clear(corpus: &Corpus, all: bool, dry_run: bool) -> Result<Vec<(PathBuf, u64)>> {
    clear_in(&cache_dir(), corpus, all, dry_run)
}

fn clear_in(dir: &Path, corpus: &Corpus, all: bool, dry_run: bool) -> Result<Vec<(PathBuf, u64)>> {
    let targets = if all {
        snapshots_in(dir)?
    } else {
        vec![cache_path_in(dir, &corpus.absolute())]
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
fn snapshots_in(dir: &Path) -> Result<Vec<PathBuf>> {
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

fn fingerprint(path: &Path) -> Result<(u64, u128)> {
    Ok(stamp(&fs::metadata(path)?))
}

/// Size and modification time: the two things that decide whether a file's
/// chunks and embeddings can be reused.
///
/// Total, rather than fallible: a modification time the platform will not report,
/// or one before the epoch (a tarball dated 1969), is stored as 0 and the entry
/// is then reused by size alone. One odd file used to abort the whole build —
/// which for a search tool means no search at all.
fn stamp(metadata: &fs::Metadata) -> (u64, u128) {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_nanos());
    (metadata.len(), modified)
}

fn to_chunk(key: &str, stored: codec::StoredChunk) -> Chunk {
    let (source_type, file_path) = super::split_key(key);
    Chunk {
        file_path: file_path.to_owned(),
        source_type,
        content: stored.content,
        start_line: stored.start_line,
        end_line: stored.end_line,
        language: stored.language,
        is_test: stored.is_test,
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

/// A file's entry from vectors that were computed elsewhere, so the embedding
/// phase can be batched and parallelized without changing the stored shape.
fn entry_with(
    size: u64,
    mtime_ns: u128,
    chunks: Vec<Chunk>,
    vectors: Vec<f32>,
) -> codec::FileEntry {
    codec::FileEntry {
        size,
        mtime_ns,
        vectors,
        chunks: chunks.into_iter().map(stored).collect(),
    }
}

/// Embed every file's chunks, across goroutine-free worker threads.
///
/// The encoder parallelizes internally, but only to about 6x on a 24-core
/// machine: each call's work items are small, so the pool is under-filled. Two
/// to sixteen threads calling it concurrently reach 20x on the same corpus, and
/// the vectors are identical because the model does not depend on batching.
fn embed_together(
    files: &[(Pending, Vec<Chunk>)],
    progress: &Mutex<Progress>,
) -> Result<Vec<Vec<f32>>> {
    let mut out: Vec<Vec<f32>> = vec![Vec::new(); files.len()];
    if files.is_empty() {
        return Ok(out);
    }
    let workers = worker_count(files.len()).min(EMBED_WORKERS);
    let per = files.len().div_ceil(workers);
    std::thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::with_capacity(workers);
        for (slice_index, slice) in files.chunks(per).enumerate() {
            let base = slice_index * per;
            handles.push(scope.spawn(move || -> Result<Vec<(usize, Vec<f32>)>> {
                let mut produced = Vec::with_capacity(slice.len());
                for (offset, (_, chunks)) in slice.iter().enumerate() {
                    let vectors = embed_chunks(chunks)?;
                    advance(progress);
                    produced.push((base + offset, vectors));
                }
                Ok(produced)
            }));
        }
        for handle in handles {
            let produced = handle
                .join()
                .map_err(|_| anyhow!("an embed worker panicked"))??;
            for (index, vectors) in produced {
                out[index] = vectors;
            }
        }
        Ok(())
    })?;
    Ok(out)
}

fn stored(chunk: Chunk) -> codec::StoredChunk {
    codec::StoredChunk {
        content: chunk.content,
        start_line: chunk.start_line,
        end_line: chunk.end_line,
        language: chunk.language,
        is_test: chunk.is_test,
    }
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
    let stored_lexical = previous
        .as_ref()
        .and_then(|snapshot| snapshot.lexical.clone());
    let mut old = previous.map(|snapshot| snapshot.files).unwrap_or_default();
    let mut walk_phase = Accrue::new("walk", config.timing);
    let mut read_phase = Accrue::new("read file", config.timing);
    let mut files = BTreeMap::new();
    let mut stats = Stats {
        reused: 0,
        rebuilt: 0,
        deleted: 0,
        unreadable: 0,
        skipped: 0,
    };

    if let Some(code_root) = &corpus.code {
        let tracked = walk_phase.time(|| code::tracked_paths(code_root))?;

        // Classification is serial because it is cheap: one `stat` per tracked
        // path decides reuse, and only the files that must be re-chunked are
        // handed to the workers below.
        let mut pending: Vec<Pending> = Vec::new();
        for file in tracked {
            let Ok(metadata) = fs::metadata(&file) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            // Counted, not just dropped: a tracked file that is over the cap is
            // absent from every search, and silence is the one thing it must not
            // be.
            if metadata.len() > MAX_FILE_BYTES {
                stats.skipped += 1;
                continue;
            }
            let key = file.strip_prefix(code_root)?.to_string_lossy().into_owned();
            let stamp = stamp(&metadata);
            if let Some(entry) = reusable(&mut old, &key, stamp) {
                files.insert(key, entry);
                stats.reused += 1;
                continue;
            }
            pending.push(Pending {
                key,
                path: file,
                size: stamp.0,
                mtime_ns: stamp.1,
            });
        }

        // Created after classification, and counted in files that need work:
        // a run with nothing to rebuild has no progress to report, and a bar
        // that filled on reused files would announce a job it never did. A zero
        // total leaves `Progress` disabled, so a warm start prints no bar at all.
        let progress = Mutex::new(Progress::new(
            "Indexing code",
            pending.len(),
            config.progress,
        ));

        // Reading and chunking are independent per file, so they run on every
        // core; chunking was the single largest serial cost of a cold index.
        // Embedding stays serial afterwards because the encoder parallelizes
        // internally and nesting the two pools buys nothing.
        let outcome_phase = Timer::new("read+chunk (parallel)", config.timing);
        let chunked = chunk_together(&pending)?;
        drop(outcome_phase);

        let mut ready: Vec<(Pending, Vec<Chunk>)> = Vec::with_capacity(pending.len());
        for (item, chunks) in pending.into_iter().zip(chunked) {
            match chunks {
                Some(chunks) => ready.push((item, chunks)),
                None => {
                    // Binary or otherwise non-UTF-8: store the version with no
                    // chunks so the next run reuses it instead of reading it
                    // again. Without this, such files are retried forever and
                    // keep a warm run's progress bar alive.
                    old.remove(&item.key);
                    files.insert(
                        item.key,
                        entry_with(item.size, item.mtime_ns, Vec::new(), Vec::new()),
                    );
                    stats.unreadable += 1;
                    advance(&progress);
                }
            }
        }

        // Embedding is the long phase, so the bar advances here — a bar over
        // chunking alone would finish in 130 ms and then lie for a second.
        let embed_phase = Timer::new("embed (parallel)", config.timing);
        let vectors = embed_together(&ready, &progress)?;
        drop(embed_phase);

        for ((item, chunks), vectors) in ready.into_iter().zip(vectors) {
            files.insert(
                item.key,
                entry_with(item.size, item.mtime_ns, chunks, vectors),
            );
            stats.rebuilt += 1;
        }

        // Each bar covers its own phase and closes before the next one opens.
        // One line is redrawn in place, so a bar held open across another phase
        // is overwritten by it and then overwrites that phase's own final line —
        // the two labels fight for one row and the later one swallows the
        // earlier. The lexical build and the cache write follow both phases, so
        // they are reported by the summary line and by `--timing`.
        if let Ok(mut progress) = progress.into_inner() {
            progress.finish();
        }
    }

    for dir in &corpus.sessions {
        let paths = walk_phase.time(|| session::paths(dir))?;
        // Classify before creating the bar, mirroring the code path above: a
        // run with nothing to rebuild has no progress to report, and a bar
        // that filled on reused files would announce a job it never did. A
        // zero total leaves `Progress` disabled, so a warm start prints no
        // bar at all.
        let mut pending: Vec<Pending> = Vec::new();
        for file in paths {
            let Some(name) = file.file_name() else {
                continue;
            };
            let key = format!("{SESSION_PREFIX}{}", name.to_string_lossy());
            // A log can be rotated away between the listing and this `stat`; one
            // that has gone is simply not indexed, not a failed run.
            let Ok(stamp) = fingerprint(&file) else {
                continue;
            };
            if let Some(entry) = reusable(&mut old, &key, stamp) {
                files.insert(key, entry);
                stats.reused += 1;
                continue;
            }
            pending.push(Pending {
                key,
                path: file,
                size: stamp.0,
                mtime_ns: stamp.1,
            });
        }
        // The same shape as the code path: independent files are read and
        // chunked on every core and embedded through the shared worker pool.
        // Sessions used to be a serial loop, which made one large log the
        // slowest thing a session refresh could do.
        let progress = Mutex::new(Progress::new(
            "Indexing sessions",
            pending.len(),
            config.progress,
        ));
        let chunked =
            read_phase.time(|| chunk_sessions_together(&pending, corpus.code.as_deref()))?;
        let ready: Vec<(Pending, Vec<Chunk>)> = pending.into_iter().zip(chunked).collect();
        let vectors = {
            let _timer = Timer::new("embed sessions (parallel)", config.timing);
            embed_together(&ready, &progress)?
        };
        for ((item, chunks), vectors) in ready.into_iter().zip(vectors) {
            files.insert(
                item.key,
                entry_with(item.size, item.mtime_ns, chunks, vectors),
            );
            stats.rebuilt += 1;
        }
        if let Ok(mut progress) = progress.into_inner() {
            progress.finish();
        }
    }
    stats.deleted = old.len();

    // The lexical index describes every chunk, so it can only be reused when no
    // file changed — otherwise the stored document ids no longer line up with
    // the chunks. It is restored rather than rebuilt because re-tokenizing the
    // corpus was the single largest cost of a warm start.
    let policy = lexical_policy(&config);
    let chunk_count: usize = files.values().map(|entry| entry.chunks.len()).sum();
    let (lexical, restored) = {
        let _timer = Timer::new("lexical index", config.timing);
        let reusable = stats.rebuilt == 0
            && stats.deleted == 0
            && stats.unreadable == 0
            && chunk_count > 0
            && stored_lexical.as_ref().is_some_and(|record| {
                record.policy == policy && record.index.lengths.len() == chunk_count
            });
        match stored_lexical {
            Some(record) if reusable => {
                match Bm25Index::restore(record.index, config.bm25) {
                    Ok(index) => (index, true),
                    // A snapshot that cannot be trusted is rebuilt, not fatal.
                    Err(_) => (SearchIndex::build_lexical(&files, config), false),
                }
            }
            _ => (SearchIndex::build_lexical(&files, config), false),
        }
    };

    // Write before building so the entries can then be moved into the index.
    //
    // A lexical index that had to be *built* rather than restored is written
    // even when no file changed, because that is the only way nothing changed
    // and the stored one was still unusable: a policy that no longer matches
    // what was stored (`ONESEARCH_PATH_TERMS`, `ONESEARCH_PLAIN_EMPHASIS`),
    // or a record `restore` refused. Neither is in the configuration hash —
    // the header is unchanged, so the snapshot is read and then thrown away —
    // and without this the rebuild costs a full re-tokenization on every start,
    // forever, which is the exact cost the restore exists to avoid.
    let rebuilt_lexical = chunk_count > 0 && !restored;
    if must_write(&stats, rebuilt_lexical, path.exists()) {
        let _timer = Timer::new("write cache", config.timing);
        let record = codec::LexicalRecord {
            policy,
            index: lexical.snapshot(),
        };
        codec::write(&path, fingerprint_hash, &root, &files, Some(&record))
            .with_context(|| format!("writing {}", path.display()))?;
    }

    let mut index = SearchIndex::with_config_and_lexical(config, lexical);
    {
        let _timer = Timer::new("build in-memory index", config.timing);
        for (key, entry) in files {
            let chunks = entry
                .chunks
                .into_iter()
                .map(|stored| to_chunk(&key, stored))
                .collect();
            index.add_flat_preserving_lexical(chunks, entry.vectors)?;
        }
        let split = index.build_timing();
        if config.timing && split.calls > 0 {
            eprintln!(
                "[timing]   lexical add: {:.2?} over {} files ({} chunks)",
                split.lexical, split.calls, split.chunks
            );
            eprintln!("[timing]   vector append: {:.2?}", split.vectors);
        }
    }

    Ok((index, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::filter::Filter;
    use crate::search::types::SourceType;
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
        codec::write(
            &path,
            written.config_hash,
            &written.root,
            &written.files,
            None,
        )
        .unwrap();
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

    /// A tracked file that cannot be read as text must be recorded, not
    /// retried: before this, a repository with a binary asset re-read it on
    /// every single run and kept a warm run's progress bar alive.
    #[test]
    fn an_unreadable_file_is_recorded_once_and_then_reused() {
        let root = tempdir().unwrap();
        std::fs::write(root.path().join("demo.rs"), "pub struct UniqueExample;\n").unwrap();
        std::fs::write(root.path().join("logo.bin"), [0xffu8, 0xfe, 0x00, 0x01]).unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["add", "demo.rs", "logo.bin"])
            .status()
            .unwrap();
        fs::create_dir_all(root.path().join(".oneloop/sessions")).unwrap();
        let path = cache_path(&Corpus::checkout(root.path()));

        let (_, first) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!((first.rebuilt, first.unreadable), (1, 1));

        // The second run has nothing to do: no rebuild, no re-read, no write.
        let (_, second) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!(second.reused, 2, "the binary file is reused, not retried");
        assert_eq!((second.rebuilt, second.unreadable), (0, 0));
        let _ = fs::remove_file(path);
    }

    /// The ordering invariant that makes a stored lexical index safe: document
    /// `i` must be chunk `i`. If a warm start restored postings against a
    /// different chunk order, the lexical ranks — and so the fused scores —
    /// would move. This is the test that would catch it.
    #[test]
    fn a_reused_snapshot_answers_the_same_as_a_fresh_build() {
        let root = tempdir().unwrap();
        std::fs::write(
            root.path().join("demo.rs"),
            "pub struct UniqueExample;\nfn to_camel(snake: &str) -> String { snake.into() }\n",
        )
        .unwrap();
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
        fs::create_dir_all(root.path().join(".oneloop/sessions")).unwrap();
        let path = cache_path(&Corpus::checkout(root.path()));

        let (fresh, first) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!((first.reused, first.rebuilt), (0, 1));

        // Nothing changed, so the second start restores rather than re-tokenizes.
        let (reused, second) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!((second.reused, second.rebuilt, second.deleted), (1, 0, 0));

        for query in ["UniqueExample", "to_camel", "camel"] {
            let before = fresh.search_explained(query, 5, Filter::All).unwrap();
            let after = reused.search_explained(query, 5, Filter::All).unwrap();
            assert_eq!(before.len(), after.len(), "{query}");
            for (a, b) in before.iter().zip(&after) {
                assert_eq!(
                    a.result.chunk.file_path, b.result.chunk.file_path,
                    "{query}"
                );
                assert_eq!(a.result.chunk.content, b.result.chunk.content, "{query}");
                assert_eq!(a.result.score, b.result.score, "{query}");
            }
        }
        let _ = fs::remove_file(path);
    }

    /// Two settings change which terms exist, so a stored index built under
    /// other values cannot be reused. Everything else in BM25 only affects
    /// scoring at query time and is free to change.
    #[test]
    fn the_lexical_policy_covers_the_settings_that_change_the_terms() {
        let default = Config::default();
        let no_paths = Config {
            path_terms: false,
            ..Config::default()
        };
        let mut louder = Config::default();
        louder.bm25.plain_emphasis = 5;

        assert_ne!(lexical_policy(&default), lexical_policy(&no_paths));
        assert_ne!(lexical_policy(&default), lexical_policy(&louder));

        let mut rescored = Config::default();
        rescored.bm25.b = 0.5;
        assert_eq!(lexical_policy(&default), lexical_policy(&rescored));
    }

    /// Clearing names one corpus, so a second checkout's snapshot survives.
    #[test]
    fn clear_removes_only_the_named_corpus() {
        let cache = tempdir().unwrap();
        let one = tempdir().unwrap();
        let two = tempdir().unwrap();
        let first = Corpus::checkout(one.path());
        let second = Corpus::checkout(two.path());
        for corpus in [&first, &second] {
            fs::write(cache_path_in(cache.path(), &corpus.absolute()), b"snapshot").unwrap();
        }
        let unrelated = cache.path().join("notes.txt");
        fs::write(&unrelated, b"keep me").unwrap();

        let cleared = clear_in(cache.path(), &first, false, false).unwrap();

        assert_eq!(cleared.len(), 1);
        assert!(!cache_path_in(cache.path(), &first.absolute()).exists());
        assert!(cache_path_in(cache.path(), &second.absolute()).is_file());
        assert!(unrelated.is_file(), "clear must not touch non-snapshots");
    }

    #[test]
    fn clear_dry_run_reports_without_removing() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let corpus = Corpus::checkout(root.path());
        let path = cache_path_in(cache.path(), &corpus.absolute());
        fs::write(&path, b"0123456789").unwrap();

        let cleared = clear_in(cache.path(), &corpus, false, true).unwrap();

        assert_eq!(cleared.len(), 1);
        assert_eq!(cleared[0].1, 10, "reports the bytes that would be freed");
        assert!(path.is_file(), "a dry run removes nothing");
    }

    #[test]
    fn clear_all_removes_every_snapshot() {
        let cache = tempdir().unwrap();
        let one = tempdir().unwrap();
        let two = tempdir().unwrap();
        for root in [one.path(), two.path()] {
            fs::write(
                cache_path_in(cache.path(), &Corpus::checkout(root).absolute()),
                b"x",
            )
            .unwrap();
        }
        let cleared = clear_in(cache.path(), &Corpus::checkout(one.path()), true, false).unwrap();
        assert_eq!(cleared.len(), 2);
        assert!(snapshots_in(cache.path()).unwrap().is_empty());
    }

    /// A writer killed between creating its temporary file and renaming it
    /// leaves a snapshot-sized file behind; `clear --all` is the only thing that
    /// will ever remove it.
    #[test]
    fn clear_all_sweeps_a_partial_write() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let snapshot = cache_path_in(cache.path(), &Corpus::checkout(root.path()).absolute());
        fs::write(&snapshot, b"x").unwrap();
        let partial = snapshot.with_extension("4242.99.tmp");
        fs::write(&partial, b"partial").unwrap();

        let cleared = clear_in(cache.path(), &Corpus::checkout(root.path()), true, false).unwrap();
        assert_eq!(cleared.len(), 2);
        assert!(!partial.exists(), "the partial write is swept");
        assert!(snapshots_in(cache.path()).unwrap().is_empty());
    }

    #[test]
    fn clearing_an_absent_snapshot_is_a_no_op() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let cleared = clear_in(cache.path(), &Corpus::checkout(root.path()), false, false).unwrap();
        assert!(cleared.is_empty());
    }

    #[test]
    fn a_missing_cache_directory_clears_nothing() {
        let root = tempdir().unwrap();
        let absent = root.path().join("never-created");
        let cleared = clear_in(&absent, &Corpus::checkout(root.path()), true, false).unwrap();
        assert!(cleared.is_empty());
    }

    /// The snapshot is replaced when anything it describes moved — and when the
    /// stored lexical index could not be used although no file changed, which
    /// means the snapshot did not record the policy it was built under. That
    /// case used to be rebuilt on every start, because it was never written back.
    #[test]
    fn a_rebuilt_lexical_index_is_written_back() {
        let warm = Stats {
            reused: 3,
            rebuilt: 0,
            deleted: 0,
            unreadable: 0,
            skipped: 0,
        };
        assert!(
            !must_write(&warm, false, true),
            "a warm start writes nothing"
        );
        assert!(
            must_write(&warm, true, true),
            "a policy the snapshot rejected must not be rejected again next start"
        );
        assert!(
            must_write(&warm, false, false),
            "a missing snapshot is written"
        );
        let changed = Stats { rebuilt: 1, ..warm };
        assert!(must_write(&changed, true, true));
    }

    /// A tracked file over the cap is not indexed, and the run has to say so: a
    /// file that is silently absent from every search is worse than one that is
    /// named as skipped.
    #[test]
    fn an_oversized_file_is_skipped_and_counted() {
        let root = tempdir().unwrap();
        std::fs::write(root.path().join("demo.rs"), "pub struct KeptExample;\n").unwrap();
        std::fs::write(
            root.path().join("huge.rs"),
            "x".repeat(MAX_FILE_BYTES as usize + 1),
        )
        .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["add", "demo.rs", "huge.rs"])
            .status()
            .unwrap();
        fs::create_dir_all(root.path().join(".oneloop/sessions")).unwrap();
        let path = cache_path(&Corpus::checkout(root.path()));

        let (index, stats) = refresh(&Corpus::checkout(root.path())).unwrap();
        assert_eq!(stats.skipped, 1, "the oversized file is counted");
        assert_eq!((stats.rebuilt, stats.unreadable), (1, 0));
        assert!(index
            .chunks
            .iter()
            .all(|chunk| chunk.file_path != "huge.rs"));
        let _ = fs::remove_file(path);
    }
}
