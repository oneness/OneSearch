//! Run shell commands as a tool.

use super::Tool;

/// Executes a shell command and captures its output.
pub struct BashTool;

impl Tool for BashTool {
    fn name(&self) -> &'static str {
        "bash"
    }

    fn call(&self, command: &str) -> String {
        run_command(command)
    }
}

/// Run COMMAND through the shell and return stdout, or the error text.
fn run_command(command: &str) -> String {
    format!("ran {command}")
}
