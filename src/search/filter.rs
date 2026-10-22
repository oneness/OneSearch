//! Which chunks a query may return.
//!
//! One dimension, not two. A repository file is source, documentation or
//! configuration, and a session log is a separate corpus; a single value says
//! what the caller wants, so there is no dead combination to get wrong.

use crate::search::content::{kind, Kind};
use crate::search::types::{Chunk, SourceType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    /// Source files only: the default, because a question about behaviour is
    /// almost always a question about code.
    #[default]
    Code,
    /// Documentation and prose.
    Docs,
    /// Configuration and data files.
    Config,
    /// OneLoop session logs only.
    Session,
    /// Everything the index holds.
    All,
}

impl Filter {
    pub fn allows(self, chunk: &Chunk) -> bool {
        match self {
            Filter::All => true,
            Filter::Session => chunk.source_type == SourceType::Session,
            Filter::Code => repository(chunk, Kind::Code),
            Filter::Docs => repository(chunk, Kind::Docs),
            Filter::Config => repository(chunk, Kind::Config),
        }
    }

    /// Whether this filter can exclude anything. A restricting filter must be
    /// applied before the candidate list is truncated, not after, or the
    /// excluded chunks consume slots the search never gets back.
    pub fn restricts(self) -> bool {
        self != Filter::All
    }
}

/// A repository file of the wanted kind. Session logs are never docs or config.
fn repository(chunk: &Chunk, wanted: Kind) -> bool {
    chunk.source_type == SourceType::Code && kind(&chunk.file_path) == wanted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::types::Chunk;

    fn chunk(path: &str, source_type: SourceType) -> Chunk {
        Chunk {
            content: String::new(),
            file_path: path.into(),
            source_type,
            start_line: 1,
            end_line: 1,
            language: None,
        }
    }

    #[test]
    fn code_is_the_default_and_excludes_docs_and_sessions() {
        let code = chunk("src/main.rs", SourceType::Code);
        let docs = chunk("README.md", SourceType::Code);
        let config = chunk("Cargo.toml", SourceType::Code);
        let session = chunk("day.jsonl", SourceType::Session);

        let filter = Filter::default();
        assert!(filter.allows(&code));
        assert!(!filter.allows(&docs));
        assert!(!filter.allows(&config));
        assert!(!filter.allows(&session));

        assert!(Filter::Docs.allows(&docs));
        assert!(Filter::Config.allows(&config));
        assert!(Filter::Session.allows(&session));
        assert!(!Filter::Session.allows(&code));
        assert!(Filter::All.allows(&session) && Filter::All.allows(&docs));
    }

    #[test]
    fn only_all_is_unrestricted() {
        for filter in [Filter::Code, Filter::Docs, Filter::Config, Filter::Session] {
            assert!(filter.restricts(), "{filter:?}");
        }
        assert!(!Filter::All.restricts());
    }
}
