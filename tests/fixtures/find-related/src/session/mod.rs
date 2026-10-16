//! Conversation session storage.

mod io;

use std::path::Path;

/// A stored conversation session.
pub struct Session {
    messages: Vec<String>,
}

impl Session {
    /// Open the session at PATH, creating it when the file is missing.
    pub fn open_or_create(path: &Path) -> Session {
        Session {
            messages: io::load_messages(path),
        }
    }

    /// Persist the session's messages back to disk.
    pub fn save(&self, path: &Path) {
        io::save_messages(path, &self.messages);
    }
}
