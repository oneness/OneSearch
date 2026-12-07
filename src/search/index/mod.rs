//! The `SearchIndex`: add chunks, fetch candidates, search, and find related.

pub mod bm25;
pub mod code;
pub mod codec;
pub mod entry_key;
pub mod lexical;
pub mod parallel;
pub mod persist;
pub mod session;

use crate::search::{
    config::Config,
    filter::Filter,
    ranking,
    types::{Chunk, ExplainedResult, MatchType, SearchResult},
};
use crate::timing::Timer;
use anyhow::Result;
use bm25::Bm25Index;
use entry_key::EntryKey;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Whether two repository paths name the same file, treating `\\` as `/` and
/// comparing without allocating.
///
/// Shared with [`crate::search::expand`], which groups a hit's file the same
/// way: one rule for what "the same file" is, so a view cannot miss the chunks
/// the retrieval joined.
pub(crate) fn same_path(left: &str, right: &str) -> bool {
    let normal = |character: char| if character == '\\' { '/' } else { character };
    left.chars().map(normal).eq(right.chars().map(normal))
}

/// Where `add_flat` spends its time, filled only when `ONESEARCH_TIMING` is on.
/// Kept on the index so the caller can report one total instead of one line per
/// file, which on a large repository would be thousands of lines.
#[derive(Default, Clone, Copy)]
pub(crate) struct BuildTiming {
    pub staging: Duration,
    pub calls: usize,
    pub chunks: usize,
}

/// One chunk's rank in the retrieval pass, for the diagnostic that prints where
/// a judged answer sat before fusion.
pub struct CandidateRank {
    pub id: usize,
    pub lexical: usize,
}

/// The ranked candidates a query is answered from, before fusion and reranking.
/// Built in one place so the diagnostic view and the real query path cannot
/// disagree about what retrieval returned.
struct Candidates {
    lexical: Vec<(usize, f32)>,
}

pub struct SearchIndex {
    chunks: Vec<Chunk>,
    lexical: Bm25Index,
    config: Config,
    build_timing: BuildTiming,
}

impl SearchIndex {
    /// Build over a lexical index that already describes every chunk. The
    /// caller is responsible for the ordering invariant: document `i` must be
    /// chunk `i` of the index built from the same entries.
    ///
    /// There is deliberately no constructor that leaves the lexical index empty:
    /// an index whose postings disagree about which chunk is which ranks the
    /// wrong chunk, and that is not a state worth being able to build.
    pub fn new(config: Config, lexical: Bm25Index) -> Self {
        Self {
            chunks: Vec::new(),
            lexical,
            config,
            build_timing: BuildTiming::default(),
        }
    }

