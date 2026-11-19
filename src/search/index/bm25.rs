//! Lexical index: BM25 over interned terms, and the flat form it is stored in.
//!
//! Terms are interned to numeric ids, so indexing a repository does not create
//! one heap `String` per token, and the index can be written as grouped postings
//! instead of a dictionary. What a token *is* lives in [`tokenize`], which is the
//! half that is measured and hashed into the snapshot's identity.

mod tokenize;

pub use tokenize::{tokenize, tokenize_with_emphasis, DEFAULT_PLAIN_EMPHASIS};

use std::collections::HashMap;

/// BM25 length normalization. Swept: 0.5 -> MRR 0.671, 0.75 -> 0.679,
/// **0.9 -> 0.687** (0.703 together with the default emphasis).
pub const DEFAULT_B: f32 = 0.9;

/// BM25 parameters. Defaults were swept against the neutral benchmark
/// (`b` 0.75 -> 0.9 and a plain-identifier emphasis of 2 -> 3 each added five
/// and two top-1 answers across 129 judgments, at a cost of one query each
/// across the 55 hand-built ones). `ONESEARCH_BM25_K1`, `ONESEARCH_BM25_B`,
/// `ONESEARCH_PLAIN_EMPHASIS` and `ONESEARCH_QUERY_TF` override them.
#[derive(Debug, Clone, Copy)]
pub struct Bm25Params {
    pub k1: f32,
    pub b: f32,
    pub query_tf: bool,
    /// Times a plain identifier is counted; see `split_word`.
    pub plain_emphasis: usize,
}

impl Default for Bm25Params {
    fn default() -> Self {
        Self {
            k1: 1.2,
            b: DEFAULT_B,
            // Re-measured under the current defaults: weighting query terms by
            // their frequency now helps (MRR 0.703 -> 0.711 alone).
            query_tf: true,
            plain_emphasis: DEFAULT_PLAIN_EMPHASIS,
        }
    }
}

/// A flat, storable copy of a [`Bm25Index`]: no nested vectors and no hash map,
/// so writing it is a pass and reading it is one allocation per term instead of
/// a full re-tokenization of the corpus.
#[derive(Debug, Default, Clone)]
pub struct Bm25Snapshot {
    /// Term text by id.
    pub terms: Vec<String>,
    /// `starts[i]..starts[i + 1]` is term `i`'s range in `postings`.
    pub starts: Vec<u32>,
    /// Document id and term frequency, grouped by term.
    pub postings: Vec<(u32, u32)>,
    pub lengths: Vec<u32>,
    pub total_length: u64,
}

#[derive(Default)]
pub struct Bm25Index {
    /// Interned terms: a term's id indexes `postings`.
    terms: HashMap<String, u32>,
    /// Term id -> (document id, term frequency).
    postings: Vec<Vec<(u32, u32)>>,
    lengths: Vec<u32>,
    total_length: u64,
    params: Option<Bm25Params>,
    /// Reused between documents so indexing does not allocate per chunk.
    scratch_ids: Vec<u32>,
    scratch_counts: HashMap<u32, u32>,
}

impl Bm25Index {
    pub fn with_params(params: Bm25Params) -> Self {
        Self {
            params: Some(params),
            ..Self::default()
        }
    }

    fn params(&self) -> Bm25Params {
        self.params.unwrap_or_default()
    }

    pub fn add(&mut self, id: usize, content: &str) {
        assert_eq!(id, self.lengths.len());
        let params_emphasis = self.params().plain_emphasis;
        let mut ids = std::mem::take(&mut self.scratch_ids);
        let mut counts = std::mem::take(&mut self.scratch_counts);
        ids.clear();
        counts.clear();

        {
            // Destructuring keeps the closure's borrows disjoint.
            let Bm25Index {
                terms, postings, ..
            } = self;
            tokenize_with_emphasis(content, params_emphasis, &mut |token| {
                let term = match terms.get(token) {
                    Some(term) => *term,
                    None => {
                        let term = postings.len() as u32;
                        terms.insert(token.to_owned(), term);
                        postings.push(Vec::new());
                        term
                    }
                };
                ids.push(term);
                *counts.entry(term).or_insert(0) += 1;
            });
        }

        let document = id as u32;
        for (term, frequency) in counts.iter() {
            self.postings[*term as usize].push((document, *frequency));
        }
        self.lengths.push(ids.len() as u32);
        self.total_length += ids.len() as u64;
        self.scratch_ids = ids;
        self.scratch_counts = counts;
    }

