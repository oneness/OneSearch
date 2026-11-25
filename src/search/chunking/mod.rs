//! Chunk size, the reusable chunker, line spans, and the documentation block.

pub(crate) mod declarations;
pub mod line_fallback;
pub mod tree_sitter;

use crate::search::types::Chunk;
use anyhow::Result;
use std::path::Path;

pub const MAX_CHARS: usize = 750;

/// Chunk one file at the **default** size.
///
/// Deliberately not this process's chunk size: a caller that wants that is an
/// index build, and it passes `Config::chunk_chars` to [`Chunker`]. Reading the
/// environment here made a test's expectations depend on whoever ran it — with
/// `ONESEARCH_CHUNK_CHARS=2000` exported, two tests asserting [`MAX_CHARS`]
/// failed.
pub fn chunk(content: &str, path: &str) -> Result<Vec<Chunk>> {
    Chunker::new(MAX_CHARS).chunk(content, path)
}

/// A chunker that keeps its parser, for bulk indexing.
///
/// `tree_sitter::Parser::new` plus `set_language` per file is measurable over
/// hundreds of files, and the language only changes when the extension does —
/// and files arrive sorted, so extensions come in runs.
pub struct Chunker {
    parser: ::tree_sitter::Parser,
    /// The extension the parser's language is currently set to.
    language_for: Option<String>,
    limit: usize,
}

impl Chunker {
    pub fn new(limit: usize) -> Self {
        Self {
            parser: ::tree_sitter::Parser::new(),
            language_for: None,
            limit,
        }
    }

    pub fn chunk(&mut self, content: &str, path: &str) -> Result<Vec<Chunk>> {
        let ext = Path::new(path)
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("");
        let Some(language) = tree_sitter::language(ext) else {
            return Ok(line_fallback::chunk(content, path, None, self.limit));
        };
        if self.language_for.as_deref() != Some(ext) {
            self.parser.set_language(&language)?;
            self.language_for = Some(ext.to_owned());
        }
        tree_sitter::chunk_with(&mut self.parser, content, path, ext, self.limit)
    }
}

/// The 1-based line containing `offset`.
fn line_at(line_starts: &[usize], offset: usize) -> u32 {
    line_starts.partition_point(|start| *start <= offset) as u32
}

/// The 1-based inclusive line span a byte range covers.
///
/// Indexed by line starts rather than counted from byte 0: a chunk used to cost
/// a scan of everything above it, so numbering a file was quadratic in its
/// chunk count.
pub(crate) fn lines(line_starts: &[usize], content: &str, start: usize, end: usize) -> (u32, u32) {
    let first = line_at(line_starts, start);
    // The last line holds the last byte that is not a trailing line break: a
    // range ending exactly at a break does not reach the next line.
    let trimmed = content[start..end].trim_end_matches('\n').len();
    let last = if trimmed == 0 {
        first
    } else {
        line_at(line_starts, start + trimmed - 1)
    };
    (first.max(1), last.max(first))
}

/// Byte offset of every line start in `content`, beginning with 0.
///
/// Built once per file so resolving a declaration's header block costs a walk
/// over line starts instead of a re-scan of everything above it.
pub(crate) fn line_starts(content: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(content.match_indices('\n').map(|(offset, _)| offset + 1));
    starts
}

