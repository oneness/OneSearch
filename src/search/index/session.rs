use super::SearchIndex;
use crate::search::types::{Chunk, SourceType};
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

const MAX_CHARS: usize = 500;

/// Parse OneLoop's `{ "message": { "User" | "Assistant": { "content": ... } } }`
/// JSONL format. Tool calls and results are deliberately excluded: their
/// contents may contain large command output, secrets, or unrelated files.
pub fn chunk_jsonl(content: &str, path: &str) -> Vec<Chunk> {
    content
        .lines()
        .enumerate()
        .flat_map(|(line_index, line)| message_chunks(line, path, line_index as u32 + 1))
        .collect()
}

fn message_chunks(line: &str, path: &str, line_number: u32) -> Vec<Chunk> {
    let Ok(entry) = serde_json::from_str::<Value>(line) else {
        return Vec::new(); // Ignore truncated final writes and malformed lines.
    };
    let Some(message) = entry.get("message") else {
        return Vec::new();
    };
    let (role, text) = ["User", "Assistant"]
        .into_iter()
        .find_map(|role| {
            message
                .get(role)?
                .get("content")?
                .as_str()
                .map(|text| (role, text))
        })
        .unwrap_or(("", ""));
    if text.trim().is_empty() {
        return Vec::new();
    }
    // Chunk by UTF-8 character boundaries. Each chunk points to the original
    // JSONL record so `path:line` remains useful when reviewing results.
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = text.len().min(start + MAX_CHARS);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let slice = text[start..end].trim();
        if !slice.is_empty() {
            chunks.push(Chunk {
                content: format!("{role}: {slice}"),
                file_path: path.to_owned(),
                source_type: SourceType::Session,
                start_line: line_number,
                end_line: line_number,
                language: None,
            });
        }
        start = end;
    }
    chunks
}

pub fn paths(root: &Path) -> Result<Vec<std::path::PathBuf>> {
    if !root.exists() {
        return Ok(vec![]);
    }
    let mut files = std::fs::read_dir(root)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|f| f.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "jsonl"))
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

pub fn read_chunks(path: &Path, display_path: &str) -> Result<Vec<Chunk>> {
    let mut chunks = Vec::new();
    for (line_index, line) in BufReader::new(File::open(path)?).lines().enumerate() {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        chunks.extend(message_chunks(&line, display_path, line_index as u32 + 1));
    }
    Ok(chunks)
}

pub fn index(root: &Path, output: &mut SearchIndex) -> Result<()> {
    for path in paths(root)? {
        let Some(display_name) = path.file_name() else {
            anyhow::bail!("session path has no filename: {}", path.display());
        };
        let display = display_name.to_string_lossy().to_string();
        output.add(read_chunks(&path, &display)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_user_and_assistant_but_not_tools() {
        let input = concat!(
            "{\"message\":{\"User\":{\"content\":\"find ToolRegistry\"}}}\n",
            "{\"message\":{\"ToolResult\":{\"content\":\"secret\"}}}\n",
            "broken json\n",
            "{\"message\":{\"Assistant\":{\"content\":\"Here it is\"}}}\n"
        );
        let chunks = chunk_jsonl(input, "day.jsonl");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].start_line, 1);
        assert_eq!(chunks[1].start_line, 4);
        assert!(chunks.iter().all(|c| !c.content.contains("secret")));
    }

    #[test]
    fn long_unicode_message_is_chunked() {
        let input = serde_json::json!({"message": {"User": {"content": "é".repeat(800)}}});
        let chunks = chunk_jsonl(&input.to_string(), "day.jsonl");
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.start_line == 1));
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    #[test]
    fn empty_or_unrecognised_records_produce_no_chunks() {
        let input = concat!(
            "\n",
            "{\"message\":{\"User\":{\"content\":\"   \"}}}\n",
            "{\"message\":{\"System\":{\"content\":\"ignored role\"}}}\n",
            "{\"message\":{\"User\":{}}}\n",
            "[]\n",
            "\"plain string\"\n"
        );
        assert!(chunk_jsonl(input, "day.jsonl").is_empty());
    }

    #[test]
    fn the_speaker_is_kept_in_the_chunk_text() {
        let input = concat!(
            "{\"message\":{\"User\":{\"content\":\"where is it\"}}}\n",
            "{\"message\":{\"Assistant\":{\"content\":\"here\"}}}\n"
        );
        let chunks = chunk_jsonl(input, "day.jsonl");
        assert_eq!(chunks[0].content, "User: where is it");
        assert_eq!(chunks[1].content, "Assistant: here");
        assert!(chunks.iter().all(|c| c.source_type == SourceType::Session));
    }
}