    /// The chunks in document-id order, matching the lexical index's document `i`.
    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }

    /// Tokenize every chunk of `files` into a lexical index, in the order they
    /// will be added, so the document ids line up with the chunk ids of the index
    /// built from the same map. The parallel split, the serial build and the
    /// path terms are in [`lexical`]; this is the named entry point the rest of
    /// the crate calls.
    pub fn build_lexical(
        files: &BTreeMap<EntryKey, codec::FileEntry>,
        config: &Config,
    ) -> Result<Bm25Index> {
        lexical::build(files, config)
    }

    /// Add chunks whose postings are already in the lexical index.
    ///
    /// The postings are the caller's, which is what [`Self::new`] means by its
    /// ordering invariant — this method appends to the chunks and nothing else,
    /// so an index whose lexical side was built elsewhere cannot drift.
    pub fn add_chunks(&mut self, chunks: Vec<Chunk>) {
        let chunk_count = chunks.len();
        let staging_started = Instant::now();
        self.chunks.extend(chunks);
        if self.config.timing {
            self.build_timing.staging += staging_started.elapsed();
            self.build_timing.calls += 1;
            self.build_timing.chunks += chunk_count;
        }
    }
    /// Where the in-memory build spent its time; zero unless timing is enabled.
    pub(crate) fn build_timing(&self) -> BuildTiming {
        self.build_timing
    }

    /// The ranked candidates a query is answered from, before fusion.
    ///
    /// `depth` is chosen by the caller — see [`Self::candidate_depth`] — so the
    /// caller's query class and the depth it implies are decided in one place.
    fn candidates(&self, query: &str, filter: Filter, depth: usize) -> Candidates {
        let allowed = |id: usize| filter.allows(&self.chunks[id]);
        let lexical = {
            let _phase = Timer::new("lexical search", self.config.timing);
            let anchors = ranking::anchors::anchors(query);
            let mut lists: Vec<Vec<(usize, f32)>> = vec![self
                .lexical
                .search(query, self.chunks.len())
                .into_iter()
                .filter(|(id, _)| allowed(*id))
                .take(depth)
                .collect()];
            for anchor in &anchors {
                let found = self
                    .lexical
                    .search(anchor, self.chunks.len())
                    .into_iter()
                    .filter(|(id, _)| allowed(*id))
                    .take(depth)
                    .collect();
                lists.push(found);
            }
            if anchors.is_empty() {
                lists.pop().unwrap_or_default()
            } else {
                ranking::anchors::merge(lists, depth)
            }
        };
        Candidates { lexical }
    }

    /// How deep the pool is searched, from the query class and the caller's
    /// request.
    ///
    /// Candidate depth is a property of the query class, not of how many results
    /// the caller asked for: otherwise the same query ranks its answers
    /// differently at `top_k=1` and `top_k=10`. Exact identifiers use a shallower
    /// pool because a deeper one promotes unrelated declarations over the target.
    ///
    /// The caller's own request is a floor, though: text output folds repeats of
    /// a file away, so asking for 20 files needs more than 20 chunks, and a pool
    /// smaller than the request silently under-delivers with no sign that
    /// anything was dropped.
    fn candidate_depth(&self, class: ranking::QueryClass, top_k: usize) -> usize {
        let floor = match class {
            ranking::QueryClass::Symbol => self.config.symbol_candidates,
            ranking::QueryClass::Question => self.config.min_candidates,
        };
        self.chunks.len().min(floor.max(top_k))
    }

    /// Raw retrieval ranks before fusion and reranking. None means the chunk
    /// was absent from the requested candidate depth, not absent from the index.
    ///
    /// This is the diagnostic view `--explain`-style tooling reads: it stops at
    /// retrieval, so every boost and the declaration admission that
    /// [`Self::search_explained`] applies are absent from it on purpose.
    pub fn candidate_ranks(&self, query: &str, filter: Filter, depth: usize) -> Vec<CandidateRank> {
        if depth == 0 || self.chunks.is_empty() {
            return Vec::new();
        }
        let candidates = self.candidates(query, filter, depth);
        let mut ranks = BTreeMap::new();
        for (rank, (id, _)) in candidates.lexical.iter().enumerate() {
            ranks.insert(*id, rank + 1);
        }
        ranks
            .into_iter()
            .map(|(id, lexical)| CandidateRank { id, lexical })
            .collect()
    }

    pub fn search(&self, query: &str, top_k: usize, filter: Filter) -> Result<Vec<SearchResult>> {
        Ok(self
            .search_explained(query, top_k, filter)?
            .into_iter()
            .map(|item| item.result)
            .collect())
    }

    /// Resolve `file_path:line` to the chunk that contains the location.
    ///
    /// A line strictly inside a chunk selects it, while a line equal to a
    /// chunk's last line is kept only as a fallback, because end-of-file
    /// declarations land on that boundary. Returns `None` when no indexed chunk
    /// spans the location.
    pub fn resolve_chunk(&self, file_path: &str, line: u32) -> Option<usize> {
        let mut fallback = None;
        for (id, chunk) in self.chunks.iter().enumerate() {
            // Compared without normalising: this used to build a `String` per
            // chunk per lookup, which on a large corpus is one allocation per
            // stored file for a single `related` call.
            if !same_path(&chunk.file_path, file_path)
                || line < chunk.start_line
                || line > chunk.end_line
            {
                continue;
            }
            if line < chunk.end_line {
                return Some(id);
            }
            if fallback.is_none() {
                fallback = Some(id);
            }
        }
        fallback
    }

    /// Chunks lexically related to the seed chunk.
    ///
    /// This is the `find_related` operation, and the seed's own text is the
    /// query: the names it declares first, then its body, whose identifiers the
    /// BM25 tokenizer splits into components. Everything that makes a chunk a
    /// neighbour — the trait it implements, the helper it calls, the phrasing
    /// its doc comment shares — is then an ordinary lexical match, which is why
    /// this needs no embedding. The corpus is the whole index, because a
    /// neighbour is not always a near rank: the callers of a rare function can
    /// sit far below the chunks that merely repeat its words.
    pub fn find_related(
        &self,
        seed: usize,
        top_k: usize,
        filter: Filter,
    ) -> Result<Vec<SearchResult>> {
        if top_k == 0 || self.chunks.is_empty() {
            return Ok(Vec::new());
        }
        anyhow::ensure!(seed < self.chunks.len(), "seed chunk {seed} is not indexed");
        let target = &self.chunks[seed];
        let mut query = String::new();
        for declaration in &target.declarations {
            query.push_str(&declaration.name);
            query.push(' ');
        }
        query.push_str(&target.content);
        // The seed is its own best match, and a neighbour in another language is
        // not a neighbour: both are rejected before the top `top_k` is taken, so
        // neither can consume one of its slots.
        let allowed = |id: usize| {
            let same_language = target
                .language
                .as_deref()
                .is_none_or(|language| self.chunks[id].language.as_deref() == Some(language));
            id != seed && filter.allows(&self.chunks[id]) && same_language
        };
        // The whole corpus is scored, not a window: the predicate selects from
        // every document, so a neighbour outside the top ranks can still be
        // returned when the chunks above it are filtered out.
        Ok(self
            .lexical
            .search(&query, self.chunks.len())
            .into_iter()
            .filter(|(id, _)| allowed(*id))
            .take(top_k)
            .map(|(id, score)| SearchResult {
                chunk: self.chunks[id].clone(),
                score,
                match_type: MatchType::Related,
            })
            .collect())
    }

    pub fn search_explained(
        &self,
        query: &str,
        top_k: usize,
        filter: Filter,
    ) -> Result<Vec<ExplainedResult>> {
        let class = ranking::classify(query);
        let depth = self.candidate_depth(class, top_k);
        self.search_with(query, class, depth, top_k, filter)
    }

    /// As [`Self::search_explained`], with an explicit candidate depth and
    /// result cap.
    ///
    /// Callers that need headroom — text output folding repeated files — pass a
    /// larger `fetch` alongside the depth, so both modes rank over the same
    /// pool while folding still has results to fold.
    pub fn search_explained_with_depth(
        &self,
        query: &str,
        fetch: usize,
        filter: Filter,
        depth: usize,
    ) -> Result<Vec<ExplainedResult>> {
        let class = ranking::classify(query);
        self.search_with(query, class, depth.max(fetch), fetch, filter)
    }

    fn search_with(
        &self,
        query: &str,
        class: ranking::QueryClass,
        depth: usize,
        top_k: usize,
        filter: Filter,
    ) -> Result<Vec<ExplainedResult>> {
        if top_k == 0 || self.chunks.is_empty() {
            return Ok(vec![]);
        }
        let candidates = self.candidates(query, filter, depth);
        Ok(ranking::fusion::fuse(
            query,
            &candidates.lexical,
            &self.chunks,
            class,
            &self.config,
            filter,
            top_k,
        ))
    }
}

