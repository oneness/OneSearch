//! Print the indexed chunk spans for files under a path prefix.
//!   examples/chunks <repo-root> <path-substring> [limit]
//! Useful when checking what the chunker did to a particular file.
use anyhow::Result;
use onesearch::search::index::persist;

/// (start line, end line, byte size) per chunk.
type Span = (u32, u32, usize);

fn main() -> Result<()> {
    let root = std::env::args()
        .nth(1)
        .expect("usage: chunks <repo-root> <substring> [limit]");
    let needle = std::env::args().nth(2).unwrap_or_default();
    let limit: usize = std::env::args()
        .nth(3)
        .and_then(|v| v.parse().ok())
        .unwrap_or(40);
    let (index, _) = persist::refresh(&persist::Corpus::checkout(root.as_str()))?;
    for (file, spans) in grouped(&index, &needle) {
        println!("{file}  ({} chunks)", spans.len());
        for (start, end, size) in spans.iter().take(limit) {
            println!("   {start:>5}-{end:<5} {size:>6} bytes");
        }
    }
    Ok(())
}

fn grouped(
    index: &onesearch::search::index::SearchIndex,
    needle: &str,
) -> Vec<(String, Vec<Span>)> {
    let mut files: Vec<(String, Vec<Span>)> = Vec::new();
    for chunk in &index.chunks {
        if !chunk.file_path.contains(needle) {
            continue;
        }
        if let Some(entry) = files.iter_mut().find(|(file, _)| file == &chunk.file_path) {
            entry
                .1
                .push((chunk.start_line, chunk.end_line, chunk.content.len()));
        } else {
            files.push((
                chunk.file_path.clone(),
                vec![(chunk.start_line, chunk.end_line, chunk.content.len())],
            ));
        }
    }
    files
}
