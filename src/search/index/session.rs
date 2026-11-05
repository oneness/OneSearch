use super::SearchIndex;
use crate::search::types::{Chunk, SourceType};
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

pub const MAX_CHARS: usize = 500;

/// A tool result is stored as a head and a tail. A command's verdict — the
/// failed assertion, the non-zero exit, the `no such file` — lands at the end
/// of its output, so a head-only cap throws away the part worth retrieving.
const RESULT_HEAD: usize = 400;
const RESULT_TAIL: usize = 400;

/// Argument keys that say what a tool call was aimed at. Every other key is
/// dropped, and the ones that matter most are the biggest: `write.content`
/// and `edit.old_text`/`new_text` carry whole file bodies, which the code
/// index already holds with real syntax boundaries under [`SourceType::Code`].
/// Indexing them here would add a copy of the repository that competes with
/// the original, and would make a session log the only path to a file that
/// `--filter code` is supposed to answer.
/// `target` is included though no OneLoop tool writes it today: it is the
/// obvious name for the thing a call acts on, and an unknown key costs a lookup.
const TARGET_KEYS: &[&str] = &["path", "command", "query", "target", "expression", "name"];

/// Parse OneLoop's `{ "message": { "User" | "Assistant" | "ToolCall" |
/// "ToolResult": ... } }` JSONL format into chunks.
///
/// Every record kind is indexed, but not at the same resolution: speech is
/// kept whole, a tool call is reduced to its target, and a tool result is kept
/// as head and tail. `Assistant.reasoning_content` is skipped — it is a
/// quarter of the bytes in a typical log and it is the model's scratchpad,
/// not a record of what happened.
///
/// `code_root` is the code corpus indexed alongside these logs, when there is
/// one. It decides only whether a successful `read` result still needs its text:
/// a read inside that root is a copy of a file the code corpus may already hold,
/// and a read of anything else is the only record of that file the index has.
pub fn chunk_jsonl(content: &str, path: &str, code_root: Option<&Path>) -> Vec<Chunk> {
    let mut cursor = Cursor::default();
    content
        .lines()
        .enumerate()
        .flat_map(|(line_index, line)| {
            message_chunks(line, path, line_index as u32 + 1, code_root, &mut cursor)
        })
        .collect()
}

/// What earlier records in the same log say about later ones. A `ToolResult`
/// carries no path: only the `ToolCall` it answers does, so deciding whether a
/// read's text is already indexed means remembering the calls above it.
#[derive(Default)]
struct Cursor {
    /// `tool_call_id` → the path the call asked for.
    paths: std::collections::HashMap<String, String>,
}

impl Cursor {
    fn remember(&mut self, call: &Value) {
        let id = call.get("id").and_then(Value::as_str);
        let path = call
            .get("arguments")
            .and_then(|arguments| arguments.get("path"))
            .and_then(Value::as_str);
        if let (Some(id), Some(path)) = (id, path) {
            self.paths.insert(id.to_owned(), path.trim().to_owned());
        }
    }

    /// The path the result's call asked for, when it is known.
    fn path_of(&self, result: &Value) -> Option<&str> {
        let id = result.get("tool_call_id").and_then(Value::as_str)?;
        self.paths.get(id).map(String::as_str)
    }
}

