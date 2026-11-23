//! The grammar table and top-level-boundary chunking.

use super::{line_at, line_fallback, lines};
use crate::search::types::{Chunk, SourceType};
use anyhow::Result;
use tree_sitter::{Language, Node, Parser};

pub fn language(ext: &str) -> Option<Language> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "py" => tree_sitter_python::LANGUAGE.into(),
        // The JavaScript grammar parses JSX, and TSX has its own because the
        // TypeScript grammar does not.
        "js" | "mjs" | "cjs" | "jsx" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "swift" => tree_sitter_swift::LANGUAGE.into(),
        _ => return None,
    })
}

fn is_boundary(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "impl_item"
            | "mod_item"
            | "function_definition"
            | "class_definition"
            | "function_declaration"
            | "class_declaration"
            | "interface_declaration"
            | "method_declaration"
            | "type_declaration"
            | "lexical_declaration"
            // Swift (class_declaration is already listed above)
            | "protocol_declaration"
            | "extension_declaration"
            | "property_declaration"
            | "typealias_declaration"
    )
}

pub fn chunk(
    content: &str,
    path: &str,
    language: Language,
    ext: &str,
    limit: usize,
) -> Result<Vec<Chunk>> {
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    chunk_with(&mut parser, content, path, ext, limit)
}

/// As [`chunk`], but with a parser the caller already configured. A bulk index
/// reuses one parser per thread instead of constructing one per file.
pub fn chunk_with(
    parser: &mut Parser,
    content: &str,
    path: &str,
    ext: &str,
    limit: usize,
) -> Result<Vec<Chunk>> {
    let Some(tree) = parser.parse(content, None) else {
        return Ok(line_fallback::chunk(content, path, Some(ext), limit));
    };
    let root = tree.root_node();
    let line_starts = super::line_starts(content);
    // Where the previous boundary node ended, as the first line start after it.
    // A grammar may keep a trailing comment *inside* the node it follows
    // (Python's `function_definition` swallows the comment under it), and the
    // header walk above the next declaration would otherwise pull that chunk
    // back over the previous one.
    let mut floor = 0;
    let mut cursor = root.walk();
    let mut boundaries: Vec<(usize, bool)> = vec![(0, false)];
    for node in root.children(&mut cursor) {
        let test_block = opens_test_block(&node, content);
        if is_boundary(node.kind()) || test_block {
            let start = super::header_start(&line_starts, content, node.start_byte()).max(floor);
            // A `#[cfg(test)]` attribute belongs to the header block above the
            // declaration, which is exactly the block just walked; a
            // `describe(...)` call is its own evidence.
            let is_test = test_block || declares_test(&content[start..node.start_byte()]);
            boundaries.push((start, is_test));
            let next = line_starts.partition_point(|line| *line <= node.end_byte());
            floor = line_starts.get(next).copied().unwrap_or(content.len());
        }
    }
    boundaries.sort_unstable_by_key(|(offset, _)| *offset);
    // Two declarations can share one header block, and then they share a
    // boundary. The merged chunk carries the flag only if both do.
    let mut offsets: Vec<usize> = Vec::with_capacity(boundaries.len() + 1);
    let mut test_at: Vec<bool> = Vec::with_capacity(boundaries.len() + 1);
    for (offset, is_test) in boundaries {
        match offsets.last() {
            Some(last) if *last == offset => {
                let at = test_at.len() - 1;
                test_at[at] &= is_test;
            }
            _ => {
                offsets.push(offset);
                test_at.push(is_test);
            }
        }
    }
    offsets.push(content.len());
    test_at.push(false);

    let source = Source {
        content,
        path,
        ext,
        line_starts,
    };
    let mut out = Vec::new();
    let mut pending: Option<(usize, usize, bool)> = None;
    for (index, pair) in offsets.windows(2).enumerate() {
        let (start, end) = (pair[0], pair[1]);
        if start == end {
            continue;
        }
        let is_test = test_at[index];
        if end - start > limit {
            if let Some((a, b, flag)) = pending.take() {
                source.push(&mut out, a, b, flag);
            }
            // Numbered once for the whole node, not once per fallback part.
            let line_offset = line_at(&source.line_starts, start) - 1;
            for mut part in line_fallback::chunk(&content[start..end], path, Some(ext), limit) {
                part.start_line += line_offset;
                part.end_line += line_offset;
                part.is_test = is_test;
                out.push(part);
            }
        } else if let Some((a, b, flag)) = pending {
            if end - a <= limit {
                pending = Some((a, end, flag && is_test));
            } else {
                source.push(&mut out, a, b, flag);
                pending = Some((start, end, is_test));
            }
        } else {
            pending = Some((start, end, is_test));
        }
    }
    if let Some((a, b, flag)) = pending {
        source.push(&mut out, a, b, flag);
    }
    Ok(out)
}

