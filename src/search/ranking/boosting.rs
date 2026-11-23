//! The exact-symbol scan, the definition boost, and the name-match boost.

use crate::search::chunking::is_comment_line;
use crate::search::index::bm25;
use crate::search::types::{Chunk, SourceType};

/// The identifier a symbol query names, or `None` when the query is not a bare
/// identifier at all.
///
/// Accepted: one token of letters, digits and underscores (`ToolRegistry`,
/// `refresh`, `_private`), or a chain of them joined by `::`, `.` or `->`
/// (`Client::new`), whose target is the last segment — the same qualifier drop
/// [`definition_multiplier`] makes. A query with a space in it is a question:
/// applying the declaration preference to a sentence lets short function names
/// overwhelm normal retrieval.
pub fn symbol_target(query: &str) -> Option<String> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    for separator in ["::", "->", "."] {
        if query.contains(separator) {
            let mut last = None;
            for part in query.split(separator) {
                // A leading or trailing separator leaves an empty segment, which
                // is not a qualified name.
                if !is_identifier(part) {
                    return None;
                }
                last = Some(part);
            }
            return last.map(normalize_identifier);
        }
    }
    is_identifier(query).then(|| normalize_identifier(query))
}

/// An identifier: letters, digits and underscores, not starting with a digit.
fn is_identifier(text: &str) -> bool {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => {
            (first.is_alphabetic() || first == '_')
                && characters.all(|c| c.is_alphanumeric() || c == '_')
        }
        None => false,
    }
}

fn normalize_identifier(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Boost a chunk that *declares* the queried identifier.
///
/// The comparison is case sensitive on the identifier itself: `tool_result`
/// (a test helper function) is not a definition of `ToolResult` (the type), and
/// a case-insensitive match let such helpers outrank the real declaration.
/// Namespace qualifiers are dropped, so `Client::new` looks for `new`.
///
/// Comment lines are skipped. The chunker keeps a declaration's documentation in
/// the declaration's own chunk, so the comments are right there — and a comment
/// that *mentions* a declaration (`/// Wraps fn load_messages for the tests.`)
/// was read as one. That mattered more than the multiplier: for a symbol query
/// the declaration scan admits every chunk above 1.0 as an exact definition, so
/// prose about an identifier competed at first-rank weight for the answer.
pub fn definition_multiplier(query: &str, chunk: &Chunk) -> f32 {
    if !is_source_file(&chunk.file_path, chunk.source_type) {
        return 1.0;
    }
    let target = query
        .trim()
        .rsplit([':', '.', '>', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if target.is_empty() {
        return 1.0;
    }
    for line in chunk.content.lines() {
        if is_comment_line(line) {
            continue;
        }
        let Some(name) = declaration_name(line) else {
            continue;
        };
        if name == target {
            // Several modules may declare the same name (a public API and a
            // private twin). Prefer the exported one, which is what a symbol
            // lookup is normally after.
            let exported = line.contains("pub ") || line.trim_start().starts_with("export ");
            return if exported { 3.0 } else { 2.0 };
        }
    }
    1.0
}

/// The identifier a declaration line introduces, if it is one.
fn declaration_name(line: &str) -> Option<&str> {
    declaration(line).map(|(_, name)| name)
}

/// The keyword and identifier a declaration line introduces, if it is one.
fn declaration(line: &str) -> Option<(&str, &str)> {
    let words: Vec<_> = line.split_whitespace().collect();
    for pair in words.windows(2) {
        // Lisp-family declarations are parenthesised: `(defmacro name`.
        let keyword = pair[0].trim_start_matches('(');
        if !matches!(
            keyword,
            "fn" | "def" | "class" | "struct" | "trait" | "interface" | "function" | "enum"
                // Elisp
                | "defmacro" | "defun" | "defvar" | "defcustom"
                // Swift
                | "func" | "protocol" | "extension" | "actor"
        ) {
            continue;
        }
        let name = pair[1]
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '/' | '-'))
            .next()
            .unwrap_or("");
        if !name.is_empty() {
            return Some((keyword, name));
        }
    }
    None
}

/// Whether a declaration keyword introduces something callable, as opposed to a
/// type, an extension or a variable.
fn is_callable(keyword: &str) -> bool {
    matches!(
        keyword,
        "fn" | "def" | "function" | "func" | "defmacro" | "defun"
    )
}

/// Words that carry no topic, so a match on one is not evidence.
const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "how",
    "i", "in", "is", "it", "of", "on", "or", "that", "the", "this", "to", "was", "we", "what",
    "when", "where", "which", "who", "why", "with", "you",
];

