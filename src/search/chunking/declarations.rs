//! Declaration names, read from the grammar where one exists.
//!
//! A symbol query needs to know what a chunk *declares*, not merely what words
//! it contains. Word scanning cannot see a declaration with no keyword on its
//! line — a Go `const (...)` member is just an identifier — so grammar-backed
//! files are read from the parse tree instead. The text rule remains for
//! languages that have no grammar, where it was always the only option.

use super::line_at;
use crate::search::languages;
use crate::search::types::{Chunk, Declaration};
use tree_sitter::Node;

/// A declaration together with the byte that starts it, for assignment to a
/// chunk by line span.
pub(crate) struct Located {
    pub(crate) declaration: Declaration,
    pub(crate) start_byte: usize,
}

/// The keyword and identifier a declaration line introduces.
///
/// Kept here so the text fallback and the name-match boost read one rule. Lisp
/// declarations are parenthesised: `(defun k/f)` has the keyword in the first
/// word, before the identifier.
pub(crate) fn declaration(line: &str) -> Option<(&str, &str)> {
    let words: Vec<_> = line.split_whitespace().collect();
    for pair in words.windows(2) {
        let keyword = pair[0].trim_start_matches('(');
        if !languages::is_declaration(keyword) {
            continue;
        }
        let name = pair[1]
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '/' | '-'))
            .next()
            .unwrap_or("");
        if !name.is_empty() {
            return Some((keyword, name));
        }
    }
    None
}

fn add(out: &mut Vec<Declaration>, name: String, exported: bool) {
    if let Some(existing) = out.iter_mut().find(|item| item.name == name) {
        existing.exported |= exported;
    } else {
        out.push(Declaration { name, exported });
    }
}

/// Declarations in text, for languages the parser does not cover.
pub(crate) fn from_text(content: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    for line in content.lines() {
        if super::is_comment_line(line) {
            continue;
        }
        let Some((_, name)) = declaration(line) else {
            continue;
        };
        let exported = line.contains("pub ") || line.trim_start().starts_with("export ");
        add(&mut out, name.to_owned(), exported);
    }
    out
}

fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_') && characters.all(|c| c.is_alphanumeric() || c == '_')
}

/// Whether a language treats a capitalized name as exported. Go does; Rust,
/// JavaScript and Swift mark visibility on the declaration instead.
fn capitalized_is_exported(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("go")
}

fn is_exported(node: &Node, ext: &str, name: &str, header: &str) -> bool {
    if capitalized_is_exported(ext) && name.chars().next().is_some_and(char::is_uppercase) {
        return true;
    }
    // Only the header, not the body: a string or comment containing `pub`
    // inside a function must not turn its declaration into an exported one.
    if ["pub ", "export ", "public ", "open "]
        .iter()
        .any(|keyword| header.contains(keyword))
    {
        return true;
    }
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        if matches!(parent.kind(), "export_statement" | "export_specifier") {
            return true;
        }
        ancestor = parent.parent();
    }
    false
}

/// Declarations in a parsed file, in byte order.
///
/// The node kinds are grammar node types, not source keywords: every one of
/// them carries a `name` field in the grammar that defines it, and the name is
/// read from that field. A grouped declaration contributes one entry per
/// specifier, so `CategoryMessage` is found even though its line has no keyword.
pub(crate) fn from_tree(root: &Node, content: &str, ext: &str) -> Vec<Located> {
    let mut out: Vec<Located> = Vec::new();
    // Iterative, not recursive: a deeply nested token tree in the Rust
    // repository overflowed the 2 MB worker stack when every AST node took a
    // frame. An explicit stack costs one allocation per visited node at most,
    // and the depth of the file no longer decides whether indexing works.
    let mut pending = vec![*root];
    while let Some(node) = pending.pop() {
        let declares = languages::is_declaration_kind(node.kind());
        if declares {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = &content[name_node.byte_range()];
                if is_identifier(name) {
                    let header = &content[node.start_byte()..name_node.start_byte()];
                    let exported = is_exported(&node, ext, name, header);
                    if let Some(existing) =
                        out.iter_mut().find(|item| item.declaration.name == name)
                    {
                        existing.declaration.exported |= exported;
                    } else {
                        out.push(Located {
                            declaration: Declaration {
                                name: name.to_owned(),
                                exported,
                            },
                            start_byte: node.start_byte(),
                        });
                    }
                }
            }
        }
        // A declaration is a leaf unless it is a container: the `const` inside a
        // function body is a local name, and reporting it as a declaration both
        // mislabels the chunk and lets a symbol query for it take the
        // definition boost. A class's methods are still the file's declarations.
        if declares && !languages::is_declaration_container(node.kind()) {
            continue;
        }
        let mut cursor = node.walk();
        pending.extend(node.children(&mut cursor));
    }
    out.sort_by_key(|item| item.start_byte);
    out
}