/// Callees whose top-level call opens a test block.
///
/// JavaScript and TypeScript keep tests in `describe`/`it`/`test` calls, which
/// are expression statements: not declarations, so the declaration walk never
/// cuts there and the whole block lands inside whichever production chunk
/// precedes it, prose and all. Cutting at the call gives the block a chunk that
/// can be marked as a test.
const TEST_BLOCK_CALLEES: &[&str] = &[
    "describe",
    "context",
    "suite",
    "test",
    "it",
    "specify",
    "xdescribe",
    "xcontext",
    "xsuite",
    "xtest",
    "xit",
    "xspecify",
    "fdescribe",
    "ftest",
    "fit",
];

/// Whether a node opens a test block: a top-level call to a name a test runner
/// collects, optionally chained — `describe.each(...)`, `test.only(...)`.
///
/// The name alone is the evidence, as with `#[cfg(test)]`. A production file
/// that happens to call a top-level `test(...)` is damped once, which is the
/// price of a rule that fires; a rule that never fires has no price and no use.
fn opens_test_block(node: &Node, content: &str) -> bool {
    if node.kind() != "expression_statement" {
        return false;
    }
    let text = content[node.start_byte()..node.end_byte()].trim_start();
    let Some(open) = text.find('(') else {
        return false;
    };
    let callee = text[..open].split('.').next().unwrap_or("").trim();
    TEST_BLOCK_CALLEES.contains(&callee)
}

/// Whether a header block declares the code below it to be tests.
///
/// Three markers, all Rust attributes: `#[cfg(test)]` on a module or function,
/// `#[test]` on a single function, and a qualified runner's — `#[tokio::test]`,
/// `#[actix::test]`. Spacing is ignored, so `#[cfg( test )]` counts too.
///
/// Deliberately not guessed at: a combined predicate such as
/// `#[cfg(all(test, feature = "x"))]` is treated as ordinary code, and a header
/// that merely *mentions* an attribute in a comment will mark the chunk below
/// it. The cost of a wrong mark is one chunk damped to 0.3, so the rule stays
/// narrow and readable rather than clever.
///
/// This is the header half of the rule. JavaScript and TypeScript mark tests
/// with a `describe(...)` call instead, which [`opens_test_block`] recognises;
/// Python marks them with a `test_` function *name*, which is not recognised at
/// all — the `inline-tests` corpus shows its declarations already outrank those
/// neighbours, so a name rule would be a guess with no measurement behind it.
fn declares_test(header: &str) -> bool {
    let compact: String = header
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    compact.contains("#[cfg(test)]") || compact.contains("#[test]") || compact.contains("::test]")
}

/// The file being chunked: everything that holds for every chunk of it.
struct Source<'a> {
    content: &'a str,
    path: &'a str,
    ext: &'a str,
    line_starts: Vec<usize>,
}

impl Source<'_> {
    /// One chunk, if the range holds anything but whitespace.
    fn push(&self, out: &mut Vec<Chunk>, start: usize, end: usize, is_test: bool) {
        if self.content[start..end].trim().is_empty() {
            return;
        }
        let (start_line, end_line) = lines(&self.line_starts, self.content, start, end);
        out.push(Chunk {
            content: self.content[start..end].trim_end().to_owned(),
            file_path: self.path.to_owned(),
            source_type: SourceType::Code,
            start_line,
            end_line,
            language: Some(self.ext.to_owned()),
            is_test,
        });
    }
}