#[cfg(test)]
mod related_tests {
    use super::*;
    use crate::search::types::SourceType;

    fn chunk(path: &str, start: u32, end: u32, content: &str, language: &str) -> Chunk {
        Chunk {
            content: content.into(),
            file_path: path.into(),
            source_type: SourceType::Code,
            start_line: start,
            end_line: end,
            language: Some(language.into()),
            is_test: false,
            declarations: Vec::new(),
        }
    }

    fn spanning(path: &str, start: u32, end: u32) -> Chunk {
        chunk(path, start, end, &format!("{path}:{start}-{end}"), "rs")
    }

    fn build(chunks: Vec<Chunk>) -> SearchIndex {
        super::fixtures::index_of(chunks, Config::default())
    }

    #[test]
    fn resolve_chunk_prefers_an_interior_line_and_falls_back_at_the_edge() {
        let index = build(vec![spanning("a.rs", 1, 5), spanning("a.rs", 5, 10)]);
        assert_eq!(
            index.resolve_chunk("a.rs", 3),
            Some(0),
            "interior of the first"
        );
        assert_eq!(
            index.resolve_chunk("a.rs", 5),
            Some(1),
            "shared boundary takes the later chunk"
        );
        assert_eq!(
            index.resolve_chunk("a.rs", 10),
            Some(1),
            "line == end_line is a fallback"
        );
        assert_eq!(index.resolve_chunk("a.rs", 11), None, "past the last chunk");
        assert_eq!(index.resolve_chunk("b.rs", 1), None, "unknown file");
        // A separator from the other platform names the same file, and the
        // comparison must not depend on which one was stored.
        assert_eq!(index.resolve_chunk("sub\\a.rs", 50), None, "different file");
        let mixed = build(vec![spanning("sub/a.rs", 1, 5)]);
        assert_eq!(mixed.resolve_chunk("sub\\a.rs", 3), Some(0));
        assert_eq!(mixed.resolve_chunk("sub/a.rs", 3), Some(0));
    }

