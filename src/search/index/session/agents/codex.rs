//! The Codex CLI rollout dialect.

use super::{
    arguments, content_text, duplicated_by_code, emit, failed, lines, patch_paths, render_targets,
    result, target_path, tool_text, Calls,
};
use crate::search::types::Chunk;
use serde_json::Value;
use std::path::Path;

/// Codex rollout: `session_meta` gives the cwd; `response_item` holds the
/// model-visible turns, calls and outputs; `event_msg` repeats the turns for
/// the UI. Only one stream of each turn is indexed.
pub(super) fn chunk(content: &str, path: &str, code_root: Option<&Path>) -> Vec<Chunk> {
    // User prompts appear in both streams, but the `response_item` copy carries
    // injected AGENTS.md instructions; the event copy is the clean prompt.
    // Assistant turns appear in both verbatim. Prefer the copy that reads well
    // and fall back to the other for older rollouts that carry only one.
    let (mut has_event_user, mut has_roled_assistant) = (false, false);
    lines(content, |_, record| {
        match record.get("type").and_then(Value::as_str) {
            Some("event_msg")
                if record
                    .get("payload")
                    .and_then(|p| p.get("type"))
                    .and_then(Value::as_str)
                    == Some("user_message") =>
            {
                has_event_user = true;
            }
            Some("response_item") => {
                let payload = record.get("payload");
                if payload.and_then(|p| p.get("type")).and_then(Value::as_str) == Some("message")
                    && payload.and_then(|p| p.get("role")).and_then(Value::as_str)
                        == Some("assistant")
                {
                    has_roled_assistant = true;
                }
            }
            _ => {}
        }
    });

    let mut calls = Calls::default();
    let mut out = Vec::new();
    lines(content, |line, record| {
        let Some(kind) = record.get("type").and_then(Value::as_str) else {
            return;
        };
        let Some(payload) = record.get("payload") else {
            return;
        };
        match kind {
            "response_item" => match payload.get("type").and_then(Value::as_str) {
                Some("message") => {
                    let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
                    let keep = match role {
                        "assistant" => true,
                        "user" => !has_event_user,
                        _ => false,
                    };
                    if !keep {
                        return;
                    }
                    let text = content_text(payload.get("content"));
                    if text.is_empty() {
                        return;
                    }
                    let label = if role == "user" { "User" } else { "Assistant" };
                    emit(&mut out, label, &text, path, line);
                }
                Some("function_call" | "custom_tool_call") => {
                    let name = payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    let args = arguments(payload.get("arguments"));
                    let targets = if args.is_some() {
                        render_targets(args.as_ref())
                    } else {
                        patch_paths(payload.get("input").and_then(Value::as_str))
                    };
                    calls.remember(
                        payload.get("call_id").and_then(Value::as_str),
                        name,
                        args.as_ref().and_then(target_path),
                    );
                    emit(&mut out, "ToolCall", &tool_text(name, &targets), path, line);
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    let id = payload.get("call_id").and_then(Value::as_str).unwrap_or("");
                    let (name, target) = calls.lookup(id);
                    let output = content_text(payload.get("output"));
                    if duplicated_by_code(Some(&target), &name, code_root) && !failed(&output) {
                        return;
                    }
                    result(&name, &output, path, line, &mut out);
                }
                _ => {}
            },
            "event_msg" => match payload.get("type").and_then(Value::as_str) {
                Some("user_message") => {
                    let text = content_text(payload.get("message"));
                    if !text.is_empty() {
                        emit(&mut out, "User", &text, path, line);
                    }
                }
                Some("agent_message") if !has_roled_assistant => {
                    let text = content_text(payload.get("message"));
                    if !text.is_empty() {
                        emit(&mut out, "Assistant", &text, path, line);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::super::{chunk_format, Format};
    use super::*;
    use crate::search::index::session::MAX_CHARS;

    #[test]
    fn codex_keeps_one_clean_copy_of_each_turn() {
        let input = concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/repo\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"AGENTS.md instructions\"}]}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"where is ToolRegistry\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Here\"}]}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"agent_message\",\"message\":\"Here\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"exec_command\",\"call_id\":\"c1\",\"arguments\":\"{\\\"cmd\\\":\\\"rg ToolRegistry\\\"}\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call_output\",\"call_id\":\"c1\",\"output\":\"src/tools.rs:21\\nProcess exited with code 0\"}}\n"
        );
        let chunks = chunk_format(input, "rollout.jsonl", None, Format::Codex);
        let contents: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
        assert_eq!(contents.len(), 4, "{contents:?}");
        assert_eq!(contents[0], "User: where is ToolRegistry");
        assert!(!contents[0].contains("AGENTS.md"));
        assert_eq!(contents[1], "Assistant: Here");
        assert_eq!(contents[2], "ToolCall: exec_command rg ToolRegistry");
        assert!(contents[3].starts_with("ToolResult: exec_command src/tools.rs:21"));
    }

    #[test]
    fn codex_drops_a_successful_read_inside_the_code_corpus() {
        let input = concat!(
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"read\",\"call_id\":\"c1\",\"arguments\":\"{\\\"path\\\":\\\"/repo/src/lib.rs\\\"}\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call_output\",\"call_id\":\"c1\",\"output\":\"fn main() {}\"}}\n"
        );
        let root = Path::new("/repo");
        assert_eq!(
            chunk_format(input, "rollout.jsonl", Some(root), Format::Codex).len(),
            1
        );
        assert_eq!(
            chunk_format(input, "rollout.jsonl", None, Format::Codex).len(),
            2
        );
    }

    #[test]
    fn long_output_keeps_its_head_and_verdict() {
        let output = format!("{}Process exited with code 1", "noise ".repeat(400));
        let input = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"c1\",\"output\":\"{output}\"}}}}"
        );
        let chunks = chunk_format(&input, "rollout.jsonl", None, Format::Codex);
        let joined: String = chunks.iter().map(|c| c.content.as_str()).collect();
        assert!(joined.contains("noise"));
        assert!(joined.contains("Process exited with code 1"));
        assert!(joined.contains('…'));
        assert!(chunks.len() <= 2);
        assert!(chunks[0].content.starts_with("ToolResult (error):"));
    }

    #[test]
    fn a_huge_agent_record_stays_a_handful_of_chunks() {
        let input = format!(
            "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"{}\"}}}}",
            "x".repeat(3 * MAX_CHARS)
        );
        assert!(chunk_format(&input, "rollout.jsonl", None, Format::Codex).len() <= 4);
    }
}
