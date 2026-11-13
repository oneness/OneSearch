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

/// Classify a repository-relative path by extension, and by name when there is
/// no extension at all.
pub fn kind(path: &str) -> Kind {
    let path = std::path::Path::new(path);
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if extension.is_empty() {
        // An extensionless file would otherwise be code by default, which put
        // `LICENSE` and `Makefile` in the code corpus undamped. Only names whose
        // kind is not in doubt are listed: everything else stays code, because
        // most extensionless files that matter are scripts.
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        return match name.as_str() {
            "license" | "licence" | "notice" | "copying" | "readme" | "changelog" | "authors"
            | "contributing" => Kind::Docs,
            "makefile" | "gnumakefile" | "dockerfile" | "containerfile" | "justfile"
            | "procfile" | ".gitignore" | ".gitattributes" | ".dockerignore" | ".editorconfig"
            | ".env" | ".npmrc" => Kind::Config,
            _ => Kind::Code,
        };
    }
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
    fn extension_letters_are_case_insensitive() {
        assert_eq!(kind("README.MD"), Kind::Docs);
        assert_eq!(kind("src/Cargo.TOML"), Kind::Config);
        // A dotfile whose name is the extension-less part is not confused for one.
        assert_eq!(kind(".gitignore"), Kind::Config);
    }

    #[test]
    fn extensionless_files_are_classified_by_name() {
        for path in ["LICENSE", "docs/COPYING", "NOTICE", "CHANGELOG"] {
            assert_eq!(kind(path), Kind::Docs, "{path}");
        }
        for path in ["Makefile", "docker/Dockerfile", "Justfile", ".dockerignore"] {
            assert_eq!(kind(path), Kind::Config, "{path}");
        }
        // The default stays code: the launcher and most extensionless files that
        // matter are programs.
        for path in ["os", "bin/run", "Containerfile.in"] {
            assert_eq!(kind(path), Kind::Code, "{path}");
        }
    }
}