    /// The seed is not its own neighbour, a neighbour in another language is not
    /// a neighbour, and the rest is ordered by how much of the seed's vocabulary
    /// they share.
    #[test]
    fn find_related_excludes_the_seed_and_respects_language() {
        let index = build(vec![
            chunk("a.rs", 1, 1, "trait Tool { fn call(&self); }", "rs"),
            chunk(
                "b.rs",
                1,
                1,
                "impl Tool for BashTool { fn call(&self) {} }",
                "rs",
            ),
            chunk("c.rs", 1, 1, "fn unrelated() {}", "rs"),
            chunk("d.py", 1, 1, "class Tool: def call(self): ...", "py"),
        ]);
        let results = index.find_related(0, 10, Filter::Code).unwrap();
        let paths: Vec<&str> = results.iter().map(|r| r.chunk.file_path.as_str()).collect();
        assert_eq!(paths, vec!["b.rs", "c.rs"], "no seed, no other language");
        assert!(results.iter().all(|r| r.match_type == MatchType::Related));
        assert!(
            results
                .windows(2)
                .all(|pair| pair[0].score >= pair[1].score),
            "scores must be descending"
        );
        // The implementation that shares the trait outranks the unrelated one.
        assert!(results[0].score > results[1].score);
    }

    #[test]
    fn find_related_respects_the_source_filter() {
        // A session seed has no language, so the language selector is inert and
        // only the source filter separates code from session neighbours.
        let seeded = |path: &str, source: SourceType| Chunk {
            content: "shared words about messages".into(),
            file_path: path.into(),
            source_type: source,
            start_line: 1,
            end_line: 1,
            language: None,
            is_test: false,
            declarations: Vec::new(),
        };
        let index = build(vec![
            seeded("day.jsonl", SourceType::Session),
            seeded("src/main.rs", SourceType::Code),
            seeded("other.jsonl", SourceType::Session),
        ]);
        // Chunks are stored in key order: code before sessions, then by path.
        let seed = index
            .chunks
            .iter()
            .position(|chunk| chunk.file_path == "day.jsonl")
            .unwrap();
        let sessions = index.find_related(seed, 10, Filter::Session).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].chunk.file_path, "other.jsonl");
        let code = index.find_related(seed, 10, Filter::Code).unwrap();
        assert_eq!(code.len(), 1);
        assert_eq!(code[0].chunk.file_path, "src/main.rs");
    }

    /// Neighbours are chunks that share a term with the seed, ranked by how much
    /// they share — a ranking, not a fixed window: a corpus with nothing in
    /// common returns nothing rather than padding `top_k` with noise.
    #[test]
    fn neighbours_are_the_chunks_that_share_a_term_with_the_seed() {
        let index = build(vec![
            chunk("a.rs", 1, 1, "zebra quixotic", "rs"),
            chunk("c.rs", 1, 1, "fn unrelated() {}", "rs"),
        ]);
        assert!(index.find_related(0, 10, Filter::Code).unwrap().is_empty());

        // `fn` is a shared term, so the chunk is a neighbour — a weak one, which
        // the score says.
        let index = build(vec![
            chunk("a.rs", 1, 1, "fn zebra() {}", "rs"),
            chunk("c.rs", 1, 1, "fn unrelated() {}", "rs"),
            chunk("e.rs", 1, 1, "fn zebra() {}", "rs"),
        ]);
        let results = index.find_related(0, 10, Filter::Code).unwrap();
        let paths: Vec<&str> = results.iter().map(|r| r.chunk.file_path.as_str()).collect();
        assert_eq!(paths, vec!["e.rs", "c.rs"], "the closer neighbour first");
        assert!(results[0].score > results[1].score);
    }

    #[test]
    fn find_related_handles_empty_and_out_of_range_seeds() {
        let index = build(vec![spanning("a.rs", 1, 1)]);
        assert!(
            index.find_related(0, 0, Filter::All).unwrap().is_empty(),
            "top_k 0"
        );
        assert!(
            index.find_related(7, 5, Filter::All).is_err(),
            "seed out of range"
        );
    }
}