/// Topic terms of a natural-language question, lowercased and de-duplicated.
fn content_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .filter(|word| !STOPWORDS.contains(&word.as_str()))
        .collect();
    terms.sort();
    terms.dedup();
    terms
}

/// Boost a chunk whose *own definition name* already says what the question
/// asks about.
///
/// A natural-language question gets no credit today for naming the thing it is
/// looking for: "how does semantic search work" matches a docstring-heavy
/// neighbour better than `_search_semantic`, because the docstring repeats the
/// question's words while the function name only contains two of them. This
/// rewards the name.
///
/// It needs at least two topic terms to fire, so a single common word
/// (`search`, `load`) cannot lift a chunk on its own.
pub fn name_match_multiplier(query: &str, chunk: &Chunk) -> f32 {
    if !is_source_file(&chunk.file_path, chunk.source_type) {
        return 1.0;
    }
    let terms = content_terms(query);
    if terms.len() < 2 {
        return 1.0;
    }
    // The chunk's *first* declaration answers for it, and a comment that names
    // one is not it. Credit was tried for the best match among all of them and
    // measured worse: a chunk that happens to contain a later declaration — a
    // `test_...` function, most often — then lends its name to code that has
    // nothing to do with the question.
    let Some((keyword, name)) = chunk
        .content
        .lines()
        .filter(|line| !is_comment_line(line))
        .find_map(declaration)
    else {
        return 1.0;
    };
    if !is_callable(keyword) {
        return 1.0;
    }
    let matched = matched_terms(&terms, name);
    if matched < 2 {
        return 1.0;
    }
    1.0 + 0.25 * (matched as f32 / terms.len() as f32)
}

/// How many of the question's topic terms a declaration name carries.
fn matched_terms(terms: &[String], name: &str) -> usize {
    let mut components = bm25::tokenize(name);
    components.sort_unstable();
    components.dedup();
    terms
        .iter()
        .filter(|term| {
            components
                .iter()
                .any(|component| shares_stem(term, component))
        })
        .count()
}

/// Whether a question's word and a name's component are the same word.
///
/// A question says "formatted" where the declaration says `format`, and an exact
/// compare gave the function that formats a row no credit while a type whose
/// name happened to share two exact nouns took it. One is a prefix of the other,
/// but only above three characters: `load`/`loaded` and `format`/`formatted`
/// match, `get`/`getter` and `con`/`config` do not. This is a prefix rule, not a
/// stemmer — `parse`/`parsing` still do not match, and a rule that guessed at
/// suffixes would start finding matches that are not words.
fn shares_stem(term: &str, component: &str) -> bool {
    const MIN: usize = 4;
    if term == component {
        return true;
    }
    let (shorter, longer) = if term.len() <= component.len() {
        (term, component)
    } else {
        (component, term)
    };
    shorter.len() >= MIN && longer.starts_with(shorter)
}

