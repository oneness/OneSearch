use crate::search::types::Chunk;

/// For an explicit identifier query, consider declarations throughout the
/// index, even when they did not reach the semantic/lexical candidate cutoff.
/// Do not apply this to natural-language questions: otherwise short function
/// names embedded in a sentence can overwhelm normal retrieval.
pub fn exact_symbol_query(query: &str) -> Option<String> {
    let query = query.trim();
    if query.is_empty()
        || !query.chars().all(|c| c.is_alphanumeric() || c == '_')
        || !query.chars().next()?.is_alphabetic() && !query.starts_with('_')
    {
        return None;
    }
    Some(normalize_identifier(query))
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
        let words: Vec<_> = line.split_whitespace().collect();
        for pair in words.windows(2) {
            // Lisp-family declarations are parenthesised: `(defmacro name`.
            if !matches!(
                pair[0].trim_start_matches('('),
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
            if !name.is_empty() && name == target {
                // Several modules may declare the same name (a public API and a
                // private twin). Prefer the exported one, which is what a symbol
                // lookup is normally after.
                let exported = line.contains("pub ") || line.trim_start().starts_with("export ");
                return if exported { 3.0 } else { 2.0 };
            }
        }
    }
    1.0
}

/// Whether a path is source code we can call a declaration in. Documentation and
/// configuration mention identifiers inside code fences and examples, and
/// boosting those lets prose outrank the implementation it describes.
pub fn is_source_file(file_path: &str, source_type: crate::search::types::SourceType) -> bool {
    if source_type != crate::search::types::SourceType::Code {
        return false;
    }
    matches!(
        std::path::Path::new(file_path)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or(""),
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
