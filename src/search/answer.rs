//! Locate the source span a relevance judgment refers to.
//!
//! A judged line is almost never the whole answer. The answer is the
//! declaration that contains the line, plus the documentation comment attached
//! to it — a search result that returns the documented declaration together
//! with its documentation must count as a hit. Every suite (hand-built and
//! mechanically derived) uses this one rule so numbers are comparable.

use tree_sitter::{Node, Parser};

/// Languages we can resolve spans for; others fall back to the judged line.
fn language(ext: &str) -> Option<tree_sitter::Language> {
    Some(match ext {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "py" => tree_sitter_python::LANGUAGE.into(),
        "ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "js" | "mjs" | "cjs" => tree_sitter_javascript::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "swift" => tree_sitter_swift::LANGUAGE.into(),
        _ => return None,
    })
}

fn is_definition(kind: &str) -> bool {
    kind.ends_with("_item")
        || kind.ends_with("_declaration")
        || matches!(
            kind,
            "function_definition"
                | "class_definition"
                | "method_definition"
                | "lexical_declaration"
                | "variable_declaration"
                | "public_field_definition"
                | "type_definition"
                | "module"
        )
}

/// Definition node containing `line`. `innermost` picks the smallest one (a
/// method rather than its class); otherwise the largest (the whole function a
/// call site sits in).
fn enclosing<'a>(
    node: Node<'a>,
    line: usize,
    best: Option<Node<'a>>,
    innermost: bool,
) -> Option<Node<'a>> {
    let mut best = best;
    // `start_position().row` is 0-based; `line` is 1-based.
    let start = node.start_position().row + 1;
    let end = node.end_position().row + 1;
    if start <= line && line <= end && is_definition(node.kind()) {
        let replace = match best {
            None => true,
            Some(previous) => {
                let previous_len = previous.end_byte() - previous.start_byte();
                let node_len = node.end_byte() - node.start_byte();
                if innermost {
                    node_len < previous_len
                } else {
                    node_len > previous_len
                }
            }
        };
        if replace {
            best = Some(node);
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        best = enclosing(child, line, best, innermost);
    }
    best
}

/// True for lines that belong to a declaration's header: comments, attributes
/// and decorators, and blank lines separating them.
fn header_line(line: &str) -> bool {
    let line = line.trim_start();
    line.is_empty()
        || line.starts_with("//")
        || line.starts_with("/*")
        || line.starts_with('*')
        || line.starts_with("#[")
        || line.starts_with("#!")
        || line.starts_with('@')
        || line.starts_with('#')
}

/// A line that is part of a comment, as opposed to an attribute or blank line.
fn comment_line(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("//")
        || line.starts_with("/*")
        || line.starts_with('*')
        || line.starts_with('#')
}

/// Byte offset of the first line of the comment/attribute block immediately
/// above `byte_start`, or `byte_start` when there is none.
///
/// A judged line resolves to the documented declaration, and the query is often
/// a paraphrase of that documentation, so the answer span has to include it.
pub fn include_leading_header(source: &str, byte_start: usize) -> usize {
    // Line starts strictly above `byte_start`, nearest first. Offset 0 is a
    // line start too: a declaration at the top of a file can be preceded by a
    // comment block that begins on line 1, which has no newline before it.
    let starts: Vec<usize> = std::iter::once(0)
        .chain(
            source[..byte_start]
                .match_indices('\n')
                .map(|(offset, _)| offset + 1),
        )
        .filter(|offset| *offset < byte_start)
        .collect();
    let mut start = byte_start;
    for offset in starts.iter().rev() {
        let line = source[*offset..].split('\n').next().unwrap_or("");
        if !header_line(line) {
            break;
        }
        if comment_line(line) {
            start = *offset;
        }
    }
    start
}

/// The line span a judgment refers to, as 1-based inclusive lines.
///
/// `innermost` selects the smallest enclosing definition (a method rather than
/// its class) instead of the largest. Returns `None` when the file cannot be
/// read or parsed; callers then fall back to the judged line.
pub fn span(source: &str, path: &str, line: usize, innermost: bool) -> Option<(usize, usize)> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("");
    if line == 0 || line > source.lines().count() {
        return None;
    }
    let (start_line, end) = match language(ext) {
        Some(language) => {
            let mut parser = Parser::new();
            parser.set_language(&language).ok()?;
            let tree = parser.parse(source, None)?;
            let node = enclosing(tree.root_node(), line, None, innermost);
            match node {
                Some(node) => (node.start_position().row + 1, node.end_position().row + 1),
                None => (line, line),
            }
        }
        None => (line, line),
    };
    // Include the documentation attached to the declaration.
    let byte_start = source
        .match_indices('\n')
        .take(start_line.saturating_sub(1))
        .map(|(offset, _)| offset)
        .last()
        .map_or(0, |offset| offset + 1);
    let header = include_leading_header(source, byte_start);
    let start = 1 + source[..header].matches('\n').count();
    Some((start.min(line), end.max(line)))
}

/// Convenience wrapper for files on disk; `None` when the file is unreadable.
pub fn span_in_file(
    path: &std::path::Path,
    line: usize,
    innermost: bool,
) -> Option<(usize, usize)> {
    let source = std::fs::read_to_string(path).ok()?;
    span(&source, &path.to_string_lossy(), line, innermost)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUST: &str = "use std::path::Path;\n\n/// Load every message from the log.\n///\n/// Kept separate so tests can call it.\n#[inline]\npub fn load_messages(path: &Path) -> usize {\n    let _ = path;\n    0\n}\n\nfn other() {}\n";

    #[test]
    fn declaration_includes_doc_comment_and_attributes() {
        // Line 7 is `pub fn load_messages`; the answer starts at the doc line 3.
        assert_eq!(span(RUST, "src/session.rs", 7, true), Some((3, 10)));
    }

    #[test]
    fn unrelated_previous_comment_is_not_attached() {
        // Line 12 (`fn other`) has a blank line above it, so the answer is itself.
        assert_eq!(span(RUST, "src/session.rs", 12, true), Some((12, 12)));
    }

    #[test]
    fn unknown_language_falls_back_to_the_line() {
        assert_eq!(span("a\nb\nc\n", "notes.txt", 2, true), Some((2, 2)));
    }
}

#[cfg(test)]
mod grammar_tests {
    use super::*;

    const PYTHON: &str = "# Load every message from the log.\n# Kept separate so tests can call it.\ndef load_messages(path):\n    return 0\n\ndef other():\n    pass\n";

    const TYPESCRIPT: &str = "/** Load every message from the log. */\nexport function loadMessages(path: string): number {\n  return 0;\n}\n\nfunction other() {}\n";

    #[test]
    fn python_definitions_include_their_comment_block() {
        // Line 3 is `def load_messages`; the answer starts at the comment above.
        assert_eq!(span(PYTHON, "src/session.py", 3, true), Some((1, 4)));
        assert_eq!(span(PYTHON, "src/session.py", 6, true), Some((6, 7)));
    }

    #[test]
    fn typescript_functions_include_their_doc_comment() {
        assert_eq!(span(TYPESCRIPT, "src/session.ts", 2, true), Some((1, 4)));
        assert_eq!(span(TYPESCRIPT, "src/session.ts", 6, true), Some((6, 6)));
    }
}
