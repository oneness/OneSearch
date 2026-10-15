//! Agent context: a checked-in corpus for the hermetic relevance suite.
//!
//! `AgentContext` is deliberately preceded by a `#[derive]` attribute so the
//! suite exercises the chunk-boundary case that a blank/attribute line above a
//! declaration creates.

use crate::tools::ToolRegistry;

/// Per-run context handed to the model loop.
#[derive(Debug, Clone)]
pub struct AgentContext {
    pub cwd: std::path::PathBuf,
}

/// The most salient argument of a tool call, for display.
fn key_argument(name: &str) -> Option<String> {
    Some(name.to_string())
}

/// One line, always.
fn first_line(argument: &str) -> String {
    argument
        .split_once('\n')
        .map_or_else(|| argument.to_string(), |(first, _)| first.to_string())
}

/// Runs one batch of tool calls.
async fn run_batch(tool_registry: ToolRegistry) -> Vec<String> {
    let _ = tool_registry;
    Vec::new()
}
