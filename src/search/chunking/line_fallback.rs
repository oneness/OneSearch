//! Byte-safe line chunking for everything the grammars do not cover.

use super::lines;
use crate::search::types::{Chunk, SourceType};

// Byte-safe: split oversized lines on UTF-8 character boundaries.
pub fn chunk(content: &str, path: &str, language: Option<&str>, max_chars: usize) -> Vec<Chunk> {
    let line_starts = super::line_starts(content);
    let mut out = Vec::new();
    let mut start = 0;
    while start < content.len() {
        let mut end = start;
        while end < content.len() {
            let next = content[end..]
                .find('\n')
                .map(|n| end + n + 1)
                .unwrap_or(content.len());
            if next - start > max_chars {
                if end == start {
                    end = content[start..]
                        .char_indices()
                        .map(|(i, _)| start + i)
                        .take_while(|i| i - start <= max_chars)
                        .last()
                        .unwrap_or(start);
                    // Only fall back to a single character when the
                    // max_chars-sized break landed back on `start` (e.g. a
                    // zero limit). Otherwise the break computed above stands,
                    // or every long line degenerates into one chunk per char.
                    if end == start {
                        if let Some(character) = content[start..].chars().next() {
                            end = start + character.len_utf8();
                        } else {
                            break;
                        }
                    }
                }
                break;
            }
            end = next;
        }
        if end == start {
            break;
        }
        let text = &content[start..end];
        if !text.trim().is_empty() {
            let (start_line, end_line) = lines(&line_starts, content, start, end);
            out.push(Chunk {
                content: text.trim_end().to_owned(),
                file_path: path.to_owned(),
                source_type: SourceType::Code,
                start_line,
                end_line,
                language: language.map(str::to_owned),
                is_test: false,
                declarations: super::declarations::from_text(text),
            });
        }
        start = end;
    }
    out
}