    /// The index flattened for storage: term text by id, one posting range per
    /// term, and the lengths BM25 scores with. Term ids are dense and assigned
    /// in insertion order, so this is one pass with no lookups.
    pub fn snapshot(&self) -> Bm25Snapshot {
        let mut terms = vec![String::new(); self.postings.len()];
        for (term, id) in &self.terms {
            terms[*id as usize] = term.clone();
        }
        let mut starts = Vec::with_capacity(self.postings.len() + 1);
        let mut postings = Vec::with_capacity(self.postings.iter().map(Vec::len).sum());
        starts.push(0);
        for list in &self.postings {
            postings.extend_from_slice(list);
            starts.push(postings.len() as u32);
        }
        Bm25Snapshot {
            terms,
            starts,
            postings,
            lengths: self.lengths.clone(),
            total_length: self.total_length,
        }
    }

    /// Merge indexes built on separate threads into one.
    ///
    /// Each part numbered its own documents from zero (that is what `add`
    /// asserts), so document ids are offset by the documents before it, and term
    /// ids are remapped into one dictionary. Term ids are assigned in the order
    /// the parts were built, and within a part by local id, so the merged index
    /// is identical whichever thread finished first — otherwise the snapshot
    /// bytes would change between identical runs.
    ///
    /// Parts must be given in document order. `None` means the parts do not
    /// agree on their own shape, which the caller answers by building serially.
    pub fn merge(parts: Vec<Self>, params: Bm25Params) -> Option<Self> {
        let mut merged = Self::with_params(params);
        let mut remap: Vec<u32> = Vec::new();
        for part in parts {
            let Self {
                terms,
                postings,
                lengths,
                total_length,
                ..
            } = part;
            let offset = merged.lengths.len() as u32;
            if terms.len() != postings.len() {
                return None;
            }
            // Interning order decides ids, so walk the part's terms by local id
            // rather than by the hash map's iteration order.
            let mut ordered: Vec<(u32, String)> =
                terms.into_iter().map(|(term, id)| (id, term)).collect();
            ordered.sort_unstable_by_key(|(id, _)| *id);
            remap.clear();
            remap.resize(ordered.len(), 0);
            for (local, term) in ordered {
                let next = merged.terms.len() as u32;
                let global = *merged.terms.entry(term).or_insert(next);
                if global as usize == merged.postings.len() {
                    merged.postings.push(Vec::new());
                }
                remap[local as usize] = global;
            }
            for (local, list) in postings.into_iter().enumerate() {
                let target = &mut merged.postings[remap[local] as usize];
                target.extend(
                    list.into_iter()
                        .map(|(document, frequency)| (document + offset, frequency)),
                );
            }
            merged.lengths.extend_from_slice(&lengths);
            merged.total_length += total_length;
        }
        Some(merged)
    }

