//! Read a file from disk as a tool.

use super::Tool;

/// Reads a file and returns its contents.
pub struct ReadFileTool;

impl Tool for ReadFileTool {
    fn name(&self) -> &'static str {
        "read_file"
    }

    fn call(&self, path: &str) -> String {
        read_to_string(path)
    }
}

/// Read the file at PATH, or return the error message when it is unreadable.
fn read_to_string(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| error.to_string())
}
