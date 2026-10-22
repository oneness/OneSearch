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