/// Whether a path is source code we can call a declaration in. Documentation and
/// configuration mention identifiers inside code fences and examples, and
/// boosting those lets prose outrank the implementation it describes.
pub fn is_source_file(file_path: &str, source_type: SourceType) -> bool {
    if source_type != SourceType::Code {
        return false;
    }
    matches!(
        std::path::Path::new(file_path)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "rs" | "py"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "go"
            | "java"
            | "kt"
            | "swift"
            | "el"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "cs"
            | "rb"
            | "php"
            | "scala"
            | "sh"
            | "bash"
    )
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use crate::search::types::SourceType;

    fn chunk_of(path: &str, content: &str) -> Chunk {
        chunk(path, content)
    }

    fn chunk(path: &str, content: &str) -> Chunk {
        Chunk {
            file_path: path.into(),
            source_type: SourceType::Code,
            content: content.into(),
            start_line: 1,
            end_line: 2,
            language: Some("py".into()),
            is_test: false,
        }
    }

    #[test]
    fn a_comment_that_mentions_a_name_is_not_its_declaration() {
        // The chunker keeps a declaration's documentation in its own chunk, so a
        // comment naming another declaration is the common case. Reading it as
        // one gave prose the multiplier — and, for a symbol query, the
        // declaration scan's rank-1 admission as an exact definition.
        let mentioned = chunk(
            "src/calls.rs",
            "/// Wraps fn load_messages for the tests.\nfn wrapper() {}\n",
        );
        assert_eq!(definition_multiplier("load_messages", &mentioned), 1.0);
        // The declaration, documented by the chunker, still is one.
        let declared = chunk(
            "src/session.rs",
            "/// Loads them.\npub fn load_messages() {}\n",
        );
        assert_eq!(definition_multiplier("load_messages", &declared), 3.0);
        // The same rule for the name boost: a comment naming a callable does not
        // lend its name to the chunk's real, non-callable declaration.
        assert_eq!(
            name_match_multiplier(
                "how is a summary row formatted for the table",
                &chunk(
                    "src/report.ts",
                    "// this wraps function formatSummary for the table\nexport const WIDTH = 3;\n"
                )
            ),
            1.0
        );
    }

    #[test]
    fn a_question_naming_the_definition_is_boosted() {
        let target = chunk(
            "src/search.py",
            "def _search_semantic(query):\n    return query\n",
        );
        let multiplier = name_match_multiplier("how does semantic search works", &target);
        assert!(multiplier > 1.0, "expected a boost, got {multiplier}");

        let sibling = chunk("src/search.py", "def search(query):\n    return query\n");
        assert_eq!(
            name_match_multiplier("how does semantic search works", &sibling),
            1.0,
            "one matching topic term is not enough"
        );
    }

    /// The rule matches a shared prefix, not a stem. Both halves are pinned:
    /// the inflections that must match, and the short words that must not.
    #[test]
    fn a_word_and_its_inflection_are_the_same_word() {
        let chunk = |content: &str| chunk_of("src/reader.py", content);
        // "formatted" (question) against `formatSummary` (name).
        assert!(
            name_match_multiplier(
                "how is a summary row formatted for the table",
                &chunk("/** Formats a row. */\nexport function formatSummary(row) {\n  ...\n}")
            ) > 1.0
        );
        // "loaded" against `load_messages`.
        assert!(
            name_match_multiplier(
                "how are messages loaded from the log",
                &chunk("def load_messages(path):\n    pass\n")
            ) > 1.0
        );
        // Three characters is below the floor, so `get`/`getter` is not a match.
        assert_eq!(
            name_match_multiplier(
                "how does the get hook return a value",
                &chunk("fn getter(value: u32) {}\n")
            ),
            1.0
        );
        // A prefix rule is not a stemmer: `parse` is not a prefix of `parsing`
        // (they differ at the fifth character), so this does not match. That is
        // the deliberate limit — a suffix-stripping rule would start matching
        // words that are not the same word.
        assert_eq!(
            name_match_multiplier(
                "where is a document parsing into sections",
                &chunk("def parse(document):\n    pass\n")
            ),
            1.0
        );
        // One inflected word is still one term, and the floor is two.
        assert_eq!(
            name_match_multiplier(
                "where is a document parsed into sections",
                &chunk("def parse(document):\n    pass\n")
            ),
            1.0
        );
        // Two inflected terms do fire: `parsed` against `parse`, `sections`
        // against `sections`.
        assert!(
            name_match_multiplier(
                "how are sections parsed out of a document",
                &chunk("def parse_sections(document):\n    pass\n")
            ) > 1.0
        );
    }

    /// A type answers "what is it", not "how does it work": it must not take the
    /// boost a *callable* whose name says what the question asks.
    #[test]
    fn a_type_does_not_take_the_name_boost_from_a_function() {
        let question = "how is a summary row formatted for the table";
        let callable = chunk(
            "src/report.ts",
            "/** Formats one summary row. */\nexport function formatSummary(row) {\n  ...\n}",
        );
        let type_only = chunk(
            "src/report.ts",
            "export interface SummaryRow {\n  label: string;\n}",
        );
        let type_first = chunk(
            "src/report.ts",
            "export interface SummaryRow {\n  label: string;\n}\nexport function formatSummary(row) {\n  ...\n}",
        );
        assert!(name_match_multiplier(question, &callable) > 1.0);
        assert_eq!(name_match_multiplier(question, &type_only), 1.0);
        // The first declaration answers for the chunk, and here it is the type.
        assert_eq!(name_match_multiplier(question, &type_first), 1.0);
        // A callable-led chunk with the same names still earns it.
        let callable_first = chunk(
            "src/report.ts",
            "export function formatSummary(row) {\n  ...\n}",
        );
        assert!(name_match_multiplier(question, &callable_first) > 1.0);
    }

    #[test]
    fn one_topic_term_is_not_enough_and_docs_are_exempt() {
        let target = chunk("src/search.py", "def search_semantic(query):\n    pass\n");
        // A single-word question never boosts, even when the name matches.
        assert_eq!(name_match_multiplier("search", &target), 1.0);
        // One matching term out of two is not enough either.
        assert_eq!(
            name_match_multiplier("how does search behave", &target),
            1.0
        );
        // Both terms match, so this one does fire.
        assert!(name_match_multiplier("how does semantic search work", &target) > 1.0);
        // Documentation is not a declaration, however well its name matches.
        let docs = chunk("docs/search.md", "def search_semantic(query):\n    pass\n");
        assert_eq!(
            name_match_multiplier("how does semantic search work", &docs),
            1.0
        );
    }
}
