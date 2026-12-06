//! The RRF constant, and symbol-versus-question classification.

pub mod anchors;
pub mod boosting;
pub mod fusion;
pub mod penalties;

/// The reciprocal-rank-fusion constant every list is merged with:
/// `weight / (RRF_K + rank)`, ranks being 1-based.
///
/// It is used twice — merging the code-anchor sub-queries into one lexical list
/// in [`anchors::merge`], and scoring the candidates [`fusion`] ranks — so both
/// speak the same scale. 60 is the value from the original RRF paper and was
/// never re-swept, so treat it as a fixed scale rather than a tuned parameter: it
/// decides how quickly a deep rank stops contributing. It is a named constant
/// because `--explain` prints the resulting contributions, and a reader comparing
/// them needs the same number the code uses. `docs/mental-model.md` states it,
/// and `./project-map/generate --check` checks the two agree.
pub const RRF_K: f32 = 60.0;

/// What kind of query this is. Decided once, then used for every ranking
/// choice, so the three cannot disagree.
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
/// then decided things at once, and those names got the shallow candidate
/// pool of a symbol query with the treatment of a question: the worst of both.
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
    /// as questions for the ranking while still being treated as symbols for the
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
}
