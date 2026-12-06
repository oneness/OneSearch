//! Write a file to disk as a tool.

use super::Tool;

/// Writes text to the path it names and reports the byte count.
pub struct WriteFileTool;

impl Tool for WriteFileTool {
    fn name(&self) -> &'static str {
        "write_file"
    }

    fn call(&self, argument: &str) -> String {
        write_to_file(argument)
    }
}

/// Write ARGUMENT to the path it starts with, or return the error message.
fn write_to_file(argument: &str) -> String {
    let (path, text) = argument.split_once(' ').unwrap_or((argument, ""));
    std::fs::write(path, text)
        .map(|()| text.len().to_string())
        .unwrap_or_else(|error| error.to_string())
}
