//! Lexical index: identifier-aware tokenization plus an in-memory BM25.
//!
//! Tokens are produced without allocating for words that are already lowercase
//! ASCII (the common case in this corpus) and are interned to numeric ids, so
//! indexing a repository does not create one heap `String` per token.

use std::collections::{HashMap, HashSet};

/// Emit each token of `input`, lowercased, in the same order and with the same
/// content as [`tokenize`]. `emit` must not retain the slice it is given.
///
/// An identifier is emitted whole and again split into its `snake_case` and
/// `camelCase` components. A word with no separator or case boundary therefore
/// contributes its identifier **twice** — deliberate emphasis on whole-word
/// matches, not an oversight: measured on the neutral benchmark, removing it
/// costs MRR (0.679 -> 0.651) and one top-1 answer. Re-tune BM25 together with
/// any change to this.
pub fn tokenize_into(input: &str, emit: &mut impl FnMut(&str)) {
    tokenize_with_emphasis(input, DEFAULT_PLAIN_EMPHASIS, emit)
}

/// How many times a plain identifier is counted, so a whole-word match weighs
/// more than a component match. Swept: 1 -> MRR 0.651, 2 -> 0.679,
/// **3 -> 0.699**, 4 -> 0.695, 5 -> 0.688 on the neutral benchmark.
pub const DEFAULT_PLAIN_EMPHASIS: usize = 3;

/// BM25 length normalization. Swept: 0.5 -> MRR 0.671, 0.75 -> 0.679,
/// **0.9 -> 0.687** (0.703 together with the default emphasis).
pub const DEFAULT_B: f32 = 0.9;

pub fn tokenize_with_emphasis(input: &str, emphasis: usize, emit: &mut impl FnMut(&str)) {
    let mut word = String::new();
    let mut lower = String::new();
    for character in input.chars().chain(std::iter::once(' ')) {
        if character.is_alphanumeric() || character == '_' {
            word.push(character);
            continue;
        }
        if word.is_empty() {
            continue;
        }
        split_word(&word, emphasis.max(1), &mut lower, emit);
        word.clear();
    }
}

/// The tokenized form of `input`. Kept for callers that need the tokens
/// themselves; indexing uses [`tokenize_into`] to avoid allocating.
pub fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    tokenize_into(input, &mut |token| tokens.push(token.to_owned()));
    tokens
}

fn emit_lowercase(token: &str, lower: &mut String, emit: &mut impl FnMut(&str)) {
    if !token.bytes().any(|byte| byte.is_ascii_uppercase()) {
        emit(token);
        return;
    }
    lower.clear();
    lower.extend(token.chars().flat_map(char::to_lowercase));
    emit(lower);
}

/// Whether `word` contains a lower-to-upper (or acronym-end) transition, which
/// is what makes camel-case splitting meaningful.
fn has_case_boundary(word: &str) -> bool {
    if word.is_ascii() {
        let bytes = word.as_bytes();
        return (1..bytes.len()).any(|index| {
            let current = bytes[index];
            let previous = bytes[index - 1];
            (current.is_ascii_uppercase() && previous.is_ascii_lowercase())
                || (bytes
                    .get(index + 1)
                    .is_some_and(|next| next.is_ascii_lowercase())
                    && current.is_ascii_uppercase()
                    && previous.is_ascii_uppercase())
        });
    }
    let characters: Vec<char> = word.chars().collect();
    (1..characters.len()).any(|index| {
        let current = characters[index];
        let previous = characters[index - 1];
        (current.is_uppercase() && previous.is_lowercase())
            || (characters
                .get(index + 1)
                .is_some_and(|next| next.is_lowercase())
                && current.is_uppercase()
                && previous.is_uppercase())
    })
}

/// A word with no separator and no case boundary has no components of its own,
/// so its identifier is counted `emphasis` times instead of once (see
/// `DEFAULT_PLAIN_EMPHASIS`).
fn split_word(word: &str, emphasis: usize, lower: &mut String, emit: &mut impl FnMut(&str)) {
    if !word.contains('_') && !has_case_boundary(word) {
        for _ in 0..emphasis {
            emit_lowercase(word, lower, emit);
        }
        return;
    }
    emit_lowercase(word, lower, emit);
    for part in word.split('_').filter(|part| !part.is_empty()) {
        if part.is_ascii() {
            split_camel_ascii(part, lower, emit);
        } else {
            split_camel_unicode(part, lower, emit);
        }
    }
}

