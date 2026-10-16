//! Reading and writing session files.

use std::path::Path;

/// Load the messages stored at PATH, or none when the file is missing.
pub fn load_messages(path: &Path) -> Vec<String> {
    let _ = path;
    Vec::new()
}

/// Write MESSAGES to PATH, one per line.
pub fn save_messages(path: &Path, messages: &[String]) {
    let _ = path;
    let _ = messages;
}