#[cfg(test)]
mod path_term_tests {
    use super::*;
    use crate::search::types::SourceType;
    #[test]
    fn code_results_keep_repository_relative_paths() {
        let content = "pub fn example() {}\n";
        let chunks = crate::search::chunking::chunk(content, "src/example.rs").unwrap();
        assert_eq!(chunks[0].file_path, "src/example.rs");
    }

    /// Path terms change the lexical index and nothing else: the same chunks must
    /// come back either way. Session chunks are exempt from the term injection,
    /// because a session log has no meaningful parent directory.
    #[test]
    fn path_terms_affect_lexical_candidates_only() {
        let chunks = vec![
            Chunk {
                content: "fn execute() {}".into(),
                file_path: "src/audio/player.rs".into(),
                source_type: SourceType::Code,
                start_line: 1,
                end_line: 1,
                language: Some("rs".into()),
                is_test: false,
                declarations: Vec::new(),
            },
            Chunk {
                content: "User: talked about recording".into(),
                file_path: "day.jsonl".into(),
                source_type: SourceType::Session,
                start_line: 1,
                end_line: 1,
                language: None,
                is_test: false,
                declarations: Vec::new(),
            },
        ];
        let build = |path_terms: bool| {
            let config = Config {
                path_terms,
                ..Config::default()
            };
            super::fixtures::index_of(chunks.clone(), config)
        };
        // The chunks come back whole either way; only the postings differ. They
        // arrive in key order: code before sessions.
        let paths = |index: &SearchIndex| -> Vec<String> {
            let mut paths: Vec<String> = index
                .chunks
                .iter()
                .map(|chunk| chunk.file_path.clone())
                .collect();
            paths.sort();
            paths
        };
        let expected = vec!["day.jsonl".to_owned(), "src/audio/player.rs".to_owned()];

        let without = build(false);
        assert!(without.lexical.search("audio", 10).is_empty());
        assert_eq!(paths(&without), expected);

        let with = build(true);
        assert_eq!(
            with.lexical
                .search("audio", 10)
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![0],
            "the code chunk, found by its path terms"
        );
        // The session chunk is still not found by its directory-less path.
        assert_eq!(paths(&with), expected);
        assert!(with.lexical.search("session", 10).is_empty());
    }
}

#[cfg(test)]
mod fixtures {
    use super::*;
    use crate::search::types::SourceType;
    use std::collections::BTreeMap;

    fn key_of(chunk: &Chunk) -> EntryKey {
        match chunk.source_type {
            SourceType::Code => EntryKey::code(chunk.file_path.clone()),
            SourceType::Session => {
                EntryKey::session(std::path::Path::new(&chunk.file_path)).unwrap()
            }
        }
    }

    /// An index over `chunks`, built the way a real build builds one: the
    /// postings come from [`SearchIndex::build_lexical`], the same function
    /// `persist` calls, so a test cannot exercise a way of making an index that
    /// the shipped path never takes.
    ///
    /// Chunks are stored in **key order**, then in the order given, because that
    /// is the order a snapshot has. A test that asserts a document id is
    /// therefore asserting a position in that order, not in the list it passed.
    pub(super) fn index_of(chunks: Vec<Chunk>, config: Config) -> SearchIndex {
        let mut order: Vec<usize> = (0..chunks.len()).collect();
        order.sort_by(|left, right| {
            key_of(&chunks[*left])
                .cmp(&key_of(&chunks[*right]))
                .then(left.cmp(right))
        });
        let mut files: BTreeMap<EntryKey, codec::FileEntry> = BTreeMap::new();
        for &position in &order {
            let key = key_of(&chunks[position]);
            files
                .entry(key)
                .or_default()
                .chunks
                .push(persist::stored(chunks[position].clone()));
        }
        let lexical = SearchIndex::build_lexical(&files, &config).unwrap();
        let ordered: Vec<Chunk> = order
            .into_iter()
            .map(|position| chunks[position].clone())
            .collect();
        let mut index = SearchIndex::new(config, lexical);
        index.add_chunks(ordered);
        index
    }
}
