//! Tool registry: a checked-in corpus for the hermetic relevance suite.
//!
//! Nothing here is copied from a live checkout on purpose. A judgment in
//! `tests/baseline-hermetic.json` points at a line in one of these files, and
//! that line can only move when this file changes — not when some other
//! repository does.

use std::sync::Arc;

/// A tool the agent can call.
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
}

/// The set of tools available to an agent run.
#[derive(Clone)]
pub struct ToolRegistry {
    tools: Vec<Arc<dyn Tool>>,
}

impl ToolRegistry {
    /// Build the registry holding the built-in tools.
    pub fn with_builtin_tools() -> Self {
        Self { tools: Vec::new() }
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.iter().find(|tool| tool.name() == name).cloned()
    }
}

/// Resolve a user-supplied path against the working directory.
pub fn resolve_path(root: &std::path::Path, path: &str) -> std::path::PathBuf {
    root.join(path)
}
