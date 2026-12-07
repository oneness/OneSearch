//! The language table shared by chunking and declaration boosts.
//!
//! One module lists which extensions are source, which grammar parses them, and
//! which textual declaration keywords ranking recognises. Adding a language
//! starts here; the independent gate in `tests/ranking_invariants.rs` still
//! checks that the chunker and the boosts agree.

use crate::search::types::SourceType;
use tree_sitter::Language;

type Grammar = fn() -> Language;

/// Extensions whose declarations ranking may boost. Wider than the grammar
/// table: a Ruby or Elisp declaration needs word splitting, not a parser.
pub const SOURCE_EXTENSIONS: &[&str] = &[
    "rs", "py", "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "java", "kt", "swift", "el", "c",
    "h", "cc", "cpp", "cxx", "hpp", "cs", "rb", "php", "scala", "sh", "bash",
];

/// Keywords that introduce a declaration in word-split source.
pub const DECLARATION_KEYWORDS: &[&str] = &[
    "fn",
    "def",
    "class",
    "struct",
    "trait",
    "interface",
    "function",
    "enum",
    // Elisp declarations are parenthesised: `(defmacro name`.
    "defmacro",
    "defun",
    "defvar",
    "defcustom",
    // Swift.
    "func",
    "protocol",
    "extension",
    "actor",
];

/// The declaration keywords that introduce something callable, not a type,
/// extension or variable.
pub const CALLABLE_KEYWORDS: &[&str] = &["fn", "def", "function", "func", "defmacro", "defun"];

/// Grammar node types that introduce a named declaration.
///
/// These are parse-tree kinds, not source keywords: each has a `name` field in
/// the grammar that defines it, including a bare member of a Go `const` block.
/// A test checks that every kind here resolves in at least one linked grammar,
/// so a grammar upgrade that renames one fails instead of silently losing a
/// language's declarations.
pub const DECLARATION_NODE_KINDS: &[&str] = &[
    // Rust.
    "const_item",
    "enum_item",
    "function_item",
    "function_signature_item",
    "macro_definition",
    "mod_item",
    "static_item",
    "struct_item",
    "trait_item",
    "type_item",
    "union_item",
    // Go. The `_spec` kinds are the members of grouped declarations.
    "const_spec",
    "function_declaration",
    "method_declaration",
    "type_spec",
    "var_spec",
    // JavaScript and TypeScript.
    "class_declaration",
    "enum_declaration",
    "generator_function_declaration",
    "interface_declaration",
    "method_definition",
    "type_alias_declaration",
    "variable_declarator",
    // Python.
    "class_definition",
    "function_definition",
    // Swift.
    "associatedtype_declaration",
    "init_declaration",
    "protocol_declaration",
    "property_declaration",
    "subscript_declaration",
    "typealias_declaration",
];

/// Declaration kinds whose members are declarations the file offers.
///
/// What is inside a class, a module or a trait is something a reader can search
/// for; what is inside a function body is not. A chunk cut from the middle of a
/// body used to report that body's `const` and `let` lines as declarations, which
/// then sorted ahead of the function's own name on the line a reader reads —
/// `blocked, concurrent, events` where `intervalsExceedingCapacity` was the
/// answer. This list is the exception to "a declaration is a leaf".
pub const DECLARATION_CONTAINERS: &[&str] = &[
    // Rust.
    "mod_item",
    "trait_item",
    // JavaScript, TypeScript and Swift: Swift spells class, struct, enum and
    // extension with one kind.
    "class_declaration",
    "enum_declaration",
    "interface_declaration",
    "protocol_declaration",
    // Python.
    "class_definition",
];

/// Top-level tree-sitter node kinds that start a chunk.
pub const BOUNDARY_KINDS: &[&str] = &[
    "function_item",
    "struct_item",
    "enum_item",
    "trait_item",
    "impl_item",
    "mod_item",
    "function_definition",
    "class_definition",
    "function_declaration",
    "class_declaration",
    "interface_declaration",
    "method_declaration",
    "type_declaration",
    "lexical_declaration",
    // Swift (class_declaration is already listed above).
    "protocol_declaration",
    "extension_declaration",
    "property_declaration",
    "typealias_declaration",
];

/// Grammars, grouped by the extensions that use them. The JavaScript grammar
/// parses JSX; TSX has its own because the TypeScript grammar does not.
const GRAMMARS: &[(&[&str], Grammar)] = &[
    (&["rs"], rust),
    (&["py"], python),
    (&["js", "mjs", "cjs", "jsx"], javascript),
    (&["ts"], typescript),
    (&["tsx"], tsx),
    (&["go"], go),
    (&["swift"], swift),
];

fn rust() -> Language {
    tree_sitter_rust::LANGUAGE.into()
}

fn python() -> Language {
    tree_sitter_python::LANGUAGE.into()
}

fn javascript() -> Language {
    tree_sitter_javascript::LANGUAGE.into()
}

fn typescript() -> Language {
    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
}

fn tsx() -> Language {
    tree_sitter_typescript::LANGUAGE_TSX.into()
}

fn go() -> Language {
    tree_sitter_go::LANGUAGE.into()
}

fn swift() -> Language {
    tree_sitter_swift::LANGUAGE.into()
}

pub fn grammar(ext: &str) -> Option<Language> {
    let ext = ext.to_ascii_lowercase();
    GRAMMARS
        .iter()
        .find(|(extensions, _)| extensions.contains(&ext.as_str()))
        .map(|(_, build)| build())
}

/// Every extension the grammar table recognises, sorted. Exposed so the
/// independent gate in `tests/ranking_invariants.rs` can check both directions:
/// a grammar added here must appear there too.
pub fn grammar_extensions() -> Vec<&'static str> {
    let mut extensions: Vec<_> = GRAMMARS
        .iter()
        .flat_map(|(extensions, _)| extensions.iter().copied())
        .collect();
    extensions.sort_unstable();
    extensions
}

pub fn is_boundary(kind: &str) -> bool {
    BOUNDARY_KINDS.contains(&kind)
}

pub fn is_declaration(keyword: &str) -> bool {
    DECLARATION_KEYWORDS.contains(&keyword)
}

pub fn is_declaration_kind(kind: &str) -> bool {
    DECLARATION_NODE_KINDS.contains(&kind)
}

pub fn is_declaration_container(kind: &str) -> bool {
    DECLARATION_CONTAINERS.contains(&kind)
}

pub fn is_callable(keyword: &str) -> bool {
    CALLABLE_KEYWORDS.contains(&keyword)
}

pub fn is_source(ext: &str, source_type: SourceType) -> bool {
    source_type == SourceType::Code
        && SOURCE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_grammar_extension_is_source() {
        for (extensions, _) in GRAMMARS {
            for ext in *extensions {
                assert!(is_source(ext, SourceType::Code), "{ext}");
                assert!(grammar(ext).is_some(), "{ext}");
            }
        }
    }

    /// A container is only ever consulted for a node that already declares
    /// something, so a kind outside that list would never be reached.
    #[test]
    fn every_container_declares_something() {
        for kind in DECLARATION_CONTAINERS {
            assert!(is_declaration_kind(kind), "{kind}");
        }
    }

    #[test]
    fn callables_are_declarations() {
        for keyword in CALLABLE_KEYWORDS {
            assert!(is_declaration(keyword), "{keyword}");
        }
    }
}
