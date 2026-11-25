//! The Claude Code transcript dialect.

use super::{
    arguments, clip, content_text, duplicated_by_code, emit, lines, push_chunks, render_targets,
    target_path, tool_text, Calls,
};
use crate::search::types::Chunk;
use serde_json::Value;
use std::path::Path;

/// Claude Code transcript: `user`/`assistant` records whose `message.content`
/// is a string or a list of blocks. `thinking` is scratchpad; `isMeta` marks
/// commands Claude wrote to itself rather than a user turn.
pub(super) fn chunk(content: &str, path: &str, code_root: Option<&Path>) -> Vec<Chunk> {
    let mut calls = Calls::default();
    let mut out = Vec::new();
    lines(content, |line, record| {
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "user" && kind != "assistant" {
            return;
        }
        let Some(message) = record.get("message") else {
            return;
        };
        if record.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let synthetic = record.get("isMeta").and_then(Value::as_bool) == Some(true);
        let label = if kind == "assistant" {
            "Assistant"
        } else {
            "User"
        };
        let content = message.get("content");
        if let Some(text) = content.and_then(Value::as_str) {
            if !synthetic && !text.trim().is_empty() {
                emit(&mut out, label, text.trim(), path, line);
            }
            return;
        }
        let Some(blocks) = content.and_then(Value::as_array) else {
            return;
        };
        for block in blocks {
            let Some(block_kind) = block.get("type").and_then(Value::as_str) else {
                continue;
            };
            match block_kind {
                "text" => {
                    let text = content_text(block.get("text"));
                    if !synthetic && !text.is_empty() {
                        emit(&mut out, label, &text, path, line);
                    }
                }
                "tool_use" => {
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args = arguments(block.get("input"));
                    calls.remember(
                        block.get("id").and_then(Value::as_str),
                        name,
                        args.as_ref().and_then(target_path),
                    );
                    emit(
                        &mut out,
                        "ToolCall",
                        &tool_text(name, &render_targets(args.as_ref())),
                        path,
                        line,
                    );
                }
                "tool_result" => {
                    let (name, target) = calls.lookup(
                        block
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    );
                    let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
                    if duplicated_by_code(Some(&target), &name, code_root) && !is_error {
                        continue;
                    }
                    let output = content_text(block.get("content"));
                    if output.is_empty() {
                        continue;
                    }
                    let label = if is_error {
                        "ToolResult (error)"
                    } else {
                        "ToolResult"
                    };
                    push_chunks(
                        &mut out,
                        label,
                        &format!("{name} {}", clip(&output)),
                        path,
                        line,
                    );
                }
                _ => {} // thinking, images and control blocks
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::super::{chunk_format, Format};

    #[test]
    fn claude_reduces_blocks_and_skips_meta_and_thinking() {
        let input = concat!(
            "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"role\":\"user\",\"content\":\"<local-command-caveat>ignore me\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"scratchpad\"},{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Read\",\"input\":{\"file_path\":\"/outside/lib.rs\"}}]}}\n",
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"is_error\":true,\"content\":\"no such file\"}]}}\n"
        );
        let chunks = chunk_format(input, "session.jsonl", None, Format::Claude);
        let contents: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
        assert_eq!(contents.len(), 2, "{contents:?}");
        assert_eq!(contents[0], "ToolCall: Read /outside/lib.rs");
        assert_eq!(contents[1], "ToolResult (error): Read no such file");
    }
}
