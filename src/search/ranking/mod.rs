//! The RRF constant, alpha, rank mode, and symbol-versus-question classification.

pub mod anchors;
pub mod boosting;
pub mod fusion;
pub mod penalties;

use clap::ValueEnum;

/// Which retriever supplies candidates for a query.
///
/// `hybrid` is the default and keeps both halves. `lexical` skips the query
/// embedding entirely; `semantic` skips BM25 and the exact-declaration scan.
/// The choice is a query-time strategy, not part of the snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum RankMode {
    /// Both retrievers, fused with the class-dependent blend.
    #[default]
    Hybrid,
    /// BM25 only, with the exact-definition scan. No model load or encoding.
    Lexical,
    /// Cosine only. No lexical candidates and no exact-definition admission.
    Semantic,
}

impl RankMode {
    pub fn runs_semantic(self) -> bool {
        matches!(self, Self::Hybrid | Self::Semantic)
    }

    pub fn runs_lexical(self) -> bool {
        matches!(self, Self::Hybrid | Self::Lexical)
    }
}

/// The reciprocal-rank-fusion constant both halves are scored with:
/// `weight / (RRF_K + rank)`, ranks being 1-based.
///
/// 60 is the value from the original RRF paper and was never re-swept, so treat
/// it as a fixed scale rather than a tuned parameter: it decides how quickly a
/// deep rank stops contributing, not how the two halves are weighted (that is
/// [`alpha`]). It is a named constant because `--explain` prints the resulting
/// contributions, and a reader comparing them needs the same number the code
/// uses. `docs/mental-model.md` states it, and `./project-map/generate --check`
/// checks the two agree.
pub const RRF_K: f32 = 60.0;

/// Semantic/lexical blend. Lexical retrieval is the stronger half on code —
/// most judged answers are in its top ten — so both classes lean that way;
/// the semantic share is what puts a paraphrase's answer first.
///
/// Swept on the neutral benchmark (retrieved@10 / top-1 / top-5 / MRR):
/// 1.0 -> 103/41/90/0.587, 0.7 -> 106/57/101/0.696, **0.5 -> 112/61/108/0.711**,
/// 0.4 -> 116/62/110/0.702, 0.3 -> 117/63/110/0.707, 0.0 -> 123/56/113/0.666.
/// 0.4 was taken for the natural-language case because it also improved the
/// more paraphrase-like hand-built suites (48 vs 47 acceptable answers).
pub const ALPHA_SYMBOL: f32 = 0.3;
pub const ALPHA_NATURAL_LANGUAGE: f32 = 0.4;

/// What kind of query this is. Decided once, then used for every ranking
/// choice, so the four cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryClass {
    /// A bare identifier: `ToolRegistry`, `refresh`, `Client::new`.
    Symbol,
    /// Anything else, including any query with a space in it.
    Question,
}

/// A symbol query is a bare identifier, optionally namespace-qualified
/// (`a::b`, `a.b`, `a->b`). Everything else is a question.
///
/// Casing is deliberately **not** part of the test. An earlier version also
/// required a leading underscore, a leading capital, an inner capital or an
/// underscore to call something an identifier, which read every lowercase
/// Rust, Go and C name — `refresh`, `persist`, `index` — as prose. The class
/// then decided four things at once, and those names got the shallow candidate
/// pool of a symbol query with the blend of a question: the worst of both.
/// Anchor on the shape of the whole query, not on a word inside it — a
/// per-word version misread every acronym-bearing question
/// ("how are groq HTTP requests executed").
pub fn classify(query: &str) -> QueryClass {
    if boosting::symbol_target(query).is_some() {
        QueryClass::Symbol
    } else {
        QueryClass::Question
    }
}

pub fn alpha(class: QueryClass) -> f32 {
    match class {
        QueryClass::Symbol => ALPHA_SYMBOL,
        QueryClass::Question => ALPHA_NATURAL_LANGUAGE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_identifiers_are_symbol_queries() {
        for query in [
            "ToolRegistry",
            "HTTPServer",
            "camelCase",
            "has_underscore",
            "_private",
            "Client::new",
            "std::io::Read",
            "module.field",
            "a->b",
        ] {
            assert_eq!(classify(query), QueryClass::Symbol, "{query}");
        }
    }

    /// The regression: a lowercase name is an identifier, not prose. These are
    /// ordinary declarations in Rust, Go and C, and they used to be classified
    /// as questions for the blend while still being treated as symbols for the
    /// candidate depth.
    #[test]
    fn lowercase_identifiers_are_symbol_queries() {
        for query in ["refresh", "persist", "index", "search", "load", "v2"] {
            assert_eq!(classify(query), QueryClass::Symbol, "{query}");
        }
    }

    #[test]
    fn sentences_mentioning_identifiers_are_questions() {
        for query in [
            "how are groq HTTP requests executed",
            "Tool Registry",
            "where is the config loaded",
            "search?",
            "foo()",
            "Client::new()",
            "",
            "   ",
        ] {
            assert_eq!(classify(query), QueryClass::Question, "{query:?}");
        }
    }

    #[test]
    fn alpha_follows_the_query_class() {
        assert_eq!(alpha(QueryClass::Symbol), ALPHA_SYMBOL);
        assert_eq!(alpha(QueryClass::Question), ALPHA_NATURAL_LANGUAGE);
    }
}
