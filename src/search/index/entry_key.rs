//! The identity of one snapshot entry: a code path or a session-log name.
//!
//! A tagged enum, not a string prefix. A repository may legitimately contain a
//! `session/` directory, so `session/day.jsonl` must not be read as "a session
//! named day.jsonl". The tag travels with the key into the snapshot, and decides
//! the source type and the path terms on restore.

use crate::search::types::SourceType;
use anyhow::Result;
use std::ffi::OsString;
use std::path::{Component, Path};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKey {
    Code(String),
    Session(String),
}

impl Default for EntryKey {
    fn default() -> Self {
        Self::Code(String::new())
    }
}

impl EntryKey {
    /// The path a reader sees and a `related FILE:LINE` resolves against.
    pub fn display_path(&self) -> &str {
        match self {
            Self::Code(path) | Self::Session(path) => path,
        }
    }

    pub fn source_type(&self) -> SourceType {
        match self {
            Self::Code(_) => SourceType::Code,
            Self::Session(_) => SourceType::Session,
        }
    }

    pub fn code(path: impl Into<String>) -> Self {
        Self::Code(path.into())
    }

    /// A session is keyed by its path relative to the session directory, which
    /// is what a reader sees in results. Nested stores repeat names such as
    /// `transcript_full.jsonl`, so a bare file name is not an identity.
    pub fn session(path: &Path) -> Result<Self> {
        let name = path
            .to_str()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| anyhow::anyhow!("session log has no relative path: {}", path.display()))?
            .to_owned();
        Ok(Self::Session(name))
    }

    /// Whether `path` resolves inside `root`, comparing components rather than
    /// string prefixes: `/repo-old` is not `/repo`, and `a/../b` cannot escape.
    ///
    /// A relative path is recorded against the working directory the session log
    /// was written in, so it is inside by definition. Everything else is compared
    /// component by component. The session reader uses this to decide whether a
    /// `read` result duplicates a file the code corpus already holds.
    pub fn within_root(path: &Path, root: &Path) -> bool {
        fn parts(path: &Path) -> Option<Vec<OsString>> {
            let mut out = Vec::new();
            for part in path.components() {
                match part {
                    Component::Normal(name) => out.push(name.to_os_string()),
                    Component::CurDir => {}
                    Component::ParentDir => return None,
                    Component::RootDir => out.push("/".into()),
                    Component::Prefix(prefix) => out.push(prefix.as_os_str().to_os_string()),
                }
            }
            Some(out)
        }
        if path.is_relative() {
            return parts(path).is_some();
        }
        let (Some(path), Some(root)) = (parts(path), parts(root)) else {
            return false;
        };
        path.starts_with(&root) && path.len() > root.len()
    }

    /// The tag and path written to a snapshot record.
    pub(crate) fn encode(&self) -> (u8, &str) {
        match self {
            Self::Code(path) => (0, path),
            Self::Session(path) => (1, path),
        }
    }

    /// The inverse of [`Self::encode`]; `None` for a tag this build does not know.
    pub(crate) fn decode(tag: u8, path: String) -> Result<Self> {
        match tag {
            0 => Ok(Self::Code(path)),
            1 => Ok(Self::Session(path)),
            other => anyhow::bail!("unknown snapshot entry tag {other} for {path:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_path_under_session_is_still_code() {
        let code = EntryKey::code("session/day.jsonl");
        let session = EntryKey::session(Path::new("/logs/day.jsonl")).unwrap();
        assert_eq!(code.source_type(), SourceType::Code);
        assert_eq!(session.source_type(), SourceType::Session);
        assert_ne!(code, session);
        assert_eq!(code.encode(), (0, "session/day.jsonl"));
        assert_eq!(session.encode(), (1, "/logs/day.jsonl"));
    }

    #[test]
    fn nested_session_paths_are_distinct_keys() {
        let first = EntryKey::session(Path::new("a/transcript_full.jsonl")).unwrap();
        let second = EntryKey::session(Path::new("b/transcript_full.jsonl")).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.encode(), (1, "a/transcript_full.jsonl"));
    }

    #[test]
    fn keys_survive_the_snapshot_tag_round_trip() {
        for key in [
            EntryKey::code("src/a.rs"),
            EntryKey::code("session/day.jsonl"),
            EntryKey::session(Path::new("logs/day.jsonl")).unwrap(),
        ] {
            let (tag, path) = key.encode();
            assert_eq!(EntryKey::decode(tag, path.to_owned()).unwrap(), key);
        }
        assert!(EntryKey::decode(9, "x".into()).is_err());
    }

    #[test]
    fn containment_uses_components_not_a_string_prefix() {
        let root = Path::new("/home/repo");
        assert!(EntryKey::within_root(
            Path::new("/home/repo/src/a.rs"),
            root
        ));
        assert!(EntryKey::within_root(Path::new("src/a.rs"), Path::new(".")));
        assert!(!EntryKey::within_root(
            Path::new("/home/repo-old/a.rs"),
            root
        ));
        assert!(!EntryKey::within_root(Path::new("/home/repo"), root));
        assert!(!EntryKey::within_root(
            Path::new("/home/repo/../else/a.rs"),
            root
        ));
    }
}
