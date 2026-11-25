//! The three coding agents' JSONL dialects.
//!
//! Each store records a whole session as one file: Codex under a date tree,
//! Claude Code under an encoded working directory, Antigravity under a
//! conversation UUID. The record shapes differ, but what is worth indexing does
//! not: speech whole, a call reduced to its target, a result kept as head and
//! tail, and scratchpad reasoning left out. All three parsers emit the same
//! [`Chunk`] through the shared helpers in the parent module.

use super::{clip, clip_flat, duplicated_by_code, push_chunks, render_targets};
use crate::search::types::Chunk;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::Path;

mod antigravity;
mod claude;
mod codex;

pub(super) enum Format {
    Codex,
    Claude,
    Antigravity,
}

/// Detect from the records, not the directory: a user can point `--session-dir`
/// straight at a store, or at a tree holding more than one kind of log.
/// `None` is OneLoop, whose records carry a `message` object and no `type`.
pub(super) fn detect(content: &str) -> Option<Format> {
    for line in content.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record.get("step_index").is_some() {
            return Some(Format::Antigravity);
        }
        match record.get("type").and_then(Value::as_str) {
            Some("session_meta" | "response_item" | "event_msg" | "turn_context" | "compacted") => {
                return Some(Format::Codex)
            }
            Some("user" | "assistant") if record.get("message").is_some_and(Value::is_object) => {
                return Some(Format::Claude)
            }
            _ => {}
        }
    }
    None
}

pub(super) fn chunk_format(
    content: &str,
    path: &str,
    code_root: Option<&Path>,
    format: Format,
) -> Vec<Chunk> {
    match format {
        Format::Codex => codex::chunk(content, path, code_root),
        Format::Claude => claude::chunk(content, path, code_root),
        Format::Antigravity => antigravity::chunk(content, path, code_root),
    }
}

fn lines(content: &str, mut visit: impl FnMut(u32, &Value)) {
    for (index, line) in content.lines().enumerate() {
        if let Ok(record) = serde_json::from_str::<Value>(line) {
            visit(index as u32 + 1, &record);
        }
    }
}

/// A tool result carries no target: only the call that it answers does. A
/// `by_id` map covers Codex and Claude, which both write a call id; the queue
/// covers Antigravity, whose result steps follow the planner step in file order
/// without naming the call.
#[derive(Default)]
struct Calls {
    by_id: HashMap<String, (String, String)>,
    in_order: VecDeque<(String, String)>,
}

impl Calls {
    fn remember(&mut self, id: Option<&str>, name: &str, target: Option<&str>) {
        let target = target.unwrap_or("").to_owned();
        if let Some(id) = id {
            self.by_id
                .insert(id.to_owned(), (name.to_owned(), target.clone()));
        }
        self.in_order.push_back((name.to_owned(), target));
    }

    fn lookup(&self, id: &str) -> (String, String) {
        self.by_id
            .get(id)
            .cloned()
            .unwrap_or_else(|| ("tool".to_owned(), String::new()))
    }

    fn next(&mut self) -> (String, String) {
        self.in_order
            .pop_front()
            .unwrap_or_else(|| ("tool".to_owned(), String::new()))
    }
}

/// Text from a message or result field: a bare string, or the text-bearing
/// parts of a content array. Numbers, images and token counts carry nothing.
fn content_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part {
                Value::String(text) => Some(text.as_str()),
                Value::Object(object) => object
                    .get("text")
                    .or_else(|| object.get("content"))
                    .and_then(Value::as_str),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned(),
        _ => String::new(),
    }
}

/// Antigravity writes tool arguments either as objects or as JSON strings that
/// still carry their quotes. Decode one layer so the target is a path, not a
/// quoted JSON literal, before the whitelist reads it.
fn unquote(value: &Value) -> Value {
    match value {
        Value::String(text) => {
            serde_json::from_str::<Value>(text).unwrap_or_else(|_| value.clone())
        }
        other => other.clone(),
    }
}

fn arguments(value: Option<&Value>) -> Option<Value> {
    let value = unquote(value?);
    Some(match value {
        Value::String(text) => serde_json::from_str::<Value>(&text).ok()?,
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), unquote(value)))
                .collect(),
        ),
        other => other,
    })
}

fn target_path(args: &Value) -> Option<&str> {
    ["path", "file_path", "AbsolutePath", "TargetFile"]
        .iter()
        .find_map(|key| {
            args.get(*key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
}

fn tool_text(name: &str, targets: &str) -> String {
    if targets.is_empty() {
        name.to_owned()
    } else {
        clip_flat(&format!("{name} {targets}"))
    }
}

fn failed(text: &str) -> bool {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        if value.get("isError").and_then(Value::as_bool) == Some(true) {
            return true;
        }
    }
    const MARKER: &str = "Process exited with code ";
    text.match_indices(MARKER)
        .any(|(index, _)| !text[index + MARKER.len()..].trim_start().starts_with('0'))
}

/// The body of an `apply_patch` call is a file body; only the paths it names
/// are worth keeping here.
fn patch_paths(input: Option<&str>) -> String {
    let Some(input) = input else {
        return String::new();
    };
    input
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            [
                "*** Add File: ",
                "*** Update File: ",
                "*** Delete File: ",
                "*** Move to: ",
            ]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix).map(str::trim))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn result(name: &str, output: &str, path: &str, line: u32, out: &mut Vec<Chunk>) {
    let output = output.trim();
    if output.is_empty() {
        return;
    }
    let label = if failed(output) {
        "ToolResult (error)"
    } else {
        "ToolResult"
    };
    push_chunks(out, label, &format!("{name} {}", clip(output)), path, line);
}

fn emit(out: &mut Vec<Chunk>, label: &str, text: &str, path: &str, line: u32) {
    push_chunks(out, label, text, path, line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_sees_each_dialect() {
        assert!(matches!(
            detect("{\"type\":\"session_meta\",\"payload\":{}}"),
            Some(Format::Codex)
        ));
        assert!(matches!(
            detect("{\"type\":\"file-history-snapshot\"}\n{\"type\":\"user\",\"message\":{}}"),
            Some(Format::Claude)
        ));
        assert!(matches!(
            detect("{\"step_index\":0,\"source\":\"MODEL\",\"type\":\"GENERIC\"}"),
            Some(Format::Antigravity)
        ));
        assert!(detect("{\"message\":{\"User\":{\"content\":\"hi\"}}}").is_none());
    }
}
