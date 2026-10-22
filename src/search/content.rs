//! What kind of file a chunk came from.
//!
//! Documentation and configuration repeat the vocabulary of a question, so they
//! win natural-language queries on words alone while the reader wants the code
//! being described. They are still worth searching — but only when asked for,
//! so the default scope is `code`.

/// The kind of content a path holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Code,
    Docs,
    Config,
}

/// Which kinds a search may return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Content {
    pub code: bool,
    pub docs: bool,
    pub config: bool,
}

impl Content {
    /// Source code only: the default, because a question about behaviour is
    /// almost always a question about code.
    pub const CODE: Self = Self {
        code: true,
        docs: false,
        config: false,
    };

    /// Everything the index holds.
    pub const ALL: Self = Self {
        code: true,
        docs: true,
        config: true,
    };

    /// Whether this scope excludes anything. A restricting scope must be
    /// applied before the candidate list is truncated, not after, or the
    /// excluded chunks consume slots the search never gets back.
    pub fn restricts(self) -> bool {
        self != Self::ALL
    }

    pub fn allows(self, path: &str) -> bool {
        match kind(path) {
            Kind::Code => self.code,
            Kind::Docs => self.docs,
            Kind::Config => self.config,
        }
    }

    /// Parse `code`, `docs`, `config`, `all`, or a space/comma separated list.
    /// `None` means the value was not understood, so the caller keeps its
    /// default rather than silently searching nothing.
    pub fn parse(value: &str) -> Option<Self> {
        let mut content = Self {
            code: false,
            docs: false,
            config: false,
        };
        for part in value.split([' ', ',']).filter(|part| !part.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "code" => content.code = true,
                "docs" | "doc" => content.docs = true,
                "config" => content.config = true,
                "all" => content = Self::ALL,
                _ => return None,
            }
        }
        (content.code || content.docs || content.config).then_some(content)
    }
}

impl Default for Content {
    fn default() -> Self {
        Self::CODE
    }
}

/// Classify a repository-relative path by extension.
pub fn kind(path: &str) -> Kind {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "md" | "mdx" | "markdown" | "rst" | "adoc" | "asciidoc" | "txt" | "org" | "html"
        | "htm" => Kind::Docs,
        "toml" | "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "yaml" | "yml" | "ini"
        | "cfg" | "conf" | "lock" | "desktop" | "xml" | "plist" | "properties" => Kind::Config,
        _ => Kind::Code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_classified() {
        assert_eq!(kind("src/main.rs"), Kind::Code);
        assert_eq!(kind("src/agent/session.rs"), Kind::Code);
        assert_eq!(kind("README.md"), Kind::Docs);
        assert_eq!(kind("docs/design.rst"), Kind::Docs);
        assert_eq!(kind("Cargo.toml"), Kind::Config);
        assert_eq!(kind("package.json"), Kind::Config);
        assert_eq!(kind("Cargo.lock"), Kind::Config);
    }

    #[test]
    fn the_default_is_code_only() {
        let content = Content::default();
        assert!(content.allows("src/main.rs"));
        assert!(!content.allows("README.md"));
        assert!(!content.allows("Cargo.toml"));
    }

    #[test]
    fn names_parse() {
        assert_eq!(Content::parse("code"), Some(Content::CODE));
        assert_eq!(Content::parse("all"), Some(Content::ALL));
        assert_eq!(
            Content::parse("docs config"),
            Some(Content {
                code: false,
                docs: true,
                config: true
            })
        );
        assert_eq!(Content::parse("nonsense"), None);
        assert_eq!(Content::parse(""), None);
    }
}
