//! The Antigravity CLI transcript dialect.

use super::{
    arguments, clip, content_text, duplicated_by_code, emit, failed, lines, push_chunks,
    render_targets, target_path, tool_text, Calls,
};
use crate::search::types::Chunk;
use serde_json::Value;
use std::path::Path;

/// Antigravity CLI transcript: one step per record. A planner step carries the
/// assistant text and its calls; the following steps carry tool output. The
/// full sibling transcript is preferred by [`super::super::paths`] over the
/// clipped one, so content here has not been shortened.
pub(super) fn chunk(content: &str, path: &str, code_root: Option<&Path>) -> Vec<Chunk> {
    let mut calls = Calls::default();
    let mut out = Vec::new();
    lines(content, |line, record| {
        if record.get("step_index").is_none() {
            return;
        }
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "USER_INPUT" => {
                let text = unwrap_user_input(&content_text(record.get("content")));
                if !text.is_empty() {
                    emit(&mut out, "User", &text, path, line);
                }
            }
            "PLANNER_RESPONSE" => {
                let text = content_text(record.get("content"));
                if !text.is_empty() {
                    emit(&mut out, "Assistant", &text, path, line);
                }
                let Some(tool_calls) = record.get("tool_calls").and_then(Value::as_array) else {
                    return;
                };
                for (index, call) in tool_calls.iter().enumerate() {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args = arguments(call.get("args"));
                    let id = format!("{line}:{index}");
                    calls.remember(Some(&id), name, args.as_ref().and_then(target_path));
                    emit(
                        &mut out,
                        "ToolCall",
                        &tool_text(name, &render_targets(args.as_ref())),
                        path,
                        line,
                    );
                }
            }
            "GENERIC" | "RUN_COMMAND" | "VIEW_FILE" | "LIST_DIRECTORY" | "GREP_SEARCH"
            | "SEARCH_WEB" | "CODE_ACTION" | "ERROR_MESSAGE" => {
                let (name, target) = calls.next();
                let output = content_text(record.get("content"));
                let is_error = kind == "ERROR_MESSAGE" || failed(&output);
                if duplicated_by_code(Some(&target), &name, code_root) && !is_error {
                    return;
                }
                if output.is_empty() {
                    return;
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
            _ => {} // checkpoints, system messages and bookkeeping
        }
    });
    out
}

/// A prompt is wrapped with tags Antigravity adds for the model; the metadata
/// blocks are not something the user said.
fn unwrap_user_input(text: &str) -> String {
    let inner = text
        .strip_prefix("<USER_REQUEST>")
        .and_then(|text| text.split_once("</USER_REQUEST>").map(|(inner, _)| inner))
        .unwrap_or(text);
    let without_metadata = strip_block(inner, "ADDITIONAL_METADATA");
    strip_block(&without_metadata, "USER_SETTINGS_CHANGE")
        .trim()
        .to_owned()
}

fn strip_block(text: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut kept = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(&open) {
        kept.push_str(before);
        match after.split_once(&close) {
            Some((_, tail)) => rest = tail,
            None => {
                kept.push_str(after);
                break;
            }
        }
    }
    kept.push_str(rest);
    kept
}

#[cfg(test)]
mod tests {
    use super::super::{chunk_format, Format};
    use super::*;

    #[test]
    fn antigravity_unwraps_the_prompt_and_pairs_a_call_with_its_result() {
        let input = concat!(
            "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>find ToolRegistry\\n<ADDITIONAL_METADATA>the time is now</ADDITIONAL_METADATA></USER_REQUEST>\"}\n",
            "{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"thinking\":\"scratchpad\",\"tool_calls\":[{\"name\":\"view_file\",\"args\":{\"AbsolutePath\":\"\\\"/outside/lib.rs\\\"\"}}]}\n",
            "{\"step_index\":2,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"content\":\"1: fn main() {}\"}\n"
        );
        let chunks = chunk_format(input, "transcript_full.jsonl", None, Format::Antigravity);
        let contents: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
        assert_eq!(contents.len(), 3, "{contents:?}");
        assert_eq!(contents[0], "User: find ToolRegistry");
        assert_eq!(contents[1], "ToolCall: view_file /outside/lib.rs");
        assert_eq!(contents[2], "ToolResult: view_file 1: fn main() {}");
    }

    #[test]
    fn antigravity_drops_a_view_of_an_indexed_file() {
        let input = concat!(
            "{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"tool_calls\":[{\"name\":\"view_file\",\"args\":{\"AbsolutePath\":\"/repo/src/lib.rs\"}}]}\n",
            "{\"step_index\":2,\"type\":\"GENERIC\",\"content\":\"the file body\"}\n"
        );
        assert_eq!(
            chunk_format(
                input,
                "t.jsonl",
                Some(Path::new("/repo")),
                Format::Antigravity
            )
            .len(),
            1
        );
    }
}
