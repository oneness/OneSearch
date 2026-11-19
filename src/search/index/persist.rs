//! Per-file snapshot cache.
//!
//! Every file is summarised by size and modification time. Unchanged files keep
//! their chunks and embeddings; changed or deleted files are re-chunked and
//! re-embedded, and the snapshot is replaced atomically. A snapshot is large
//! (hundreds of megabytes on a big repository), so it is stored with the compact
//! binary format in [`codec`] rather than JSON, and its vector buffer is handed
//! to the in-memory index without copying.
//!
//! Configuration is captured by [`snapshot::config_string`], which is hashed
//! into the snapshot header: changing the model, chunk sizes or tokenization
//! invalidates every stored embedding, so the snapshot is discarded and rebuilt.
//!
//! The [`Corpus`] a snapshot describes — its code root and its session logs —
//! is part of the cache key, so the same checkout measured with different
//! session logs never shares a snapshot.

mod corpus;
mod snapshot;

pub use corpus::Corpus;
pub use snapshot::{cache_path, clear};

use super::bm25::Bm25Index;
use super::{code, codec, session, worker_count, SearchIndex};
use crate::progress::Progress;
use crate::search::config::Config;
use crate::search::{chunking, embed, types::Chunk};
use crate::timing::{Accrue, Timer};
use anyhow::{anyhow, Result};
use snapshot::SnapshotId;
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf, sync::Mutex, time::UNIX_EPOCH};