/// True for lines that belong to a declaration's header: comments, attributes
/// and decorators, and the blank lines separating them.
fn is_header_line(line: &str) -> bool {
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
///
/// Shared with the ranking: a comment is not code, and one rule for what a
/// comment is keeps the chunker and the declaration boosts from disagreeing
/// about it.
pub(crate) fn is_comment_line(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("//")
        || line.starts_with("/*")
        || line.starts_with('*')
        || line.starts_with('#')
}

/// Byte offset where the header block above `byte_start` begins.
///
/// A declaration is read together with the documentation attached to it: a
/// doc comment that becomes its own chunk is prose competing with code for the
/// same query, and it is the prose half that wins natural-language questions.
/// Only a comment moves the answer — an attribute or blank line is part of the
/// block it sits inside but does not start one, so a declaration with
/// attributes and no documentation keeps its own first line.
pub(crate) fn header_start(line_starts: &[usize], content: &str, byte_start: usize) -> usize {
    let mut start = byte_start;
    for &offset in line_starts.iter().rev() {
        if offset >= byte_start {
            continue;
        }
        let line = content[offset..].split('\n').next().unwrap_or("");
        if !is_header_line(line) {
            break;
        }
        if is_comment_line(line) {
            start = offset;
        }
    }
    start
}

/// `header_start` for a caller that has no line-start index of its own.
pub fn include_leading_header(content: &str, byte_start: usize) -> usize {
    header_start(&line_starts(content), content, byte_start)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rust_chunks_preserve_source_and_lines() {
        let source = "fn first() {}\n\nfn second() {}\n";
        let chunks = chunk(source, "src/main.rs").unwrap();
        assert_eq!(
            chunks
                .iter()
                .map(|c| c.content.as_str())
                .collect::<String>()
                .replace('\n', ""),
            source.replace('\n', "")
        );
        assert!(chunks.iter().all(|c| c.start_line <= c.end_line));
    }

    /// Two boundaries can share a line: `fn foo(){} fn bar(){}`, or two
    /// `const` declarations on one line. The floor after the first is the start
    /// of the next line, past the second node's start byte, which used to invert
    /// `&content[start..node.start_byte()]` and abort the whole index build.
    #[test]
    fn boundaries_on_one_line_do_not_invert_the_header_slice() {
        for (path, source) in [
            ("src/tiny.rs", "fn foo(){} unsafe { } fn bar(){}\n"),
            ("src/tiny.ts", "const x = null; const y: string = x;\n"),
        ] {
            let chunks = chunk(source, path).unwrap();
            assert!(!chunks.is_empty(), "{path}: no chunks");
            let text: String = chunks.iter().map(|c| c.content.as_str()).collect();
            let without_space =
                |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
            assert_eq!(
                without_space(&text),
                without_space(source),
                "{path}: source lost between chunks: {chunks:?}"
            );
            assert!(
                chunks
                    .iter()
                    .all(|c| c.start_line >= 1 && c.start_line <= c.end_line),
                "{path}: inverted or out-of-range line span: {chunks:?}"
            );
        }
    }

    #[test]
    fn a_documented_declaration_keeps_its_documentation() {
        // Without this, the doc comment above a declaration became its own
        // chunk: prose competing with code for the same query, in a file the
        // `code` filter says is code.
        let filler = "// filler line that pads the body out.\n".repeat(12);
        let source = format!(
            "/// Documents first.\nfn first() {{\n{filler}}}\n\n/// Documents second.\nfn second() {{\n{filler}}}\n"
        );
        let chunks = chunk(&source, "src/documented.rs").unwrap();
        assert_eq!(chunks.len(), 2, "{} chunks", chunks.len());
        assert!(
            chunks[0].content.starts_with("/// Documents first."),
            "{:?}",
            chunks[0].content
        );
        assert!(
            chunks[1].content.starts_with("/// Documents second."),
            "{:?}",
            chunks[1].content
        );
        for chunk in &chunks {
            assert!(
                chunk
                    .content
                    .lines()
                    .any(|line| !line.trim_start().starts_with("//")),
                "a chunk of nothing but comments survives: {:?}",
                chunk.content
            );
        }
    }

    /// Rust keeps its tests inline, so an inline test body has no path for the
    /// ranking to recognise it by. The chunker marks it instead — including
    /// every part of a module too large to stay one chunk, which is where a
    /// content-only rule would lose the marker.
    #[test]
    fn every_part_of_a_split_test_module_is_marked() {
        let body = "    // padding line inside the test module.\n".repeat(40);
        let source = format!(
            "fn visible() {{}}\n\n#[cfg(test)]\nmod tests {{\n{body}    fn check() {{}}\n}}\n"
        );
        let chunks = chunk(&source, "src/a.rs").unwrap();
        assert!(chunks.len() >= 3, "the module is split: {}", chunks.len());
        assert!(
            !chunks[0].is_test,
            "the function above the attribute is not a test: {:?}",
            chunks[0].content
        );
        assert!(
            chunks[1..].iter().all(|chunk| chunk.is_test),
            "every part of the module is marked"
        );
        // An attribute marks the declaration under it and not its neighbours.
        // The bodies are padded so the three stay separate chunks: a chunk that
        // mixed a test with ordinary code is not marked, because damping it
        // would damp the code too.
        let padding = "    // padding out the body so the declarations stay apart.\n".repeat(12);
        let neighbours = format!(
            "fn a() {{\n{padding}}}\n\n#[cfg(test)]\nfn b() {{\n{padding}}}\n\nfn c() {{\n{padding}}}\n"
        );
        let marked: Vec<(bool, String)> = chunk(&neighbours, "src/b.rs")
            .unwrap()
            .iter()
            .map(|chunk| {
                (
                    chunk.is_test,
                    chunk.content.lines().next().unwrap_or("").to_owned(),
                )
            })
            .collect();
        assert_eq!(marked.len(), 3, "{marked:?}");
        assert!(
            marked[0].1.starts_with("fn a") && !marked[0].0,
            "{marked:?}"
        );
        // The attribute is part of the declaration's header, so it opens the
        // chunk rather than sitting in the previous one.
        assert!(
            marked[1].1.starts_with("#[cfg(test)]") && marked[1].0,
            "{marked:?}"
        );
        assert!(
            marked[2].1.starts_with("fn c") && !marked[2].0,
            "{marked:?}"
        );
    }

    /// A `describe(...)` block is a call, not a declaration, so nothing used to
    /// cut the file there: the block's prose sat inside the production chunk
    /// above it, diluting that chunk and competing for the same query.
    #[test]
    fn a_describe_block_gets_its_own_marked_chunk() {
        let body = "  // a line of body so the block is worth chunking.\n".repeat(10);
        let source = format!(
            "export function format(row) {{\n{body}  return row;\n}}\n\ndescribe('format', () => {{\n{body}  it('pads', () => {{ expect(1).toBe(1); }});\n}});\n"
        );
        let chunks = chunk(&source, "src/a.ts").unwrap();
        assert_eq!(chunks.len(), 2, "{}", chunks.len());
        assert!(!chunks[0].is_test);
        assert!(chunks[1].is_test);
        assert!(
            chunks[1].content.trim_start().starts_with("describe("),
            "{:?}",
            chunks[1].content
        );

        // A top-level call that is not a test runner is neither a boundary nor
        // marked: `initialize(...)` stays part of the declaration above it.
        let plain = "export function f() {}\n\ninitialize({ a: 1 });\n";
        assert!(chunk(plain, "src/b.ts")
            .unwrap()
            .iter()
            .all(|chunk| !chunk.is_test));
    }

    /// A single test function is marked by its own attribute, with no
    /// `#[cfg(test)]` module around it — including a runner's qualified form.
    #[test]
    fn a_bare_test_attribute_marks_its_function() {
        let padding = "    // padding out the body so the declarations stay apart.\n".repeat(12);
        for marker in ["#[test]", "#[tokio::test]"] {
            let source =
                format!("fn plain() {{\n{padding}}}\n\n{marker}\nfn check() {{\n{padding}}}\n");
            let marked: Vec<bool> = chunk(&source, "src/a.rs")
                .unwrap()
                .iter()
                .map(|chunk| chunk.is_test)
                .collect();
            assert_eq!(marked, vec![false, true], "{marker}: {marked:?}");
        }
    }

    #[test]
    fn oversized_utf8_fallback_is_safe() {
        let source = "é".repeat(800);
        let chunks = chunk(&source, "test.unknown").unwrap();
        assert_eq!(
            chunks
                .iter()
                .map(|c| c.content.as_str())
                .collect::<String>(),
            source
        );
        assert!(chunks.iter().all(|c| c.content.len() <= MAX_CHARS));
    }
    #[test]
    fn oversized_ascii_line_fills_chunks() {
        // A long single line must be cut into ~MAX_CHARS pieces, not one chunk
        // per character. Regression: an `if let` rewrite dropped the
        // `end == start` guard, so minified JSON became one chunk per char.
        let source = "x".repeat(MAX_CHARS * 3 + 17);
        let chunks = chunk(&source, "test.unknown").unwrap();
        assert_eq!(
            chunks
                .iter()
                .map(|c| c.content.as_str())
                .collect::<String>(),
            source
        );
        assert_eq!(chunks.len(), 4);
        assert!(chunks[..3].iter().all(|c| c.content.len() == MAX_CHARS));
        assert!(chunks.iter().all(|c| c.content.len() <= MAX_CHARS));
    }
}

#[cfg(test)]
mod grammar_tests {
    use super::*;

    /// Every non-blank line lies in a chunk, spans ascend, and each chunk's text
    /// is exactly the source lines its span names. A grammar that stops being
    /// recognised would silently fall back to whole-line chunks and fail here.
    fn assert_covers_source(path: &str, source: &str) -> usize {
        let chunks = chunk(source, path).unwrap();
        assert!(!chunks.is_empty(), "{path}: no chunks");
        let lines: Vec<&str> = source.lines().collect();
        let mut covered = vec![false; lines.len()];
        for (index, chunk) in chunks.iter().enumerate() {
            assert!(
                chunk.start_line >= 1 && chunk.end_line as usize <= lines.len(),
                "{path}: span {}-{} outside {} lines",
                chunk.start_line,
                chunk.end_line,
                lines.len()
            );
            assert!(chunk.start_line <= chunk.end_line, "{path}: inverted span");
            if index > 0 {
                assert!(
                    chunks[index - 1].end_line <= chunk.start_line,
                    "{path}: chunks overlap or run backwards"
                );
            }
            let expected = lines[chunk.start_line as usize - 1..chunk.end_line as usize].join("\n");
            assert_eq!(
                chunk.content,
                expected.trim_end(),
                "{path}: text does not match span {}-{}",
                chunk.start_line,
                chunk.end_line
            );
            for line in chunk.start_line..=chunk.end_line {
                covered[line as usize - 1] = true;
            }
        }
        for (index, line) in lines.iter().enumerate() {
            if !line.trim().is_empty() {
                assert!(
                    covered[index],
                    "{path}: line {} is in no chunk: {line:?}",
                    index + 1
                );
            }
        }
        chunks.len()
    }

    #[test]
    fn every_supported_grammar_covers_its_source() {
        // Each definition carries a filler comment large enough that the two
        // cannot be merged into one chunk under the size limit; smaller sources
        // are merged by design.
        let filler = "x".repeat(400);
        let cases = [
            (
                "src/first.rs",
                format!(
                    "fn first() {{\n    // {filler}\n}}\n\n/// Documented.\nfn second() {{\n    // {filler}\n}}\n"
                ),
            ),
            (
                "src/first.py",
                format!(
                    "def first():\n    # {filler}\n    return 1\n\n\nclass Second:\n    # {filler}\n"
                ),
            ),
            (
                "src/first.ts",
                format!(
                    "export function first(): number {{\n  // {filler}\n  return 1;\n}}\n\nclass Second {{\n  // {filler}\n}}\n"
                ),
            ),
            (
                "src/first.tsx",
                format!(
                    "export function First() {{\n  // {filler}\n  return <div />;\n}}\n\nexport function Second() {{\n  // {filler}\n  return null;\n}}\n"
                ),
            ),
            (
                "src/first.js",
                format!(
                    "function first() {{\n  // {filler}\n  return 1;\n}}\n\nconst second = () => {{\n  // {filler}\n  return 2;\n}};\n"
                ),
            ),
            (
                "src/first.go",
                format!(
                    "package main\n\nfunc first() {{\n\t// {filler}\n}}\n\nfunc second() {{\n\t// {filler}\n}}\n"
                ),
            ),
            (
                "src/first.swift",
                format!(
                    "func first() {{\n\t// {filler}\n}}\n\nclass Second {{\n\t// {filler}\n}}\n"
                ),
            ),
        ];
        for (path, source) in &cases {
            let count = assert_covers_source(path, source);
            assert!(count >= 2, "{path}: expected definitions to split");
        }
    }
}
