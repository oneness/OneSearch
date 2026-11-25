//! Per-file snapshot cache.
//!
//! Every file is summarised by size and modification time. Unchanged files keep
//! their chunks and embeddings; changed or deleted files are re-chunked and
//! re-embedded, and the snapshot is replaced atomically. A snapshot is large
//! (hundreds of megabytes on a big repository), so it is stored with the compact
//! binary format in [`codec`] rather than JSON, and its vector buffer is handed
//! to the in-memory index without copying.
//!
//! Configuration is captured by `snapshot::config_string`, which is hashed
//! into the snapshot header: changing the model, chunk sizes or tokenization
//! invalidates every stored embedding, so the snapshot is discarded and rebuilt.
//!
//! The [`Corpus`] a snapshot describes — its code root and its session logs —
//! is part of the cache key, so the same checkout measured with different
//! session logs never shares a snapshot.
//!
//! This module is the *orchestration*: what the previous snapshot is worth, when
//! it is written, and how the built entries become a [`SearchIndex`]. The
//! per-file work — the walk, reuse decision, read, chunk and embed of one half —
//! is in [`build`], so "how a corpus is refreshed" and "how one file is built"
//! are readable apart.

mod build;
mod corpus;
mod snapshot;

pub use corpus::Corpus;
pub use snapshot::{cache_path, clear};

use super::bm25::Bm25Index;
use super::entry_key::EntryKey;
use super::{codec, SearchIndex};
use crate::search::config::Config;
use crate::search::embed;
use crate::search::types::Chunk;
use crate::timing::Timer;
use anyhow::Result;
use build::Build;
use snapshot::SnapshotId;
use std::collections::BTreeMap;
use std::path::Path;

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
    /// Tracked files skipped for size or because they are symlinks — see
    /// [`MAX_FILE_BYTES`]. Reported because the alternative is a file that is
    /// silently absent from every search.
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

fn to_chunk(key: &EntryKey, stored: codec::StoredChunk) -> Chunk {
    Chunk {
        file_path: key.display_path().to_owned(),
        source_type: key.source_type(),
        content: stored.content,
        start_line: stored.start_line,
        end_line: stored.end_line,
        language: stored.language,
        is_test: stored.is_test,
        declarations: stored.declarations,
    }
}

pub(crate) fn stored(chunk: Chunk) -> codec::StoredChunk {
    codec::StoredChunk {
        content: chunk.content,
        start_line: chunk.start_line,
        end_line: chunk.end_line,
        language: chunk.language,
        is_test: chunk.is_test,
        declarations: chunk.declarations,
    }
}

pub fn refresh(corpus: &Corpus) -> Result<(SearchIndex, Stats)> {
    refresh_with(corpus, Config::from_env()?)
}

/// As [`refresh`], under an explicit configuration.
///
/// A build is the thing the configuration describes — chunk size, model, path
/// terms — so it takes one rather than reading the process environment, which a
/// test binary shares with every test running beside it.
pub fn refresh_with(corpus: &Corpus, config: Config) -> Result<(SearchIndex, Stats)> {
    let encoder = embed::encoder(config.model_path.clone());
    refresh_in(corpus, config, &snapshot::cache_dir(), encoder)
}

