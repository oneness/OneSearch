//! Tool registry: the trait every built-in tool implements.

pub mod bash;
pub mod read_file;

use std::sync::Arc;

/// A capability the agent can invoke.
pub trait Tool: Send + Sync {
    /// The name used to register and call the tool.
    fn name(&self) -> &'static str;

    /// Run the tool with a raw argument and return its textual result.
    fn call(&self, argument: &str) -> String;
}

/// The set of tools available to an agent run.
pub struct ToolRegistry {
    tools: Vec<Arc<dyn Tool>>,
}

impl ToolRegistry {
    /// Find the tool registered under this name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools
            .iter()
            .find(|tool| tool.name() == name)
            .cloned()
    }
}
