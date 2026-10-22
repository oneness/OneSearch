pub mod line_fallback;
pub mod tree_sitter;

use crate::search::types::Chunk;
use anyhow::Result;
use std::path::Path;

pub const MAX_CHARS: usize = 750;

/// Chunk size for this process; `ONESEARCH_CHUNK_CHARS` overrides the default
/// for measurement. Changing it changes every stored chunk, so it is part of
/// the cache identity in `index::persist`.
pub fn max_chars() -> usize {
    std::env::var("ONESEARCH_CHUNK_CHARS")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|value| *value >= 200)
        .unwrap_or(MAX_CHARS)
}

pub fn chunk(content: &str, path: &str) -> Result<Vec<Chunk>> {
    Chunker::new(max_chars()).chunk(content, path)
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

pub fn chunk_with_limit(content: &str, path: &str, limit: usize) -> Result<Vec<Chunk>> {
    let ext = Path::new(path)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("");
    if let Some(language) = tree_sitter::language(ext) {
        tree_sitter::chunk(content, path, language, ext, limit)
    } else {
        Ok(line_fallback::chunk(content, path, None, limit))
    }
}

pub(crate) fn lines(content: &str, start: usize, end: usize) -> (u32, u32) {
    let first = 1 + content[..start].bytes().filter(|b| *b == b'\n').count() as u32;
    let last = first
        + content[start..end]
            .trim_end_matches('\n')
            .bytes()
            .filter(|b| *b == b'\n')
            .count() as u32;
    (first, last)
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
