pub mod boosting;
pub mod penalties;

/// The reciprocal-rank-fusion constant both halves are scored with:
/// `weight / (RRF_K + rank)`, ranks being 1-based.
///
/// 60 is the value from the original RRF paper and was never re-swept, so treat
/// it as a fixed scale rather than a tuned parameter: it decides how quickly a
/// deep rank stops contributing, not how the two halves are weighted (that is
/// [`alpha`]). It is a named constant because `--explain` prints the resulting
/// contributions, and a reader comparing them needs the same number the code
/// uses. `docs/mental-model.md` states it, and `tests/mental_model.rs` checks
/// the two agree.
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

/// Whether the *whole* query is one identifier rather than a question.
///
/// Only a bare identifier counts: namespace-qualified (`Client::new`), leading
/// underscore, starting uppercase, or containing an underscore. A sentence that
/// merely mentions an acronym — "how are groq HTTP requests executed" — is a
/// question, so the test is anchored instead of being applied per word. An
/// earlier per-word version misread every acronym-bearing question.
pub fn is_symbol_query(query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() || query.split_whitespace().count() != 1 {
        return false;
    }
    let mut characters = query.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    let identifier =
        |text: &str| !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_');
    // Namespace-qualified: `a::b`, `a.b`, `a->b`.
    for separator in ["::", "->", "."] {
        if query.contains(separator) {
            return query.split(separator).all(identifier);
        }
    }
    if !identifier(query) {
        return false;
    }
    first == '_'
        || first.is_uppercase()
        // Contains an underscore or an uppercase letter after the first.
        || query.contains('_')
        || query.chars().skip(1).any(char::is_uppercase)
}

pub fn alpha(query: &str) -> f32 {
    if is_symbol_query(query) {
        ALPHA_SYMBOL
    } else {
        ALPHA_NATURAL_LANGUAGE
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
            assert!(is_symbol_query(query), "{query} should be a symbol query");
        }
    }

    #[test]
    fn sentences_mentioning_identifiers_are_natural_language() {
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
            assert!(
                !is_symbol_query(query),
                "{query:?} should not be a symbol query"
            );
        }
    }

    #[test]
    fn alpha_follows_the_query_class() {
        assert_eq!(alpha("ToolRegistry"), ALPHA_SYMBOL);
        assert_eq!(alpha("where is the config loaded"), ALPHA_NATURAL_LANGUAGE);
    }
}