/// Attach each declaration to the chunk holding the line it starts on.
pub(crate) fn assign(
    chunks: &mut [Chunk],
    root: &Node,
    content: &str,
    ext: &str,
    line_starts: &[usize],
) {
    for found in from_tree(root, content, ext) {
        let line = line_at(line_starts, found.start_byte);
        if let Some(chunk) = chunks
            .iter_mut()
            .find(|chunk| chunk.start_line <= line && line <= chunk.end_line)
        {
            add(
                &mut chunk.declarations,
                found.declaration.name,
                found.declaration.exported,
            );
        }
    }
    for chunk in chunks.iter_mut() {
        chunk.declarations.sort_by(|a, b| a.name.cmp(&b.name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::Parser;

    fn parse(content: &str, ext: &str) -> (tree_sitter::Tree, tree_sitter::Language) {
        let language = languages::grammar(ext).expect("grammar");
        let mut parser = Parser::new();
        parser.set_language(&language).unwrap();
        (parser.parse(content, None).expect("tree"), language)
    }

    #[test]
    fn a_grouped_go_const_declares_its_bare_member() {
        let source = "package p\n\nconst (\n\tA = iota\n\tCategoryMessage\n)\n";
        let (tree, _) = parse(source, "go");
        let found = from_tree(&tree.root_node(), source, "go");
        let declaration = found
            .iter()
            .find(|item| item.declaration.name == "CategoryMessage")
            .expect("the bare iota member is a declaration");
        assert!(
            declaration.declaration.exported,
            "Go capitalized names export"
        );
        assert!(found.iter().any(|item| item.declaration.name == "A"));
    }

    /// A body's own `const` and `let` lines are locals, not names the file offers.
    /// They used to be reported, and being alphabetically first they displaced the
    /// function's name on the line a reader reads.
    #[test]
    fn a_function_body_is_not_a_list_of_declarations() {
        let source = "export function sweep(slots) {\n  const blocked = [];\n  let concurrent = 0;\n  return blocked;\n}\n";
        let (tree, _) = parse(source, "ts");
        let names: Vec<String> = from_tree(&tree.root_node(), source, "ts")
            .into_iter()
            .map(|found| found.declaration.name)
            .collect();
        assert_eq!(names, ["sweep"]);
    }

    /// A container is the exception: a method is something the file offers, even
    /// though it sits inside a class, and the method's own body is still a leaf.
    #[test]
    fn a_class_method_is_a_declaration_of_the_file() {
        let source = "class A {\n  run() {\n    const local = 1;\n    return local;\n  }\n}\n";
        let (tree, _) = parse(source, "ts");
        let names: Vec<String> = from_tree(&tree.root_node(), source, "ts")
            .into_iter()
            .map(|found| found.declaration.name)
            .collect();
        assert_eq!(names, ["A", "run"]);
    }

    #[test]
    fn a_go_method_declaration_names_the_method_not_the_receiver() {
        let source = "package p\n\nfunc (c Category) Name() string { return \"\" }\n";
        let (tree, _) = parse(source, "go");
        let found = from_tree(&tree.root_node(), source, "go");
        assert!(found.iter().any(|item| item.declaration.name == "Name"));
        assert!(!found.iter().any(|item| item.declaration.name == "c"));
    }

    #[test]
    fn a_rust_pub_function_is_an_exported_declaration() {
        let source = "pub fn load_messages() {}\nfn helper() {}\n";
        let (tree, _) = parse(source, "rs");
        let found = from_tree(&tree.root_node(), source, "rs");
        let load = found
            .iter()
            .find(|item| item.declaration.name == "load_messages")
            .expect("function_item");
        assert!(load.declaration.exported);
        let helper = found
            .iter()
            .find(|item| item.declaration.name == "helper")
            .expect("function_item");
        assert!(!helper.declaration.exported);
    }

    #[test]
    fn a_deeply_nested_token_tree_does_not_overflow_the_stack() {
        // The Rust repository has macro bodies nested deep enough that
        // recursing once per AST node overflowed a worker's 2 MB stack.
        let mut source = String::from("macro_rules! deep { () => { ");
        for _ in 0..3000 {
            source.push('(');
        }
        source.push('1');
        for _ in 0..3000 {
            source.push(')');
        }
        source.push_str(" }; }\nfn after() {}\n");
        let (tree, _) = parse(&source, "rs");
        let found = from_tree(&tree.root_node(), &source, "rs");
        assert!(found.iter().any(|item| item.declaration.name == "after"));
    }

    #[test]
    fn a_body_mention_of_pub_does_not_export_a_private_function() {
        let source = "fn helper() { let text = \"pub fn other\"; }\n";
        let (tree, _) = parse(source, "rs");
        let found = from_tree(&tree.root_node(), source, "rs");
        let helper = found
            .iter()
            .find(|item| item.declaration.name == "helper")
            .expect("function_item");
        assert!(!helper.declaration.exported);
    }

    #[test]
    fn text_fallback_keeps_elisp_names_whole() {
        let found = from_text("(defun k/read-lines (file) \"doc\")\n");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "k/read-lines");
        assert!(!found[0].exported);
    }
}