/// As [`refresh_with`], with a cache directory and encoder supplied by the
/// caller. Tests use a temporary directory and a deterministic encoder so they
/// touch neither the user's cache nor the model. The same encoder embeds both
/// the chunks written to the snapshot and the queries run on the result.
pub fn refresh_in(
    corpus: &Corpus,
    config: Config,
    cache: &Path,
    encoder: embed::Encoder,
) -> Result<(SearchIndex, Stats)> {
    let corpus = corpus.absolute();
    let id = SnapshotId::for_corpus(&corpus, &config, cache);

    let previous = id.read(&config);
    let stored_lexical = previous
        .as_ref()
        .and_then(|snapshot| snapshot.lexical.clone());
    let mut build = Build::new(
        config,
        previous.map(|snapshot| snapshot.files).unwrap_or_default(),
        encoder,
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
    let (lexical, restored) = restore_lexical(&build, stored_lexical, chunk_count)?;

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
    let files = build.files;
    let stats = build.stats;
    let config = build.config;
    let encoder = build.encoder;
    if must_write(&stats, rebuilt_lexical, id.path().exists()) {
        id.write(&files, &lexical, &config)?;
    }

    let index = into_index(files, lexical, config, encoder)?;
    Ok((index, stats))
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
) -> Result<(Bm25Index, bool)> {
    let _timer = Timer::new("lexical index", build.config.timing);
    let reusable = build.stats.rebuilt == 0
        && build.stats.deleted == 0
        && build.stats.unreadable == 0
        && chunk_count > 0
        && stored.as_ref().is_some_and(|record| {
            record.policy == lexical_policy(&build.config)
                && record.index.lengths.len() == chunk_count
        });
    // A record that is not reusable, or one whose postings cannot be trusted,
    // is rebuilt — neither is a failure, and both cost a cold start.
    match stored
        .filter(|_| reusable)
        .and_then(|record| Bm25Index::restore(record.index, build.config.bm25))
    {
        Some(index) => Ok((index, true)),
        None => Ok((
            SearchIndex::build_lexical(&build.files, &build.config)?,
            false,
        )),
    }
}

/// Move the built entries into the in-memory index the caller searches.
fn into_index(
    files: BTreeMap<EntryKey, codec::FileEntry>,
    lexical: Bm25Index,
    config: Config,
    encoder: embed::Encoder,
) -> Result<SearchIndex> {
    let timing = config.timing;
    let _timer = Timer::new("build in-memory index", timing);
    let mut index = SearchIndex::with_encoder(config, lexical, encoder);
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
            split.staging, split.calls, split.chunks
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
    use crate::test_support;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    fn test_encoder() -> embed::Encoder {
        std::sync::Arc::new(|texts: &[String]| {
            Ok(vec![vec![1.0; codec::EMBEDDING_DIM]; texts.len()])
        })
    }

    fn refresh_test(corpus: &Corpus, cache: &Path, config: Config) -> Result<(SearchIndex, Stats)> {
        refresh_in(corpus, config, cache, test_encoder())
    }

    /// The injected encoder is the whole embedding path, not only the build:
    /// a query that reaches the model instead would silently rank vectors from
    /// two different encoders against each other.
    #[test]
    fn an_injected_encoder_also_serves_queries() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        std::fs::write(root.path().join("demo.rs"), "pub struct InjectedExample;\n").unwrap();
        test_support::repo_with(root.path(), &["demo.rs"]);
        let encoder: embed::Encoder = std::sync::Arc::new(|texts: &[String]| {
            if texts.iter().any(|text| text == "QUERY_SENTINEL") {
                anyhow::bail!("injected query encoder");
            }
            Ok(vec![vec![1.0; codec::EMBEDDING_DIM]; texts.len()])
        });

        let (index, stats) = refresh_in(
            &Corpus::checkout(root.path()),
            Config::default(),
            cache.path(),
            encoder,
        )
        .unwrap();
        assert_eq!(stats.rebuilt, 1);

        let error = index.search("QUERY_SENTINEL", 5, Filter::All).unwrap_err();
        assert!(
            error.to_string().contains("injected query encoder"),
            "{error}"
        );
    }

    #[test]
    fn refresh_reuses_updates_and_removes_files() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let code = root.path().join("demo.rs");
        std::fs::write(&code, "pub struct UniqueExample;\n").unwrap();
        test_support::repo_with(root.path(), &["demo.rs"]);
        let session_dir = root.path().join(".oneloop/sessions");
        fs::create_dir_all(&session_dir).unwrap();
        let log = session_dir.join("sample.jsonl");
        fs::write(
            &log,
            "{\"message\":{\"User\":{\"content\":\"first session\"}}}\n",
        )
        .unwrap();
        // Temporary repository root has a unique cache key; remove its snapshot.
        let path = cache_path_in(cache.path(), &Corpus::checkout(root.path()));
        let (first, stats) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!((stats.reused, stats.rebuilt, stats.deleted), (0, 2, 0));
        assert!(first
            .chunks
            .iter()
            .any(|chunk| chunk.content.contains("UniqueExample")));
        assert!(path.is_file());
        let (second, stats) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!((stats.reused, stats.rebuilt, stats.deleted), (2, 0, 0));
        assert_eq!(first.chunks(), second.chunks());
        fs::write(&code, "pub struct ChangedExample;\n").unwrap();
        fs::remove_file(log).unwrap();
        let (third, stats) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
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
    fn session_dir_overrides_resolve_against_the_repo() {
        let repo = Path::new("/repo");
        let default = repo.join(".oneloop/sessions");
        assert_eq!(Corpus::checkout(repo).sessions, vec![default.clone()]);
        assert_eq!(
            Corpus::checkout_with(repo, Vec::new()).sessions,
            vec![default]
        );
        assert_eq!(
            Corpus::checkout_with(repo, vec![PathBuf::from("logs")]).sessions,
            vec![repo.join("logs")]
        );
        assert_eq!(
            Corpus::checkout_with(
                repo,
                vec![PathBuf::from("logs"), PathBuf::from("/elsewhere/codex")]
            )
            .sessions,
            vec![repo.join("logs"), PathBuf::from("/elsewhere/codex")]
        );
    }

    #[test]
    fn snapshot_from_a_different_configuration_is_discarded() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let file = root.path().join("demo.rs");
        fs::write(&file, "pub struct ConfigExample;\n").unwrap();
        test_support::repo_with(root.path(), &["demo.rs"]);
        let path = cache_path_in(cache.path(), &Corpus::checkout(root.path()));
        refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        let mut written = codec::read(&path).unwrap();
        written.config_hash = config_hash(&Config::default()).wrapping_add(1);
        codec::write(
            &path,
            written.config_hash,
            &written.root,
            &written.files,
            None,
        )
        .unwrap();
        let (_, stats) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        let _ = fs::remove_file(path);
    }

    /// The same checkout must not share a snapshot with a corpus that adds
    /// session logs, and a session-only corpus must not need a Git checkout.
    #[test]
    fn snapshot_is_scoped_to_the_corpus() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        fs::write(root.path().join("demo.rs"), "pub struct CorpusExample;\n").unwrap();
        test_support::repo_with(root.path(), &["demo.rs"]);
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
        assert_ne!(
            cache_path_in(cache.path(), &code_only),
            cache_path_in(cache.path(), &with_sessions)
        );

        let (_, stats) = refresh_test(&code_only, cache.path(), Config::default()).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        // Not read back from the code-only snapshot above.
        let (index, stats) = refresh_test(&with_sessions, cache.path(), Config::default()).unwrap();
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
        let (index, stats) = refresh_test(
            &Corpus::sessions_only(&sessions),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        assert_eq!(index.chunks().len(), 1);
        assert_eq!(index.chunks()[0].file_path, "day.jsonl");
        assert_eq!(index.chunks()[0].source_type, SourceType::Session);

        for corpus in [
            &code_only,
            &with_sessions,
            &Corpus::sessions_only(&sessions),
        ] {
            let _ = fs::remove_file(cache_path_in(cache.path(), corpus));
        }
    }

    /// A tracked file that cannot be read as text must be recorded, not
    /// retried: before this, a repository with a binary asset re-read it on
    /// every single run and kept a warm run's progress bar alive.
    #[test]
    fn an_unreadable_file_is_recorded_once_and_then_reused() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        std::fs::write(root.path().join("demo.rs"), "pub struct UniqueExample;\n").unwrap();
        std::fs::write(root.path().join("logo.bin"), [0xffu8, 0xfe, 0x00, 0x01]).unwrap();
        test_support::repo_with(root.path(), &["demo.rs", "logo.bin"]);
        fs::create_dir_all(root.path().join(".oneloop/sessions")).unwrap();
        let path = cache_path_in(cache.path(), &Corpus::checkout(root.path()));

        let (_, first) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!((first.rebuilt, first.unreadable), (1, 1));

        // The second run has nothing to do: no rebuild, no re-read, no write.
        let (_, second) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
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
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        std::fs::write(
            root.path().join("demo.rs"),
            "pub struct UniqueExample;\nfn to_camel(snake: &str) -> String { snake.into() }\n",
        )
        .unwrap();
        test_support::repo_with(root.path(), &["demo.rs"]);
        fs::create_dir_all(root.path().join(".oneloop/sessions")).unwrap();
        let path = cache_path_in(cache.path(), &Corpus::checkout(root.path()));

        let (fresh, first) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!((first.reused, first.rebuilt), (0, 1));

        // Nothing changed, so the second start restores rather than re-tokenizes.
        let (reused, second) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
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
        let code_only = cache_path_in(cache.path(), &Corpus::code_only(root.path()).absolute());
        fs::write(&path, b"0123456789").unwrap();
        fs::write(&code_only, b"code only").unwrap();

        let cleared = clear_in(cache.path(), &corpus, false, true).unwrap();

        assert_eq!(cleared.len(), 2, "both corpus variants are reported");
        assert_eq!(cleared[0].1, 10, "reports the bytes that would be freed");
        assert!(path.is_file(), "a dry run removes nothing");
        assert!(code_only.is_file(), "the code-only snapshot stays too");
    }

    /// Clearing a checkout must remove the code-only snapshot as well: a
    /// `--filter code` query reads that file, and leaving it behind would keep
    /// stale chunks after the caller forced a cold index.
    #[test]
    fn clear_removes_the_code_only_snapshot_too() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let corpus = Corpus::checkout(root.path());
        let path = cache_path_in(cache.path(), &corpus.absolute());
        let code_only = cache_path_in(cache.path(), &Corpus::code_only(root.path()).absolute());
        fs::write(&path, b"with sessions").unwrap();
        fs::write(&code_only, b"code only").unwrap();

        let cleared = clear_in(cache.path(), &corpus, false, false).unwrap();

        assert_eq!(cleared.len(), 2);
        assert!(!path.exists());
        assert!(
            !code_only.exists(),
            "the code-only snapshot must go as well"
        );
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
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let filler = "// a line of filler so the file is not one small chunk.\n".repeat(40);
        fs::write(
            root.path().join("demo.rs"),
            format!("fn first() {{\n{filler}}}\n"),
        )
        .unwrap();
        test_support::repo_with(root.path(), &["demo.rs"]);
        let corpus = Corpus::code_only(root.path());
        let path = cache_path_in(cache.path(), &corpus);

        let small = Config {
            chunk_chars: 200,
            ..Config::default()
        };
        let (index, stats) = refresh_in(&corpus, small, cache.path(), test_encoder()).unwrap();
        assert_eq!(stats.rebuilt, 1);
        assert!(
            index.chunks().len() > 1,
            "the file is cut at the small size"
        );
        assert!(
            index
                .chunks()
                .iter()
                .all(|chunk| chunk.content.len() <= 200),
            "no chunk exceeds the configured size"
        );

        // A different size is a different snapshot, so the next start rebuilds
        // rather than reusing chunks cut to the old limit.
        let (again, stats) =
            refresh_in(&corpus, Config::default(), cache.path(), test_encoder()).unwrap();
        assert_eq!((stats.reused, stats.rebuilt), (0, 1));
        assert!(again.chunks().len() < index.chunks().len());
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
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        std::fs::write(root.path().join("demo.rs"), "pub struct KeptExample;\n").unwrap();
        std::fs::write(
            root.path().join("huge.rs"),
            "x".repeat(MAX_FILE_BYTES as usize + 1),
        )
        .unwrap();
        test_support::repo_with(root.path(), &["demo.rs", "huge.rs"]);
        fs::create_dir_all(root.path().join(".oneloop/sessions")).unwrap();
        let path = cache_path_in(cache.path(), &Corpus::checkout(root.path()));

        let (index, stats) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!(stats.skipped, 1, "the oversized file is counted");
        assert_eq!((stats.rebuilt, stats.unreadable), (1, 0));
        assert!(index
            .chunks
            .iter()
            .all(|chunk| chunk.file_path != "huge.rs"));
        let _ = fs::remove_file(path);
    }

    /// A tracked `session/foo.rs` used to collide with the session-log key
    /// `foo.rs`: the string prefix decided the source type, so one entry
    /// overwrote the other. Keys are tagged now, so both survive as what they
    /// are — and the code chunk is invisible to `--filter session`.
    #[test]
    fn a_tracked_session_directory_is_code_not_session() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let code = root.path().join("session/notes.rs");
        fs::create_dir_all(code.parent().unwrap()).unwrap();
        fs::write(&code, "pub struct SessionDirMarker;\n").unwrap();
        test_support::repo_with(root.path(), &["session/notes.rs"]);
        let sessions = root.path().join(".oneloop/sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("notes.rs.jsonl"),
            "{\"message\":{\"User\":{\"content\":\"log marker\"}}}\n",
        )
        .unwrap();
        let path = cache_path_in(cache.path(), &Corpus::checkout(root.path()));

        let (index, stats) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!((stats.rebuilt, stats.deleted), (2, 0));
        let code_chunk = index
            .chunks
            .iter()
            .find(|chunk| chunk.content.contains("SessionDirMarker"))
            .expect("the tracked file is indexed");
        assert_eq!(code_chunk.file_path, "session/notes.rs");
        assert_eq!(code_chunk.source_type, SourceType::Code);
        assert!(index
            .chunks
            .iter()
            .any(|chunk| chunk.source_type == SourceType::Session));

        let code_only = index.search("SessionDirMarker", 5, Filter::Code).unwrap();
        assert_eq!(code_only.len(), 1, "a code query finds the code file");
        let session = index
            .search("SessionDirMarker", 5, Filter::Session)
            .unwrap();
        assert!(
            session
                .iter()
                .all(|hit| hit.chunk.source_type == SourceType::Session),
            "a session query never returns the code chunk"
        );
        let _ = fs::remove_file(path);
    }

    /// Two session directories holding the same file name used to overwrite
    /// each other in the snapshot map. The collision is now an error.
    #[test]
    fn duplicate_session_log_names_are_rejected() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        let one = root.path().join("one");
        let two = root.path().join("two");
        for dir in [&one, &two] {
            fs::create_dir_all(dir).unwrap();
            fs::write(
                dir.join("day.jsonl"),
                "{\"message\":{\"User\":{\"content\":\"x\"}}}\n",
            )
            .unwrap();
        }
        let corpus = Corpus {
            code: None,
            sessions: vec![one, two],
        };
        let error = match refresh_test(&corpus, cache.path(), Config::default()) {
            Ok(_) => panic!("duplicate session names must fail"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("duplicate session log name: day.jsonl"),
            "{error}"
        );
    }

    /// Agent stores repeat `transcript_full.jsonl` under one conversation UUID
    /// per directory. The relative path, not the file name, is the identity a
    /// reader sees.
    #[test]
    fn nested_session_logs_keep_separate_entries() {
        let cache = tempdir().unwrap();
        let root = tempdir().unwrap();
        for conversation in ["one", "two"] {
            let logs = root.path().join(conversation).join("logs");
            fs::create_dir_all(&logs).unwrap();
            fs::write(
                logs.join("transcript_full.jsonl"),
                format!(
                    "{{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"prompt {conversation}\"}}\n"
                ),
            )
            .unwrap();
        }
        let corpus = Corpus::sessions_only(root.path());
        let (index, stats) = refresh_test(&corpus, cache.path(), Config::default()).unwrap();
        assert_eq!((stats.rebuilt, stats.deleted), (2, 0));
        let paths: Vec<&str> = index
            .chunks()
            .iter()
            .map(|chunk| chunk.file_path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![
                "one/logs/transcript_full.jsonl",
                "two/logs/transcript_full.jsonl"
            ]
        );
    }

    /// Repeated `--session-dir` becomes more than one root in the corpus, and
    /// the cache identity changes with them.
    #[test]
    fn two_session_roots_have_their_own_snapshot() {
        let root = tempdir().unwrap();
        let one = root.path().join("one");
        let two = root.path().join("two");
        for (dir, name) in [(&one, "first"), (&two, "second")] {
            fs::create_dir_all(dir).unwrap();
            fs::write(
                dir.join(format!("{name}.jsonl")),
                format!("{{\"message\":{{\"User\":{{\"content\":\"{name}\"}}}}}}\n"),
            )
            .unwrap();
        }
        let corpus = Corpus {
            code: None,
            sessions: vec![one.clone(), two.clone()],
        };
        assert_eq!(corpus.sessions, vec![one, two]);
        assert!(Corpus::sessions_only(root.path().join("one")).identity() != corpus.identity());
    }

    /// A tracked symlink used to be followed: the target's bytes were indexed
    /// under the link's path, pulling files from outside the checkout into the
    /// snapshot. It is now counted as skipped, like an oversized file.
    #[cfg(unix)]
    #[test]
    fn a_tracked_symlink_is_skipped_not_followed() {
        let cache = tempdir().unwrap();
        use std::os::unix::fs::symlink;

        let root = tempdir().unwrap();
        let outside = root.path().join("outside.txt");
        fs::write(&outside, "OUTSIDE_MARKER\n").unwrap();
        let link = root.path().join("src/leak.txt");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&outside, &link).unwrap();
        fs::write(root.path().join("kept.rs"), "pub struct Kept;\n").unwrap();
        test_support::repo_with(root.path(), &["src/leak.txt", "kept.rs"]);
        fs::create_dir_all(root.path().join(".oneloop/sessions")).unwrap();
        let path = cache_path_in(cache.path(), &Corpus::checkout(root.path()));

        let (index, stats) = refresh_test(
            &Corpus::checkout(root.path()),
            cache.path(),
            Config::default(),
        )
        .unwrap();
        assert_eq!(stats.skipped, 1, "the symlink is counted");
        assert_eq!(stats.rebuilt, 1);
        assert!(index
            .chunks
            .iter()
            .all(|chunk| !chunk.content.contains("OUTSIDE_MARKER")));
        let _ = fs::remove_file(path);
    }
}