fn split_camel_ascii(part: &str, lower: &mut String, emit: &mut impl FnMut(&str)) {
    let bytes = part.as_bytes();
    let mut start = 0;
    for index in 1..bytes.len() {
        let current = bytes[index];
        let previous = bytes[index - 1];
        let next = bytes.get(index + 1).copied();
        // Split before a lower-to-upper transition ("getUser"), and before the
        // last capital of a run that ends a word ("HTTPResponse" -> HTTP |
        // Response).
        let boundary = (current.is_ascii_uppercase() && previous.is_ascii_lowercase())
            || (next.is_some_and(|next| next.is_ascii_lowercase())
                && current.is_ascii_uppercase()
                && previous.is_ascii_uppercase());
        if boundary {
            emit_lowercase(&part[start..index], lower, emit);
            start = index;
        }
    }
    emit_lowercase(&part[start..], lower, emit);
}

fn split_camel_unicode(part: &str, lower: &mut String, emit: &mut impl FnMut(&str)) {
    let characters: Vec<char> = part.chars().collect();
    let mut start = 0;
    for index in 1..characters.len() {
        let current = characters[index];
        let previous = characters[index - 1];
        let next = characters.get(index + 1).copied();
        let boundary = (current.is_uppercase() && previous.is_lowercase())
            || (next.is_some_and(|next| next.is_lowercase())
                && current.is_uppercase()
                && previous.is_uppercase());
        if boundary {
            let token: String = characters[start..index].iter().collect();
            emit_lowercase(&token, lower, emit);
            start = index;
        }
    }
    let token: String = characters[start..].iter().collect();
    emit_lowercase(&token, lower, emit);
}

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

    pub fn search(&self, query: &str, limit: usize) -> Vec<(usize, f32)> {
        if self.lengths.is_empty() || limit == 0 {
            return vec![];
        }
        let params = self.params();
        let mut query_terms: HashMap<u32, f32> = HashMap::new();
        tokenize_with_emphasis(query, params.plain_emphasis, &mut |token| {
            if let Some(term) = self.terms.get(token) {
                let entry = query_terms.entry(*term).or_insert(0.0);
                *entry += if params.query_tf { 1.0 } else { 0.0 };
            }
        });
        if !params.query_tf {
            for weight in query_terms.values_mut() {
                *weight = 1.0;
            }
            // A query term seen more than once must still count once.
            let unique: HashSet<u32> = query_terms.keys().copied().collect();
            query_terms.retain(|term, _| unique.contains(term));
        }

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

    #[test]
    fn identifiers() {
        for (input, expected) in [
            ("camelCase", "camel"),
            ("HTTPResponse", "http"),
            ("CONSTANT_CASE", "constant"),
            ("snake_case", "snake"),
        ] {
            assert!(tokenize(input).contains(&expected.to_string()), "{input}");
        }
    }

    #[test]
    fn emphasis_changes_only_plain_identifiers() {
        let plain = |emphasis| {
            let mut tokens = Vec::new();
            tokenize_with_emphasis("alpha", emphasis, &mut |token| {
                tokens.push(token.to_owned())
            });
            tokens
        };
        assert_eq!(plain(1), vec!["alpha"]);
        assert_eq!(plain(3), vec!["alpha", "alpha", "alpha"]);
        // A compound identifier is unaffected: it has real components.
        let mut compound = Vec::new();
        tokenize_with_emphasis("get_user", 3, &mut |token| compound.push(token.to_owned()));
        assert_eq!(compound, vec!["get_user", "get", "user"]);
    }

    #[test]
    fn tokenize_into_matches_tokenize() {
        for input in [
            "fn getUserName_httpResponseCode() {}",
            "CONSTANT_CASE and PascalCase and camelCase and snake_case",
            "École MÜNCHEN naïve",
            "a_1 __ b2",
            "  ",
            "",
        ] {
            let mut collected = Vec::new();
            tokenize_into(input, &mut |token| collected.push(token.to_owned()));
            assert_eq!(collected, tokenize(input), "{input:?}");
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