/// The counts one refresh accumulated: how much of the previous snapshot was
/// still good, how much had to be rebuilt, and what could not be indexed.
#[derive(Default)]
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
/// One slot per file comes back, in the order given: `None` means the file could
/// not be read as text, which the caller accounts for in its own way. Results
/// come back by position rather than by path so a worker owns nothing the caller
/// needs to clone.
///
/// `worker` builds the state one thread needs once — a code worker keeps its
/// parser, so the language is set per run of extensions rather than per file —
/// and `read` turns one file into chunks with it. A progress bar is deliberately
/// not touched here: chunking finishes far too quickly to drive one, and the
/// caller advances the bar while embedding instead.
fn chunk_parallel<State, Read>(
    pending: &[Pending],
    worker: impl Fn() -> State + Sync,
    read: Read,
) -> Result<Vec<Option<Vec<Chunk>>>>
where
    State: Send,
    Read: Fn(&mut State, &Pending) -> Result<Option<Vec<Chunk>>> + Sync,
{
    let mut out: Vec<Option<Vec<Chunk>>> = pending.iter().map(|_| None).collect();
    if pending.is_empty() {
        return Ok(out);
    }
    let workers = worker_count(pending.len());
    let per = pending.len().div_ceil(workers);
    let (worker, read) = (&worker, &read);
    std::thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::with_capacity(workers);
        for (index, slice) in pending.chunks(per).enumerate() {
            let base = index * per;
            handles.push(
                scope.spawn(move || -> Result<Vec<(usize, Option<Vec<Chunk>>)>> {
                    let mut state = worker();
                    let mut produced = Vec::with_capacity(slice.len());
                    for (offset, item) in slice.iter().enumerate() {
                        produced.push((base + offset, read(&mut state, item)?));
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

fn embed_chunks(chunks: &[Chunk], model_path: Option<&Path>) -> Result<Vec<f32>> {
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    Ok(embed::encode(
        &chunks.iter().map(|c| c.content.clone()).collect::<Vec<_>>(),
        model_path,
    )?
    .into_iter()
    .flatten()
    .collect())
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
    model_path: Option<&Path>,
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
                    let vectors = embed_chunks(chunks, model_path)?;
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

/// Key prefix for session chunks; everything else is a code path.
pub(crate) const SESSION_PREFIX: &str = "session/";

pub fn refresh(corpus: &Corpus) -> Result<(SearchIndex, Stats)> {
    refresh_with(corpus, Config::from_env())
}

/// As [`refresh`], under an explicit configuration.
///
/// A build is the thing the configuration describes — chunk size, model, path
/// terms — so it takes one rather than reading the process environment, which a
/// test binary shares with every test running beside it.
pub fn refresh_with(corpus: &Corpus, config: Config) -> Result<(SearchIndex, Stats)> {
    let corpus = corpus.absolute();
    let id = SnapshotId::for_corpus(&corpus, &config);

    let previous = id.read(&config);
    let stored_lexical = previous
        .as_ref()
        .and_then(|snapshot| snapshot.lexical.clone());
    let mut build = Build::new(
        config,
        previous.map(|snapshot| snapshot.files).unwrap_or_default(),
    );
    if let Some(code_root) = &corpus.code {
        build.refresh_code(code_root)?;
    }
    for dir in &corpus.sessions {
        build.refresh_sessions(dir, corpus.code.as_deref())?;
    }
    // Whatever the previous snapshot described and neither half asked for is
    // gone from the corpus.
    build.stats.deleted = build.old.len();

    let chunk_count: usize = build.files.values().map(|entry| entry.chunks.len()).sum();
    let (lexical, restored) = restore_lexical(&build, stored_lexical, chunk_count);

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
    let Build {
        files,
        stats,
        config,
        ..
    } = build;
    if must_write(&stats, rebuilt_lexical, id.path().exists()) {
        id.write(&files, &lexical, &config)?;
    }

    let index = into_index(files, lexical, config)?;
    Ok((index, stats))
}

/// What one refresh accumulates: the entries carried over, the entries built,
/// the counts, and the phase accumulators. Grouped so each corpus half is a
/// method with the state it needs instead of a seven-argument function.
struct Build {
    config: Config,
    /// Entries from the previous snapshot, with every reused key removed: what
    /// is left once both halves are done is the set of deleted files.
    old: BTreeMap<String, codec::FileEntry>,
    files: BTreeMap<String, codec::FileEntry>,
    stats: Stats,
    walk: Accrue,
    read: Accrue,
}

impl Build {
    fn new(config: Config, old: BTreeMap<String, codec::FileEntry>) -> Self {
        let (walk, read) = (
            Accrue::new("walk", config.timing),
            Accrue::new("read+chunk", config.timing),
        );
        Self {
            config,
            old,
            files: BTreeMap::new(),
            stats: Stats::default(),
            walk,
            read,
        }
    }

    /// The code half: tracked files under `root`, reusing what the snapshot still
    /// describes and reading, chunking and embedding the rest.
    fn refresh_code(&mut self, root: &Path) -> Result<()> {
        let tracked = self.walk.time(|| code::tracked_paths(root))?;
        // Classification is serial because it is cheap: one `stat` per tracked
        // path decides reuse, and only the files that must be re-chunked are
        // handed to the workers.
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
                self.stats.skipped += 1;
                continue;
            }
            let key = file.strip_prefix(root)?.to_string_lossy().into_owned();
            let stamp = stamp(&metadata);
            if let Some(entry) = reusable(&mut self.old, &key, stamp) {
                self.files.insert(key, entry);
                self.stats.reused += 1;
                continue;
            }
            pending.push(Pending {
                key,
                path: file,
                size: stamp.0,
                mtime_ns: stamp.1,
            });
        }

        // Created after classification, and counted in files that need work: a
        // run with nothing to rebuild has no progress to report, and a bar that
        // filled on reused files would announce a job it never did. A zero total
        // leaves `Progress` disabled, so a warm start prints no bar at all.
        let progress = self.progress("Indexing code", pending.len());

        // Reading and chunking are independent per file, so they run on every
        // core; chunking was the single largest serial cost of a cold index.
        let chunk_chars = self.config.chunk_chars;
        let chunked = self.read.time(|| {
            chunk_parallel(
                &pending,
                || chunking::Chunker::new(chunk_chars),
                |chunker, item| match fs::read_to_string(&item.path) {
                    Ok(content) => chunker.chunk(&content, &item.key).map(Some),
                    Err(_) => Ok(None),
                },
            )
        })?;

        let mut ready: Vec<(Pending, Vec<Chunk>)> = Vec::with_capacity(pending.len());
        for (item, chunks) in pending.into_iter().zip(chunked) {
            match chunks {
                Some(chunks) => ready.push((item, chunks)),
                None => {
                    // Binary or otherwise non-UTF-8: store the version with no
                    // chunks so the next run reuses it instead of reading it
                    // again. Without this, such files are retried forever and
                    // keep a warm run's progress bar alive.
                    self.old.remove(&item.key);
                    self.files.insert(
                        item.key,
                        entry_with(item.size, item.mtime_ns, Vec::new(), Vec::new()),
                    );
                    self.stats.unreadable += 1;
                    advance(&progress);
                }
            }
        }
        self.embed_into_files(ready, &progress, "embed (parallel)")?;
        finish(progress);
        Ok(())
    }

    /// The session half: one directory of `.jsonl` logs. The same shape as the
    /// code half, with the walk and the reader swapped.
    fn refresh_sessions(&mut self, dir: &Path, code_root: Option<&Path>) -> Result<()> {
        let paths = self.walk.time(|| session::paths(dir))?;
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
            if let Some(entry) = reusable(&mut self.old, &key, stamp) {
                self.files.insert(key, entry);
                self.stats.reused += 1;
                continue;
            }
            pending.push(Pending {
                key,
                path: file,
                size: stamp.0,
                mtime_ns: stamp.1,
            });
        }
        let progress = self.progress("Indexing sessions", pending.len());
        let chunked = self.read.time(|| {
            chunk_parallel(
                &pending,
                || (),
                |(), item| {
                    // The snapshot key is `session/<file name>`; the chunk
                    // records the file name, which is what a reader sees.
                    let (_, display) = super::split_key(&item.key);
                    session::read_chunks(&item.path, display, code_root).map(Some)
                },
            )
        })?;
        // A session reader reports a failed read as an error, so no slot here is
        // `None` — but the shape is the code half's, so a source that starts
        // reporting one cannot silently drop a log.
        let ready: Vec<(Pending, Vec<Chunk>)> = pending
            .into_iter()
            .zip(chunked)
            .filter_map(|(item, chunks)| chunks.map(|chunks| (item, chunks)))
            .collect();
        self.embed_into_files(ready, &progress, "embed sessions (parallel)")?;
        finish(progress);
        Ok(())
    }

    /// The settings the lexical postings were built under; see
    /// [`lexical_policy`].
    fn policy(&self) -> String {
        lexical_policy(&self.config)
    }

    /// A bar over `total` files. Zero disables it, so a warm run prints nothing.
    fn progress(&self, label: &'static str, total: usize) -> Mutex<Progress> {
        Mutex::new(Progress::new(label, total, self.config.progress))
    }

    /// Embed every file of `ready` and store its entry.
    ///
    /// The bar advances here rather than during chunking, because embedding is
    /// the long phase: a bar over chunking alone would finish in 130 ms and then
    /// lie for a second. One implementation for both halves, so the counter and
    /// the continuation cannot disagree about when a file is done.
    fn embed_into_files(
        &mut self,
        ready: Vec<(Pending, Vec<Chunk>)>,
        progress: &Mutex<Progress>,
        label: &'static str,
    ) -> Result<()> {
        let vectors = {
            let _timer = Timer::new(label, self.config.timing);
            embed_together(&ready, progress, self.config.model_path.as_deref())?
        };
        for ((item, chunks), vectors) in ready.into_iter().zip(vectors) {
            self.files.insert(
                item.key,
                entry_with(item.size, item.mtime_ns, chunks, vectors),
            );
            self.stats.rebuilt += 1;
        }
        Ok(())
    }
}

/// Close a bar before the next phase opens one. One line is redrawn in place, so
/// a bar held open across another phase is overwritten by it and then overwrites
/// that phase's own final line — the two labels fight for one row and the later
/// one swallows the earlier.
fn finish(progress: Mutex<Progress>) {
    if let Ok(mut progress) = progress.into_inner() {
        progress.finish();
    }
}

/// The lexical half: the stored one when nothing about the corpus moved and its
/// policy still matches, otherwise a rebuild.
///
/// The `bool` says which happened, because a rebuild has to be written back even
/// when no file changed — see [`refresh`].
fn restore_lexical(
    build: &Build,
    stored: Option<codec::LexicalRecord>,
    chunk_count: usize,
) -> (Bm25Index, bool) {
    let _timer = Timer::new("lexical index", build.config.timing);
    let unchanged =
        build.stats.rebuilt == 0 && build.stats.deleted == 0 && build.stats.unreadable == 0;
    let usable = unchanged
        && chunk_count > 0
        && stored.as_ref().is_some_and(|record| {
            record.policy == build.policy() && record.index.lengths.len() == chunk_count
        });
    match stored {
        Some(record) if usable => match Bm25Index::restore(record.index, build.config.bm25) {
            Ok(index) => (index, true),
            // A snapshot that cannot be trusted is rebuilt, not fatal.
            Err(_) => (
                SearchIndex::build_lexical(&build.files, &build.config),
                false,
            ),
        },
        _ => (
            SearchIndex::build_lexical(&build.files, &build.config),
            false,
        ),
    }
}

/// Move the built entries into the in-memory index the caller searches.
fn into_index(
    files: BTreeMap<String, codec::FileEntry>,
    lexical: Bm25Index,
    config: Config,
) -> Result<SearchIndex> {
    let timing = config.timing;
    let _timer = Timer::new("build in-memory index", timing);
    let mut index = SearchIndex::new(config, lexical);
    for (key, entry) in files {
        let chunks = entry
            .chunks
            .into_iter()
            .map(|stored| to_chunk(&key, stored))
            .collect();
        index.add_chunks(chunks, entry.vectors)?;
    }
    let split = index.build_timing();
    if timing && split.calls > 0 {
        eprintln!(
            "[timing]   chunks staged: {:.2?} over {} files ({} chunks)",
            split.lexical, split.calls, split.chunks
        );
        eprintln!("[timing]   vector append: {:.2?}", split.vectors);
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::snapshot::{cache_path_in, clear_in, config_hash, snapshots_in};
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
        written.config_hash = config_hash(&Config::from_env()).wrapping_add(1);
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

    /// The header hash covers what a stored chunk or vector depends on. Chunk
    /// size is a number, so the digest of the chunker's source cannot see it;
    /// the model path is a location, so the model name cannot see it either.
    /// Either one changing has to discard the snapshot, not reuse it.
    #[test]
    fn the_config_hash_covers_the_chunk_size_and_the_model_path() {
        let base = Config::default();
        assert_eq!(config_hash(&base), config_hash(&Config::default()));

        let bigger = Config {
            chunk_chars: base.chunk_chars + 50,
            ..Config::default()
        };
        assert_ne!(config_hash(&base), config_hash(&bigger));

        let local = Config {
            model_path: Some(PathBuf::from("/models/potion-code")),
            ..Config::default()
        };
        assert_ne!(config_hash(&base), config_hash(&local));
    }

    /// A build takes its chunk size from the configuration it is given, not from
    /// the process environment: this is the seam that let the suite stop
    /// mutating `ONESEARCH_CHUNK_CHARS` and pin a size instead of inheriting one.
    #[test]
    fn the_chunk_size_comes_from_the_configuration() {
        let root = tempdir().unwrap();
        let filler = "// a line of filler so the file is not one small chunk.\n".repeat(40);
        fs::write(
            root.path().join("demo.rs"),
            format!("fn first() {{\n{filler}}}\n"),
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
        let corpus = Corpus::code_only(root.path());
        let path = cache_path(&corpus);

        let small = Config {
            chunk_chars: 200,
            ..Config::default()
        };
        let (index, stats) = refresh_with(&corpus, small).unwrap();
        assert_eq!(stats.rebuilt, 1);
        assert!(index.chunks.len() > 1, "the file is cut at the small size");
        assert!(
            index.chunks.iter().all(|chunk| chunk.content.len() <= 200),
            "no chunk exceeds the configured size"
        );

        // A different size is a different snapshot, so the next start rebuilds
        // rather than reusing chunks cut to the old limit.
        let (again, stats) = refresh_with(&corpus, Config::default()).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        assert!(again.chunks.len() < index.chunks.len());
        let _ = fs::remove_file(path);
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
