use super::{line_fallback, lines};
use crate::search::types::Chunk;
use anyhow::Result;
use tree_sitter::{Language, Parser};

pub fn language(ext: &str) -> Option<Language> {
    Some(match ext {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "py" => tree_sitter_python::LANGUAGE.into(),
        "js" | "mjs" | "cjs" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "swift" => tree_sitter_swift::LANGUAGE.into(),
        _ => return None,
    })
}

fn is_boundary(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "impl_item"
            | "mod_item"
            | "function_definition"
            | "class_definition"
            | "function_declaration"
            | "class_declaration"
            | "interface_declaration"
            | "method_declaration"
            | "type_declaration"
            | "lexical_declaration"
            // Swift (class_declaration is already listed above)
            | "protocol_declaration"
            | "extension_declaration"
            | "property_declaration"
            | "typealias_declaration"
    )
}

pub fn chunk(
    content: &str,
    path: &str,
    language: Language,
    ext: &str,
    limit: usize,
) -> Result<Vec<Chunk>> {
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    chunk_with(&mut parser, content, path, ext, limit)
}

/// As [`chunk`], but with a parser the caller already configured. A bulk index
/// reuses one parser per thread instead of constructing one per file.
pub fn chunk_with(
    parser: &mut Parser,
    content: &str,
    path: &str,
    ext: &str,
    limit: usize,
) -> Result<Vec<Chunk>> {
    let Some(tree) = parser.parse(content, None) else {
        return Ok(line_fallback::chunk(content, path, Some(ext), limit));
    };
    let root = tree.root_node();
    let mut offsets = vec![0];
    let mut cursor = root.walk();
    for node in root.children(&mut cursor) {
        if is_boundary(node.kind()) {
            offsets.push(node.start_byte());
        }
    }
    offsets.sort_unstable();
    offsets.dedup();
    offsets.push(content.len());
    let mut out = Vec::new();
    let mut pending: Option<(usize, usize)> = None;
    for pair in offsets.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start == end {
            continue;
        }
        if end - start > limit {
            if let Some((a, b)) = pending.take() {
                push(&mut out, content, path, ext, a, b);
            }
            for mut part in line_fallback::chunk(&content[start..end], path, Some(ext), limit) {
                let line_offset = lines(content, start, start).0 - 1;
                part.start_line += line_offset;
                part.end_line += line_offset;
                out.push(part);
            }
        } else if let Some((a, b)) = pending {
            if end - a <= limit {
                pending = Some((a, end));
            } else {
                push(&mut out, content, path, ext, a, b);
                pending = Some((start, end));
            }
        } else {
            pending = Some((start, end));
        }
    }
    if let Some((a, b)) = pending {
        push(&mut out, content, path, ext, a, b);
    }
    Ok(out)
}

fn push(out: &mut Vec<Chunk>, content: &str, path: &str, ext: &str, start: usize, end: usize) {
    if content[start..end].trim().is_empty() {
        return;
    }
    let (start_line, end_line) = lines(content, start, end);
    out.push(Chunk {
        content: content[start..end].trim_end().to_owned(),
        file_path: path.to_owned(),
        source_type: crate::search::types::SourceType::Code,
        start_line,
        end_line,
        language: Some(ext.to_owned()),
    });
}
