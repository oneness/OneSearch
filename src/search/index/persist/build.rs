//! The per-file half of a refresh: one corpus half, walked, reused, read, chunked
//! and embedded.
//!
//! [`Build`] carries what a refresh accumulates across both halves, and
//! [`Build::refresh_code`] and [`Build::refresh_sessions`] are the same shape
//! with the walk and the reader swapped. The orchestration around them — what
//! the previous snapshot is worth, when it is written, how the entries become an
//! index — lives in the parent module, so "how one file is built" reads apart
//! from "how a corpus is refreshed".

use super::{stored, Stats, MAX_FILE_BYTES};
use crate::progress::Progress;
use crate::search::chunking;
use crate::search::config::Config;
use crate::search::embed;
use crate::search::index::entry_key::EntryKey;
use crate::search::index::parallel::worker_count;
use crate::search::index::{code, codec, parallel, session};
use crate::search::types::Chunk;
use crate::timing::{Accrue, Timer};
use anyhow::Result;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

/// How many threads drive the encoder. Past eight the wall clock stops
/// improving and starts worse on a 24-core machine (628 ms at 8 against 733 ms
/// at 24 on pydantic), because the encoder is already parallel inside each call
/// and the two pools contend. Chunking, which has no inner pool, uses them all.
const EMBED_WORKERS: usize = 8;

/// A file that needs re-chunking, held between classification and the workers.
struct Pending {
    key: EntryKey,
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

fn embed_chunks(chunks: &[Chunk], encoder: &embed::Encoder) -> Result<Vec<f32>> {
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    Ok(
        encoder(&chunks.iter().map(|c| c.content.clone()).collect::<Vec<_>>())?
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
    encoder: &embed::Encoder,
) -> Result<Vec<Vec<f32>>> {
    // The bar moves as each file finishes, not when the phase does: a bar that
    // only moved at the end would report the whole corpus at once.
    let workers = worker_count(files.len()).min(EMBED_WORKERS);
    parallel::map_parallel(
        files,
        workers,
        || (),
        |(), _, (_, chunks)| {
            let vectors = embed_chunks(chunks, encoder)?;
            advance(progress);
            Ok(vectors)
        },
    )
}

/// The previous snapshot's entry for `key`, when the file is unchanged.
fn reusable(
    old: &mut BTreeMap<EntryKey, codec::FileEntry>,
    key: &EntryKey,
    (size, mtime_ns): (u64, u128),
) -> Option<codec::FileEntry> {
    let entry = old.remove(key)?;
    (entry.size == size && entry.mtime_ns == mtime_ns && entry.is_consistent()).then_some(entry)
}

/// What one refresh accumulates: the entries carried over, the entries built,
/// the counts, and the phase accumulators. Grouped so each corpus half is a
/// method with the state it needs instead of a seven-argument function.
pub(super) struct Build {
    pub(super) config: Config,
    /// Entries from the previous snapshot, with every reused key removed: what
    /// is left once both halves are done is the set of deleted files.
    pub(super) old: BTreeMap<EntryKey, codec::FileEntry>,
    pub(super) files: BTreeMap<EntryKey, codec::FileEntry>,
    pub(super) stats: Stats,
    pub(super) encoder: embed::Encoder,
    walk: Accrue,
    read: Accrue,
}

impl Build {
    pub(super) fn new(
        config: Config,
        old: BTreeMap<EntryKey, codec::FileEntry>,
        encoder: embed::Encoder,
    ) -> Self {
        let (walk, read) = (
            Accrue::new("walk", config.timing),
            Accrue::new("read+chunk", config.timing),
        );
        Self {
            config,
            old,
            files: BTreeMap::new(),
            stats: Stats::default(),
            encoder,
            walk,
            read,
        }
    }

    /// The code half: tracked files under `root`, reusing what the snapshot still
    /// describes and reading, chunking and embedding the rest.
    pub(super) fn refresh_code(&mut self, root: &Path) -> Result<()> {
        let tracked = self.walk.time(|| code::tracked_paths(root))?;
        // Classification is serial because it is cheap: one `stat` per tracked
        // path decides reuse, and only the files that must be re-chunked are
        // handed to the workers.
        let mut pending: Vec<Pending> = Vec::new();
        for file in tracked {
            // `symlink_metadata` does not follow links. Git tracks a symlink as
            // a link, not as the bytes at its target: reading through one would
            // index files outside the checkout (and report them under the
            // link's path). Count it as skipped, as with an oversized file.
            let Ok(metadata) = fs::symlink_metadata(&file) else {
                continue;
            };
            if !metadata.is_file() {
                self.stats.skipped += 1;
                continue;
            }
            // Counted, not just dropped: a tracked file that is over the cap is
            // absent from every search, and silence is the one thing it must not
            // be.
            if metadata.len() > MAX_FILE_BYTES {
                self.stats.skipped += 1;
                continue;
            }
            let key = EntryKey::code(file.strip_prefix(root)?.to_string_lossy());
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
        // `None` means the file could not be read as text, which the loop below
        // accounts for as unreadable rather than as a deletion. No progress bar
        // is touched here: chunking finishes far too quickly to drive one.
        let chunk_chars = self.config.chunk_chars;
        let chunked = self.read.time(|| {
            parallel::map_parallel(
                &pending,
                worker_count(pending.len()),
                || chunking::Chunker::new(chunk_chars),
                |chunker, _, item| match fs::read_to_string(&item.path) {
                    Ok(content) => chunker.chunk(&content, item.key.display_path()).map(Some),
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

    /// The session half: every `.jsonl` under each directory, nested stores
    /// included. The same shape as the code half, with the walk and the reader
    /// swapped.
    pub(super) fn refresh_sessions(&mut self, dir: &Path, code_root: Option<&Path>) -> Result<()> {
        let paths = self.walk.time(|| session::paths(dir))?;
        let mut pending: Vec<Pending> = Vec::new();
        for file in paths {
            // The path under `dir`, not the file name: nested agent stores
            // repeat names, and a reader must be able to tell which one a hit
            // came from.
            let relative = file.strip_prefix(dir)?;
            let key = EntryKey::session(relative)?;
            // Two session directories may hold the same relative path. The name
            // is the key a reader sees, so one cannot stand in for the other;
            // fail rather than silently drop a log.
            anyhow::ensure!(
                !self.files.contains_key(&key),
                "duplicate session log name: {}",
                key.display_path()
            );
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
            parallel::map_parallel(
                &pending,
                worker_count(pending.len()),
                || (),
                |(), _, item| {
                    session::read_chunks(&item.path, item.key.display_path(), code_root).map(Some)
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
            embed_together(&ready, progress, &self.encoder)?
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