fn message_chunks(
    line: &str,
    path: &str,
    line_number: u32,
    code_root: Option<&Path>,
    cursor: &mut Cursor,
) -> Vec<Chunk> {
    let Ok(entry) = serde_json::from_str::<Value>(line) else {
        return Vec::new(); // Ignore truncated final writes and malformed lines.
    };
    let Some(message) = entry.get("message") else {
        return Vec::new();
    };
    let Some((label, text)) = render_record(message, code_root, cursor) else {
        return Vec::new();
    };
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
                content: format!("{label}: {slice}"),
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

/// One record as `(speaker, text)`, or `None` when there is nothing worth
/// indexing in it. The tool name opens the text of a tool record, so every
/// chunk of a long result says which command produced it rather than only the
/// first one — a chunk is read on its own, out of a ranked list.
fn render_record(
    message: &Value,
    code_root: Option<&Path>,
    cursor: &mut Cursor,
) -> Option<(String, String)> {
    if let Some(text) = speech(message, "User") {
        return Some(("User".to_owned(), text));
    }
    if let Some(text) = speech(message, "Assistant") {
        return Some(("Assistant".to_owned(), text));
    }
    if let Some(call) = message.get("ToolCall") {
        cursor.remember(call);
        let name = call.get("name").and_then(Value::as_str).unwrap_or("tool");
        let targets = render_targets(call.get("arguments"));
        // Clipped after composing, so the name is part of the one chunk a call
        // is allowed: clipping the targets alone leaves a few stray characters
        // spilling into a second, useless chunk.
        let text = if targets.is_empty() {
            name.to_owned()
        } else {
            clip_flat(&format!("{name} {targets}"))
        };
        return Some(("ToolCall".to_owned(), text));
    }
    if let Some(result) = message.get("ToolResult") {
        let name = result
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let failed = result
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // A successful `read` of a file inside the code root is a copy of
        // something the code corpus may already hold with syntax boundaries, so
        // only the *call* is worth keeping and that is the record above. An
        // error is kept at any path and length — "we have hit this before" is
        // the question it answers.
        if name == "read" && !failed && indexed_by_the_code_corpus(result, code_root, cursor) {
            return None;
        }
        let content = result
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if content.is_empty() {
            return None;
        }
        let label = if failed {
            "ToolResult (error)".to_owned()
        } else {
            "ToolResult".to_owned()
        };
        return Some((label, format!("{name} {}", clip(content))));
    }
    None
}

/// Whether a `read` result sits inside the code root, where the code corpus may
/// already hold those bytes with syntax boundaries.
///
/// A read inside the root is treated as a copy, so only the call is kept — the
/// alternative indexes a second, unsyntaxed copy of the repository that would
/// compete with the first. A read outside the root, or a corpus with no code in
/// it, is the only record of that text the index will ever have, so it is kept.
/// A result whose call is unreadable is treated as a copy: the call still says
/// the file was read, so nothing matches as "never seen".
fn indexed_by_the_code_corpus(result: &Value, code_root: Option<&Path>, cursor: &Cursor) -> bool {
    let Some(root) = code_root else {
        // No code corpus in this snapshot: nothing is duplicated.
        return false;
    };
    let Some(path) = cursor.path_of(result) else {
        return true;
    };
    let path = Path::new(path);
    if path.as_os_str().is_empty() {
        return true;
    }
    // A relative path resolves against the working directory, which for a
    // session log is the repository it was recorded in.
    !path.is_absolute() || path.starts_with(root)
}

/// A `User` or `Assistant` record's prose. `Assistant.content` only: its
/// `reasoning_content` is deliberately not read.
fn speech(message: &Value, role: &str) -> Option<String> {
    let text = message.get(role)?.get("content")?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// What a call was aimed at, on one line.
fn render_targets(arguments: Option<&Value>) -> String {
    let Some(object) = arguments.and_then(Value::as_object) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for key in TARGET_KEYS {
        let Some(value) = object.get(*key) else {
            continue;
        };
        let rendered = match value {
            Value::String(text) => text.trim().to_owned(),
            other => other.to_string(),
        };
        if !rendered.is_empty() {
            parts.push(rendered);
        }
    }
    parts.join(" ")
}

/// Keep the head of a line and mark the cut, so one call is one chunk. The
/// marker counts against the budget: an ellipsis is three bytes, and text that
/// fills the chunk exactly would spill it into a second, useless one.
fn clip_flat(text: &str) -> String {
    const MARK: &str = "…";
    if text.len() <= MAX_CHARS {
        return text.to_owned();
    }
    let end = boundary(text, MAX_CHARS - MARK.len());
    format!("{}{MARK}", &text[..end])
}

/// Head and tail, with the elision marked so a reader knows output is missing.
fn clip(text: &str) -> String {
    if text.len() <= RESULT_HEAD + RESULT_TAIL {
        return text.to_owned();
    }
    let head = boundary(text, RESULT_HEAD);
    let tail = tail_start(text, RESULT_TAIL);
    if tail <= head {
        return text.to_owned();
    }
    format!("{}\n…\n{}", &text[..head], &text[tail..])
}

/// The largest char boundary at or below `at`.
fn boundary(text: &str, at: usize) -> usize {
    let mut end = at.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// The smallest char boundary at or after the point `want` bytes from the end.
fn tail_start(text: &str, want: usize) -> usize {
    let mut start = text.len().saturating_sub(want);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    start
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

pub fn read_chunks(
    path: &Path,
    display_path: &str,
    code_root: Option<&Path>,
) -> Result<Vec<Chunk>> {
    let mut chunks = Vec::new();
    let mut cursor = Cursor::default();
    for (line_index, line) in BufReader::new(File::open(path)?).lines().enumerate() {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        chunks.extend(message_chunks(
            &line,
            display_path,
            line_index as u32 + 1,
            code_root,
            &mut cursor,
        ));
    }
    Ok(chunks)
}

pub fn index(root: &Path, code_root: Option<&Path>, output: &mut SearchIndex) -> Result<()> {
    for path in paths(root)? {
        let Some(display_name) = path.file_name() else {
            anyhow::bail!("session path has no filename: {}", path.display());
        };
        let display = display_name.to_string_lossy().to_string();
        output.add(read_chunks(&path, &display, code_root)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_record_kind_is_indexed() {
        let input = concat!(
            "{\"message\":{\"User\":{\"content\":\"find ToolRegistry\"}}}\n",
            "{\"message\":{\"ToolCall\":{\"id\":\"c1\",\"name\":\"grep\",\"arguments\":{\"query\":\"ToolRegistry\"}}}}\n",
            "{\"message\":{\"ToolResult\":{\"tool_call_id\":\"c1\",\"tool_name\":\"grep\",\"content\":\"src/tools.rs:21\",\"is_error\":false}}}\n",
            "broken json\n",
            "{\"message\":{\"Assistant\":{\"content\":\"Here it is\"}}}\n"
        );
        let chunks = chunk_jsonl(input, "day.jsonl", None);
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[0].content, "User: find ToolRegistry");
        assert_eq!(chunks[1].content, "ToolCall: grep ToolRegistry");
        assert_eq!(chunks[2].content, "ToolResult: grep src/tools.rs:21");
        assert_eq!(chunks[3].content, "Assistant: Here it is");
        assert!(chunks.iter().all(|c| c.source_type == SourceType::Session));
    }

    #[test]
    fn long_unicode_message_is_chunked() {
        let input = serde_json::json!({"message": {"User": {"content": "é".repeat(800)}}});
        let chunks = chunk_jsonl(&input.to_string(), "day.jsonl", None);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.start_line == 1));
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    fn one(record: serde_json::Value) -> Vec<Chunk> {
        chunk_jsonl(&record.to_string(), "day.jsonl", None)
    }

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
        assert!(chunk_jsonl(input, "day.jsonl", None).is_empty());
    }

    #[test]
    fn reasoning_is_not_indexed() {
        let chunks = one(serde_json::json!({"message": {"Assistant": {
            "content": "the answer",
            "reasoning_content": "scratchpad that must not be searched",
        }}}));
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].content, "Assistant: the answer");
    }

    #[test]
    fn a_file_body_inside_a_call_is_dropped_and_its_path_kept() {
        let chunks = one(serde_json::json!({"message": {"ToolCall": {
            "id": "c1",
            "name": "write",
            "arguments": {"path": "src/bulk.rs", "content": "fn secret_payload() {}\n".repeat(200)},
        }}}));
        assert_eq!(chunks.len(), 1, "one call is one chunk");
        assert_eq!(chunks[0].content, "ToolCall: write src/bulk.rs");
        assert!(!chunks[0].content.contains("secret_payload"));
    }

    #[test]
    fn a_very_long_call_is_still_one_chunk() {
        let chunks = one(serde_json::json!({"message": {"ToolCall": {
            "id": "c1", "name": "bash",
            "arguments": {"command": "echo start ".repeat(300)},
        }}}));
        assert_eq!(chunks.len(), 1, "one call is one chunk");
        assert!(chunks[0].content.ends_with('…'), "the cut is marked");
        assert!(chunks[0].content.starts_with("ToolCall: bash echo start"));
    }

    #[test]
    fn a_call_with_no_target_keeps_its_name() {
        let chunks = one(serde_json::json!({"message": {"ToolCall": {
            "id": "c1", "name": "list_sessions", "arguments": {},
        }}}));
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].content, "ToolCall: list_sessions");
    }

    /// A `read` call and its result, as a log records them: the call carries the
    /// path, the result only the id it answers.
    fn read_pair(path: &str, content: &str, is_error: bool) -> String {
        let call = serde_json::json!({"message": {"ToolCall": {
            "id": "c1", "name": "read", "arguments": {"path": path},
        }}});
        let result = serde_json::json!({"message": {"ToolResult": {
            "tool_call_id": "c1", "tool_name": "read",
            "content": content, "is_error": is_error,
        }}});
        format!("{call}\n{result}\n")
    }

    #[test]
    fn a_read_of_an_indexed_file_keeps_the_call_and_drops_the_copy() {
        let root = Path::new("/repo");
        let input = read_pair("/repo/src/main.rs", "fn main() {}\n", false);
        let chunks = chunk_jsonl(&input, "day.jsonl", Some(root));
        assert_eq!(
            chunks.len(),
            1,
            "the call survives, the body is a duplicate"
        );
        assert_eq!(chunks[0].content, "ToolCall: read /repo/src/main.rs");
    }

    #[test]
    fn a_read_of_a_file_outside_the_corpus_keeps_its_text() {
        let root = Path::new("/repo");
        let input = read_pair("/etc/hosts", "127.0.0.1 localhost\n", false);
        let chunks = chunk_jsonl(&input, "day.jsonl", Some(root));
        assert_eq!(chunks.len(), 2);
        assert!(chunks[1].content.contains("127.0.0.1"));
    }

    #[test]
    fn a_read_is_kept_when_no_code_corpus_could_hold_it() {
        let input = read_pair("src/main.rs", "fn main() {}\n", false);
        let chunks = chunk_jsonl(&input, "day.jsonl", None);
        assert_eq!(chunks.len(), 2, "the text is the only copy");
        assert!(chunks[1].content.contains("fn main"));
    }

    #[test]
    fn a_relative_read_counts_as_inside_the_repository() {
        let root = Path::new("/repo");
        let input = read_pair("src/main.rs", "fn main() {}\n", false);
        assert_eq!(chunk_jsonl(&input, "day.jsonl", Some(root)).len(), 1);
    }

    #[test]
    fn a_failed_read_is_kept_at_any_path() {
        let root = Path::new("/repo");
        let input = read_pair("/repo/src", "Tool execution failed: Is a directory", true);
        let chunks = chunk_jsonl(&input, "day.jsonl", Some(root));
        assert_eq!(chunks.len(), 2);
        assert!(chunks[1].content.starts_with("ToolResult (error): read "));
        assert!(chunks[1].content.contains("Is a directory"));
    }

    #[test]
    fn a_long_command_result_keeps_its_head_and_its_verdict() {
        let content = format!("{}{}", "noise ".repeat(4_000), "error: test failed");
        let chunks = one(serde_json::json!({"message": {"ToolResult": {
            "tool_call_id": "c1", "tool_name": "bash",
            "content": content, "is_error": false,
        }}}));
        let joined: String = chunks
            .iter()
            .map(|c| c.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("noise"), "the head survives");
        assert!(
            joined.contains("error: test failed"),
            "the verdict survives"
        );
        assert!(joined.contains('…'), "the cut is marked");
        assert!(chunks.len() <= 2, "{} chunks", chunks.len());
    }

    #[test]
    fn clipping_a_multibyte_result_never_splits_a_character() {
        // A run of 3-byte characters straddles both the head and the tail cut.
        let content = "漢".repeat(2_000);
        let chunks = one(serde_json::json!({"message": {"ToolResult": {
            "tool_call_id": "c1", "tool_name": "bash",
            "content": content, "is_error": false,
        }}}));
        assert!(chunks.len() <= 2, "{} chunks", chunks.len());
        // Reaching here at all means every slice landed on a boundary; the
        // characters themselves must have survived intact.
        assert!(chunks.iter().all(|c| c.content.contains('漢')));
    }

    #[test]
    fn one_huge_record_stays_a_handful_of_chunks() {
        let content = "x".repeat(135_000);
        let chunks = one(serde_json::json!({"message": {"ToolResult": {
            "tool_call_id": "c1", "tool_name": "bash",
            "content": content, "is_error": false,
        }}}));
        assert!(chunks.len() <= 3, "{} chunks", chunks.len());
    }

    #[test]
    fn the_speaker_is_kept_in_the_chunk_text() {
        let input = concat!(
            "{\"message\":{\"User\":{\"content\":\"where is it\"}}}\n",
            "{\"message\":{\"Assistant\":{\"content\":\"here\"}}}\n"
        );
        let chunks = chunk_jsonl(input, "day.jsonl", None);
        assert_eq!(chunks[0].content, "User: where is it");
        assert_eq!(chunks[1].content, "Assistant: here");
        assert!(chunks.iter().all(|c| c.source_type == SourceType::Session));
    }
}
