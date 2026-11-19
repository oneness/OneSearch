//! What an index is built from.
//!
//! The corpus — not just the code root — is the cache key's input: the same
//! checkout pointed at different session logs gets a different snapshot rather
//! than one that silently mixes the two.

use super::code;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Corpus {
    /// Git-tracked files under this directory are indexed as code.
    pub code: Option<PathBuf>,
    /// `.jsonl` session logs directly inside each directory are indexed as
    /// [`SourceType::Session`], keyed by file name. Names must be unique across
    /// the corpus.
    pub sessions: Vec<PathBuf>,
}

fn absolute(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(path)
        }
    })
}

impl Corpus {
    /// A checkout: its tracked files plus the logs in its data directory,
    /// `.oneloop/sessions`.
    pub fn checkout(root: impl Into<PathBuf>) -> Self {
        Self::checkout_with(root, None)
    }

    /// A checkout with an explicit session-log directory. `None` uses the
    /// default `<root>/.oneloop/sessions`; a relative override is taken from
    /// `root`, so `--session-dir logs` means `<root>/logs`.
    pub fn checkout_with(root: impl Into<PathBuf>, sessions: Option<PathBuf>) -> Self {
        let root = root.into();
        let sessions = sessions.map_or_else(
            || root.join(code::DATA_DIR).join("sessions"),
            |dir| {
                if dir.is_absolute() {
                    dir
                } else {
                    root.join(dir)
                }
            },
        );
        Self {
            sessions: vec![sessions],
            code: Some(root),
        }
    }

    /// Code only: tracked files under `root`, no session logs.
    pub fn code_only(root: impl Into<PathBuf>) -> Self {
        Self {
            code: Some(root.into()),
            sessions: Vec::new(),
        }
    }

    /// Session logs only, for a corpus that carries no code.
    pub fn sessions_only(dir: impl Into<PathBuf>) -> Self {
        Self {
            code: None,
            sessions: vec![dir.into()],
        }
    }

    /// The same corpus with every path absolute, existing or not.
    pub(super) fn absolute(&self) -> Self {
        Self {
            code: self.code.as_deref().map(absolute),
            sessions: self.sessions.iter().map(|dir| absolute(dir)).collect(),
        }
    }

    /// Stable description of the corpus, used as the cache key.
    pub(super) fn identity(&self) -> String {
        let mut sessions: Vec<String> = self
            .sessions
            .iter()
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect();
        sessions.sort();
        format!(
            "code={}|sessions={}",
            self.code
                .as_deref()
                .map(|root| root.to_string_lossy().into_owned())
                .unwrap_or_default(),
            sessions.join(",")
        )
    }
}
