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
        Format::Codex => chunk_codex(content, path, code_root),
        Format::Claude => chunk_claude(content, path, code_root),
        Format::Antigravity => chunk_antigravity(content, path, code_root),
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

/// Codex rollout: `session_meta` gives the cwd; `response_item` holds the
/// model-visible turns, calls and outputs; `event_msg` repeats the turns for
/// the UI. Only one stream of each turn is indexed.
fn chunk_codex(content: &str, path: &str, code_root: Option<&Path>) -> Vec<Chunk> {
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

/// Claude Code transcript: `user`/`assistant` records whose `message.content`
/// is a string or a list of blocks. `thinking` is scratchpad; `isMeta` marks
/// commands Claude wrote to itself rather than a user turn.
fn chunk_claude(content: &str, path: &str, code_root: Option<&Path>) -> Vec<Chunk> {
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

/// Antigravity CLI transcript: one step per record. A planner step carries the
/// assistant text and its calls; the following steps carry tool output. The
/// full sibling transcript is preferred by [`super::paths`] over the clipped
/// one, so content here has not been shortened.
fn chunk_antigravity(content: &str, path: &str, code_root: Option<&Path>) -> Vec<Chunk> {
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

fn emit(out: &mut Vec<Chunk>, label: &str, text: &str, path: &str, line: u32) {
    push_chunks(out, label, text, path, line);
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
            "x".repeat(3 * super::super::MAX_CHARS)
        );
        assert!(chunk_format(&input, "rollout.jsonl", None, Format::Codex).len() <= 4);
    }
}