    /// Rebuild from a stored snapshot, or `None` when it cannot be trusted.
    ///
    /// `None` is not a failure: the caller re-tokenizes the chunks instead, and
    /// a snapshot whose postings disagree with its own counts is repaired by
    /// being rebuilt, not by stopping the search. The checks below are what a
    /// checksum cannot do — prove the bytes mean what they say.
    pub fn restore(snapshot: Bm25Snapshot, params: Bm25Params) -> Option<Self> {
        let Bm25Snapshot {
            terms,
            starts,
            postings,
            lengths,
            total_length,
        } = snapshot;
        if starts.len() != terms.len() + 1 {
            return None;
        }
        if starts.last().copied().unwrap_or(0) as usize != postings.len() {
            return None;
        }
        if starts.windows(2).any(|pair| pair[0] > pair[1]) {
            return None;
        }
        // `search` indexes `lengths` by the document id in a posting, so an id
        // past the end is a panic waiting for the first query. A checksum proves
        // the bytes were not corrupted; it says nothing about what they mean.
        if postings
            .iter()
            .any(|(document, _)| *document as usize >= lengths.len())
        {
            return None;
        }
        let mut term_ids = HashMap::with_capacity(terms.len());
        for (id, term) in terms.iter().enumerate() {
            term_ids.insert(term.clone(), id as u32);
        }
        let mut lists = Vec::with_capacity(terms.len());
        for window in starts.windows(2) {
            let (start, end) = (window[0] as usize, window[1] as usize);
            lists.push(postings[start..end].to_vec());
        }
        Some(Self {
            terms: term_ids,
            postings: lists,
            lengths,
            total_length,
            params: Some(params),
            ..Self::default()
        })
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<(usize, f32)> {
        if self.lengths.is_empty() || limit == 0 {
            return vec![];
        }
        let params = self.params();
        // Query terms are scored in term-id order, not in a hash map's
        // iteration order. f32 addition is order dependent, so summing in map
        // order left the last bits of a score — and therefore the order of two
        // near-equal results — varying between runs of the same binary. The
        // baseline is a frozen rank, so the arithmetic has to be reproducible.
        let mut query_terms: Vec<(u32, f32)> = Vec::new();
        tokenize_with_emphasis(query, params.plain_emphasis, &mut |token| {
            let Some(term) = self.terms.get(token).copied() else {
                return;
            };
            match query_terms.binary_search_by_key(&term, |(id, _)| *id) {
                Ok(at) => {
                    // A repeated query term counts again only when query
                    // frequency is on; either way it is one entry, not two.
                    if params.query_tf {
                        query_terms[at].1 += 1.0;
                    }
                }
                Err(at) => query_terms.insert(at, (term, 1.0)),
            }
        });

        let documents = self.lengths.len() as f32;
        let average = (self.total_length as f32 / documents).max(1.0);
        let mut scores: HashMap<usize, f32> = HashMap::new();
        for (term, query_weight) in query_terms {
            let postings = &self.postings[term as usize];
            if postings.is_empty() {
                continue;
            }
            let document_frequency = postings.len() as f32;
            let idf =
                (1.0 + (documents - document_frequency + 0.5) / (document_frequency + 0.5)).ln();
            for &(document, frequency) in postings {
                let tf = frequency as f32;
                let length = self.lengths[document as usize] as f32;
                let norm = params.k1 * (1.0 - params.b + params.b * length / average);
                *scores.entry(document as usize).or_default() +=
                    query_weight * idf * tf / (norm + tf);
            }
        }
        let mut results: Vec<(usize, f32)> = scores.into_iter().collect();
        results.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        results.truncate(limit);
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stored form must answer exactly like the index it came from; a
    /// misaligned document id would show up here as a different score.
    #[test]
    fn a_restored_index_answers_identically() {
        let mut index = Bm25Index::default();
        for (id, text) in [
            "fn to_camel(snake: &str) -> String",
            "pub struct SwitcherModelApi",
            "convert a snake_case name to camelCase",
        ]
        .iter()
        .enumerate()
        {
            index.add(id, text);
        }
        let restored = Bm25Index::restore(index.snapshot(), Bm25Params::default()).unwrap();
        for query in ["to_camel", "camel", "SwitcherModel", "nothinghere"] {
            assert_eq!(index.search(query, 5), restored.search(query, 5), "{query}");
        }
    }

    /// Parts built on separate threads must answer exactly like one serial
    /// build. Term ids are assigned in a different order after a merge, so this
    /// is checking that nothing depends on them.
    #[test]
    fn merged_parts_answer_like_a_serial_build() {
        let texts = [
            "fn to_camel(snake: &str) -> String",
            "pub struct SwitcherModelApi",
            "convert a snake_case name to camelCase",
            "fn to_snake(camel: &str) -> String",
            "impl Model for SwitcherModelApi",
            "let camel_case = to_camel(input);",
        ];
        let mut serial = Bm25Index::default();
        for (id, text) in texts.iter().enumerate() {
            serial.add(id, text);
        }
        let mut first = Bm25Index::default();
        let mut second = Bm25Index::default();
        for (offset, text) in texts[..3].iter().enumerate() {
            first.add(offset, text);
        }
        for (offset, text) in texts[3..].iter().enumerate() {
            second.add(offset, text);
        }
        let merged = Bm25Index::merge(vec![first, second], Bm25Params::default()).unwrap();
        for query in ["to_camel", "camel", "Model", "snake_case", "nothinghere"] {
            let expected = serial.search(query, 6);
            let actual = merged.search(query, 6);
            // Same documents in the same order. The scores are compared with a
            // tolerance because query terms are summed in hash-map order, so the
            // last bit is not stable between any two builds — serial included.
            assert_eq!(
                expected.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                actual.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                "{query}"
            );
            for ((_, want), (_, got)) in expected.iter().zip(&actual) {
                assert!((want - got).abs() < 1e-5, "{query}: {want} vs {got}");
            }
        }
    }

    #[test]
    fn a_malformed_snapshot_is_refused() {
        let mut snapshot = Bm25Index::default().snapshot();
        snapshot.starts = vec![0, 3];
        assert!(Bm25Index::restore(snapshot, Bm25Params::default()).is_none());

        // A posting that names a document with no length would panic `search`
        // on `self.lengths[document]`, so it is refused when the snapshot is
        // read rather than when it is queried.
        let mut index = Bm25Index::default();
        index.add(0, "alpha beta");
        let mut snapshot = index.snapshot();
        snapshot.postings[0].0 = 7;
        assert!(Bm25Index::restore(snapshot, Bm25Params::default()).is_none());
    }

    #[test]
    fn a_query_scores_identically_every_time_it_is_asked() {
        // Query terms are summed in f32, and f32 addition is order dependent.
        // Summing in a hash map's iteration order made the last bit of a score
        // depend on the map's per-instance seed, so two calls in one process
        // could disagree — and a rank decided by that bit would flip between
        // runs of a frozen baseline.
        let mut index = Bm25Index::default();
        for (id, text) in [
            "fn load_messages(path: &str) -> usize",
            "pub struct ToolRegistry",
            "convert a snake_case name to camelCase",
            "fn search(query: &str) -> Result",
            "how are messages loaded from the log",
        ]
        .iter()
        .enumerate()
        {
            index.add(id, text);
        }
        let first: Vec<(usize, u32)> = index
            .search("how are messages loaded", 5)
            .iter()
            .map(|(id, score)| (*id, score.to_bits()))
            .collect();
        for _ in 0..50 {
            let again: Vec<(usize, u32)> = index
                .search("how are messages loaded", 5)
                .iter()
                .map(|(id, score)| (*id, score.to_bits()))
                .collect();
            assert_eq!(first, again, "the same query must score bit-identically");
        }
    }

    #[test]
    fn lexical_ranks() {
        let mut index = Bm25Index::default();
        index.add(0, "fn getUserName() {}");
        index.add(1, "fn unrelated() {}");
        assert_eq!(index.search("get user name", 2)[0].0, 0);
        assert!(index.search("", 2).is_empty());
        // Query term frequency is on by default, so repeating a term counts.
        assert!(index.search("user user", 2)[0].1 > index.search("user", 2)[0].1);
        // With it off, repetition changes nothing.
        let mut once = Bm25Index::with_params(Bm25Params {
            query_tf: false,
            ..Bm25Params::default()
        });
        once.add(0, "fn getUserName() {}");
        once.add(1, "fn unrelated() {}");
        assert_eq!(once.search("user user", 2), once.search("user", 2));
        assert_eq!(once.search("get user name", 2)[0].0, 0);
    }

    #[test]
    fn terms_are_interned_once() {
        let mut index = Bm25Index::default();
        index.add(0, "alpha alpha beta");
        index.add(1, "alpha");
        assert_eq!(index.terms.len(), 2);
        assert_eq!(index.postings.len(), 2);
        // "alpha" has no separator or case boundary, so its identifier is
        // counted `DEFAULT_PLAIN_EMPHASIS` times; "beta" likewise.
        assert_eq!(index.lengths, vec![9, 3]);
        assert_eq!(index.search("alpha", 1).len(), 1);
    }
}
