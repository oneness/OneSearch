//! What kind of file a chunk came from.
//!
//! Documentation and configuration repeat the vocabulary of a question, so they
//! win natural-language queries on words alone while the reader wants the code
//! being described. The kind is derived from the path and used by [`crate::search::filter`].

/// The kind of content a path holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Code,
    Docs,
    Config,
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
}
